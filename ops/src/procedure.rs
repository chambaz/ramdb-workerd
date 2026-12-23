use super::*;
use local::Local;
use serde::de::DeserializeOwned;
use std::path::Path;

pub(super) const FORMAT: &[u8] = b"procedure:v1";

/// The request is also its replay identity. Keep this rule deterministic,
/// bounded and free of external effects. Err discards all puts. Both
/// outcomes are durable, including the full request.
/// Equality must cover every input that affects the decision. Clones of
/// State must be independent values (no shared mutable data).
pub trait Procedure: Eq + Send + 'static {
    type State;
    type Success: Send + 'static;
    type Rejection: Send + 'static;
    fn run(&self, draft: &mut Draft<Self::State>) -> Result<Self::Success, Self::Rejection>;
}

/// Private to one call. Reads see this call's puts and preceding successes.
pub struct Draft<'a, T> {
    read: &'a dyn Fn(u32) -> T,
    writes: BTreeMap<u32, T>,
}
impl<T: Clone> Draft<'_, T> {
    pub fn get(&self, key: u32) -> T {
        self.writes
            .get(&key)
            .cloned()
            .unwrap_or_else(|| (self.read)(key))
    }
    pub fn put(&mut self, key: u32, value: T) {
        self.writes.insert(key, value);
    }
}

type Outcome<P> = Result<<P as Procedure>::Success, <P as Procedure>::Rejection>;
type Request<P> = (String, P, oneshot::Sender<Receipt<Outcome<P>>>);

/// Alternate implementation of the whole procedure, e.g. a SQL transaction.
/// Each group sees its earlier decisions. Persist input and outcome together,
/// including rejections. On storage failure unwind and discard pending writes.
pub trait ProcedureStore<P: Procedure>: Send + 'static {
    fn begin(&mut self);
    fn decide(&mut self, id: &str, request: &P) -> Receipt<Outcome<P>>;
    fn commit(&mut self);
}

/// A single ordered writer with group commit and arbitrary string IDs.
pub struct Procedures<P: Procedure>(Arc<Owner<Request<P>>>);
impl<P: Procedure> Clone for Procedures<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P: Procedure> Procedures<P> {
    /// Alternate stores implement their own decisions and replay.
    pub fn start(mut store: impl ProcedureStore<P>) -> Self {
        Self(Owner::start(move |calls: Vec<Request<P>>| {
            store.begin();
            let mut replies = Vec::with_capacity(calls.len());
            for (id, request, send) in calls {
                replies.push((send, store.decide(&id, &request)));
            }
            store.commit();
            for (send, result) in replies {
                let _ = send.send(result);
            }
        }))
    }

    /// Use 1..=64 bytes for the ID. Validate the entire request before
    /// submission. Dropping the future after admission does not cancel it.
    pub async fn submit(
        &self,
        id: impl Into<String>,
        request: P,
    ) -> Result<Receipt<Outcome<P>>, Error> {
        let id = id.into();
        if !(1..=64).contains(&id.len()) {
            return Err(Error::Invalid);
        }
        self.0.request(|send| (id, request, send)).await
    }
}

/// Consistent committed reads from the local procedure store.
pub struct ProcedureView<P: Procedure> {
    reader: ramdb::Reader,
    owner: mpsc::WeakSender<Request<P>>,
}
impl<P: Procedure> ProcedureView<P>
where
    P::State: Default + DeserializeOwned,
{
    pub fn snapshot(&self) -> Result<Snapshot<P::State>, Error> {
        if self.owner.upgrade().is_none_or(|tx| tx.is_closed()) {
            return Err(Error::Closed);
        }
        Ok(Snapshot::new(&self.reader, None))
    }
}

struct Writer<T> {
    local: Local,
    group: BTreeMap<u32, T>,
    changed: bool,
}

