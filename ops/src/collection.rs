//! Bounded, typed collections backed by ordinary procedure rows.
use crate::{Draft, Snapshot};
use serde::de::DeserializeOwned;
use std::marker::PhantomData;

/// Sources for a typed read. Use a draft inside a procedure and a single
/// committed snapshot for a consistent report.
pub trait Rows<R> {
    #[doc(hidden)]
    fn row(&self, key: u32) -> R;
}
impl<R: Clone> Rows<R> for Draft<'_, R> {
    fn row(&self, key: u32) -> R {
        self.get(key)
    }
}
impl<R: Default + DeserializeOwned> Rows<R> for Snapshot<R> {
    fn row(&self, key: u32) -> R {
        self.get(key)
    }
}

/// One dense range. Declare it with [`collections!`](crate::collections).
pub struct Collection<R, K, V> {
    start: u32,
    len: u32,
    wrap: fn(V) -> R,
    unwrap: fn(R) -> V,
    key: PhantomData<fn(K)>,
}

impl<R, K: Into<u32>, V> Collection<R, K, V> {
    #[doc(hidden)]
    pub const fn new(start: u64, len: u32, wrap: fn(V) -> R, unwrap: fn(R) -> V) -> Self {
        assert!(len > 0 && start <= (1u64 << 32) - len as u64);
        Self {
            start: start as u32,
            len,
            wrap,
            unwrap,
            key: PhantomData,
        }
    }
    fn key(&self, id: K) -> u32 {
        let index = id.into();
        assert!(index < self.len, "collection index out of range");
        self.start + index
    }
    /// Build one row for Procedures::open_seeded.
    pub fn seed(&self, id: K, value: V) -> (u32, R) {
        (self.key(id), (self.wrap)(value))
    }
    /// The index must be in range and the row must have been seeded.
    pub fn get(&self, rows: &impl Rows<R>, id: K) -> V {
        (self.unwrap)(rows.row(self.key(id)))
    }
    /// Replace a value in this draft.
    pub fn put(&self, draft: &mut Draft<R>, id: K, value: V)
    where
        R: Clone,
    {
        draft.put(self.key(id), (self.wrap)(value));
    }
}

/// An increment-only u32 collection. Accepted additions commute. Returned
/// totals, and which calls fit near overflow, depend on admission order.
pub struct Counter<R, K>(Collection<R, K, u32>);
impl<R, K: Into<u32>> Counter<R, K> {
    #[doc(hidden)]
    pub const fn new(inner: Collection<R, K, u32>) -> Self {
        Self(inner)
    }
    pub fn seed(&self, id: K, value: u32) -> (u32, R) {
        self.0.seed(id, value)
    }
    pub fn get(&self, rows: &impl Rows<R>, id: K) -> u32 {
        self.0.get(rows, id)
    }
    /// Return the new total, or None without changing the draft on overflow.
    /// Propagate failure from the procedure to discard its other writes.
    pub fn add(&self, draft: &mut Draft<R>, id: K, amount: u32) -> Option<u32>
    where
        R: Clone,
    {
        let key = self.0.key(id);
        let next = (self.0.unwrap)(draft.get(key)).checked_add(amount)?;
        draft.put(key, (self.0.wrap)(next));
        Some(next)
    }
}

/// Declare a procedure row and its typed handles. Collection order, lengths,
/// key conversions and variant names are part of the persistent schema.
/// Seed every row and validate external indices before using them.
///
/// ```
/// use ramdb_ops::{collections, Draft};
/// collections! {
///     #[derive(Clone)]
///     enum Row {
///         Item(String) => ITEMS[u32; 100],
///         Points(u32) => POINTS[u32; 10] as counter,
///     }
/// }
/// fn reward(draft: &mut Draft<Row>) -> Option<u32> {
///     ITEMS.put(draft, 1, "tea".to_owned());
///     POINTS.add(draft, 1, 5)
/// }
/// ```
///
/// ```compile_fail
/// use ramdb_ops::{collections, Draft};
/// collections! { #[derive(Clone)] enum Row { Points(u32) => POINTS[u32; 10] as counter } }
/// fn reset(draft: &mut Draft<Row>) { POINTS.put(draft, 0, 0); }
/// ```
///
/// ```compile_fail
/// use ramdb_ops::{collections, Draft};
/// struct Customer(u32);
/// impl From<Customer> for u32 { fn from(c:Customer) -> u32 { c.0 } }
/// collections! { #[derive(Clone)] enum Row { Credit(u32) => CREDIT[Customer; 10] } }
/// fn wrong_key(draft: &mut Draft<Row>) { CREDIT.put(draft, 0u32, 5); }
/// ```
///
/// ```compile_fail
/// use ramdb_ops::collections;
/// collections! { enum Row { A(u32) => A[u32; u32::MAX], B(u32) => B[u32; 2] } }
/// ```
#[macro_export]
macro_rules! collections {
    ($(#[$attr:meta])* $vis:vis enum $row:ident {
        $($variant:ident($value:ty) => $handle:ident[$key:ty; $len:expr] $(as $kind:ident)?),+ $(,)?
    }) => {
        $(#[$attr])*
        #[derive(Default)]
        $vis enum $row { #[default] Missing, $($variant($value)),+ }
        $crate::collections!(@fields [$vis] $row [0u64] $($variant($value) => $handle[$key; $len] $(as $kind)?,)+);
    };
    (@fields [$vis:vis] $row:ident [$offset:expr]) => {};
    (@fields [$vis:vis] $row:ident [$offset:expr]
        $variant:ident($value:ty) => $handle:ident[$key:ty; $len:expr] $(as $kind:ident)?, $($rest:tt)*) => {
        $vis const $handle: $crate::collections!(@type $row $key, $value $(, $kind)?) = {
            let field = $crate::Collection::new($offset, $len, $row::$variant, |row| match row {
                $row::$variant(value) => value,
                _ => panic!(concat!("unseeded or incompatible row in ", stringify!($handle))),
            });
            $crate::collections!(@wrap field $(, $kind)?)
        };
        $crate::collections!(@fields [$vis] $row [$offset + { let len: u32 = $len; len as u64 }] $($rest)*);
    };
    (@type $row:ident $key:ty, $value:ty) => { $crate::Collection<$row,$key,$value> };
    (@type $row:ident $key:ty, $value:ty, counter) => { $crate::Counter<$row,$key> };
    (@wrap $field:ident) => { $field };
    (@wrap $field:ident, counter) => { $crate::Counter::new($field) };
}

#[test]
fn full_u32_space() {
    collections! {
        enum Row {
            First(u32) => FIRST[u32; 1 << 31],
            Second(u32) => SECOND[u32; 1 << 31],
        }
    }
    assert_eq!(FIRST.seed(0, 0).0, 0);
    assert_eq!(SECOND.seed(0, 0).0, 1 << 31);
    assert_eq!(SECOND.seed((1 << 31) - 1, 0).0, u32::MAX);
}

#[test]
#[should_panic]
fn invalid_start_never_wraps() {
    let _ = Collection::<u32, u32, u32>::new(u64::MAX, 2, |v| v, |v| v);
}