impl<P> Procedures<P>
where
    P: Procedure + Serialize + DeserializeOwned,
    P::State: Default + Clone + Send + Serialize + DeserializeOwned + 'static,
    Outcome<P>: Serialize + DeserializeOwned,
{
    /// Use a dedicated directory and lossless JSON round trips. Each row and each
    /// (request, result) pair must fit one RamDB item. Missing rows use Default.
    /// Seed exactly once, even when the initial iterator is empty.
    pub fn open_seeded(
        dir: impl AsRef<Path>,
        rows: impl IntoIterator<Item = (u32, P::State)>,
    ) -> ramdb::Result<(Self, ProcedureView<P>)> {
        let mut local = Local::open(dir)?;
        if local.db.stats().current_lsn == 0 {
            let epoch = local.db.begin_epoch();
            epoch.put(FORMAT, b"1")?;
            for (key, value) in rows {
                let bytes = serde_json::to_vec(&value)
                    .map_err(|e| ramdb::Error::InvalidArgument(e.to_string()))?;
                epoch.put(&key.to_be_bytes(), &bytes)?;
            }
            epoch.sync()?;
        } else if local.db.get(FORMAT).as_deref() != Some(b"1") {
            return Err(ramdb::Error::InvalidArgument(
                "expected dedicated procedure directory".into(),
            ));
        }
        let reader = local.db.reader();
        let queue = Self::start(Writer {
            local,
            group: BTreeMap::new(),
            changed: false,
        });
        let view = ProcedureView {
            reader,
            owner: queue.0.tx.downgrade(),
        };
        Ok((queue, view))
    }
}

impl<P> ProcedureStore<P> for Writer<P::State>
where
    P: Procedure + Serialize + DeserializeOwned,
    P::State: Default + Clone + Send + Serialize + DeserializeOwned + 'static,
    Outcome<P>: Serialize + DeserializeOwned,
{
    fn begin(&mut self) {}
    fn decide(&mut self, id: &str, request: &P) -> Receipt<Outcome<P>> {
        let key = format!("ops:{id}");
        // Database reads include receipts already written in this group.
        if let Some(bytes) = self.local.db.get(key.as_bytes()) {
            let (original, result): (P, Outcome<P>) = serde_json::from_slice(&bytes).unwrap();
            return if original == *request {
                Receipt::Reply(result)
            } else {
                Receipt::Conflict
            };
        }
        let mut draft = Draft {
            read: &|k| {
                self.group
                    .get(&k)
                    .cloned()
                    .unwrap_or_else(|| local::decode(self.local.db.get(&k.to_be_bytes())))
            },
            writes: BTreeMap::new(),
        };
        let result = request.run(&mut draft);
        if result.is_ok() {
            self.group.extend(draft.writes);
        }
        self.local
            .db
            .put(
                key.as_bytes(),
                &serde_json::to_vec(&(request, &result)).unwrap(),
            )
            .unwrap();
        self.changed = true;
        Receipt::Reply(result)
    }
    fn commit(&mut self) {
        for (key, value) in std::mem::take(&mut self.group) {
            self.local
                .db
                .put(&key.to_be_bytes(), &serde_json::to_vec(&value).unwrap())
                .unwrap();
        }
        self.local.publish(std::mem::take(&mut self.changed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Count;
    use Receipt::{Conflict, Reply};

    #[derive(Serialize, Deserialize, PartialEq, Eq)]
    struct Spend(u32);
    #[tokio::test]
    async fn failed_commit_never_replies() {
        struct Broken;
        impl ProcedureStore<Spend> for Broken {
            fn begin(&mut self) {}
            fn decide(&mut self, _: &str, _: &Spend) -> Receipt<Result<u32, u32>> {
                Reply(Ok(2))
            }
            fn commit(&mut self) {
                panic!("failed commit");
            }
        }
        let queue = Procedures::start(Broken);
        assert_eq!(queue.submit("a", Spend(1)).await, Err(Error::Closed));
    }

    impl Procedure for Spend {
        type State = u32;
        type Success = u32;
        type Rejection = u32;
        fn run(&self, d: &mut Draft<u32>) -> Result<u32, u32> {
            d.put(1, d.get(1) + 1);
            d.put(1, d.get(1) + 1);
            let before = d.get(2);
            d.put(2, before.checked_sub(self.0).ok_or(before)?);
            Ok(d.get(1))
        }
    }

    #[test]
    fn rejection_discards_only_its_own_writes_in_a_group() {
        let dir = std::env::temp_dir().join(format!("ops-group-spend-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        drop(Procedures::<Spend>::open_seeded(&dir, [(2, 3)]).unwrap());
        let local = Local::open(&dir).unwrap();
        let reader = local.db.reader();
        let old = Snapshot::<u32>::new(&reader, None);
        let mut writer = Writer {
            local,
            group: BTreeMap::new(),
            changed: false,
        };
        assert_eq!(writer.decide("a", &Spend(1)), Reply(Ok(2)));
        assert_eq!(writer.decide("b", &Spend(3)), Reply(Err(2)));
        assert_eq!(writer.decide("c", &Spend(2)), Reply(Ok(4)));
        assert_eq!(writer.decide("b", &Spend(3)), Reply(Err(2)));
        assert_eq!(writer.decide("b", &Spend(0)), Conflict);
        assert_eq!(writer.decide("a", &Spend(1)), Reply(Ok(2)));
        assert!(reader.get(b"ops:a").is_none());
        ProcedureStore::<Spend>::commit(&mut writer);
        let new = Snapshot::<u32>::new(&reader, None);
        assert_eq!((old.get(1), old.get(2)), (0, 3));
        assert_eq!((new.get(1), new.get(2)), (4, 0));
        drop((old, new, reader, writer));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn reopen_preserves_decisions_and_rejects_other_formats() {
        let dir = std::env::temp_dir().join(format!("ops-reopen-spend-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (queue, view) = Procedures::<Spend>::open_seeded(&dir, [(2, 1)]).unwrap();
        assert_eq!(queue.submit("", Spend(1)).await, Err(Error::Invalid));
        assert_eq!(queue.submit("b", Spend(2)).await, Ok(Reply(Err(1))));
        assert_eq!(queue.submit("a", Spend(1)).await, Ok(Reply(Ok(2))));
        drop(queue);
        assert!(matches!(view.snapshot(), Err(Error::Closed)));
        assert!(Table::<Count>::open(&dir).is_err());
        assert!(Feed::<Count>::open(&dir, 1, 1).is_err());
        let (queue, view) = Procedures::<Spend>::open_seeded(&dir, [(2, 100)]).unwrap();
        assert_eq!(queue.submit("b", Spend(2)).await, Ok(Reply(Err(1))));
        assert_eq!(queue.submit("b", Spend(1)).await, Ok(Conflict));
        assert_eq!(queue.submit("a", Spend(1)).await, Ok(Reply(Ok(2))));
        assert_eq!(view.snapshot().unwrap().get(2), 0);
        drop((queue, view));
        let other = dir.join("plain");
        drop(Table::open_seeded(&other, [(1, Count(3))]).unwrap());
        assert!(Procedures::<Spend>::open_seeded(&other, []).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod counter_tests {
    use super::*;
    use Receipt::{Conflict, Reply};

    collections! {
        #[derive(Clone, Serialize, Deserialize)]
        enum Row {
            Value(u32) => VALUES[u32; 2],
            Points(u32) => POINTS[u32; 2] as counter,
        }
    }

    #[derive(Serialize, Deserialize, PartialEq, Eq)]
    struct Reward(u32, u32);
    impl Procedure for Reward {
        type State = Row;
        type Success = u32;
        type Rejection = ();
        fn run(&self, draft: &mut Draft<Row>) -> Result<u32, ()> {
            VALUES.put(draft, 0, VALUES.get(draft, 0) + 1);
            POINTS.add(draft, 0, self.0).ok_or(())?;
            POINTS.add(draft, 0, self.1).ok_or(())
        }
    }

    #[test]
    #[should_panic(expected = "collection index out of range")]
    fn out_of_range_cannot_reach_next_collection() {
        let _ = VALUES.seed(2, 0);
    }

    #[test]
    fn additions_commute_but_receipts_keep_the_ordered_total() {
        let dir = std::env::temp_dir().join(format!("ops-counter-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        for (i, (a, b)) in [(2, 7), (7, 2)].into_iter().enumerate() {
            let path = dir.join(i.to_string());
            let seed = [
                VALUES.seed(0, 0),
                VALUES.seed(1, 42),
                POINTS.seed(0, 0),
                POINTS.seed(1, 9),
            ];
            drop(Procedures::<Reward>::open_seeded(&path, seed).unwrap());
            let local = Local::open(&path).unwrap();
            let reader = local.db.reader();
            let mut w = Writer {
                local,
                group: BTreeMap::new(),
                changed: false,
            };
            assert_eq!(w.decide("a", &Reward(1, a)), Reply(Ok(a + 1)));
            assert_eq!(w.decide("overflow", &Reward(1, u32::MAX)), Reply(Err(())));
            assert_eq!(w.decide("b", &Reward(1, b)), Reply(Ok(11)));
            assert_eq!(w.decide("a", &Reward(1, a)), Reply(Ok(a + 1)));
            assert_eq!(w.decide("a", &Reward(0, a)), Conflict);
            assert_eq!(w.group.len(), 2);
            let old = Snapshot::<Row>::new(&reader, None);
            ProcedureStore::<Reward>::commit(&mut w);
            let new = Snapshot::<Row>::new(&reader, None);
            assert_eq!(POINTS.get(&old, 0), 0);
            assert_eq!(POINTS.get(&new, 0), 11);
            assert_eq!(VALUES.get(&new, 0), 2);
            assert_eq!(POINTS.get(&new, 1), 9);
            assert_eq!(VALUES.get(&new, 1), 42);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
