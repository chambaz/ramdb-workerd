use ramdb_ops::{
    Change::{self, Keep, Set},
    Command, Record,
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

pub const OFFERS: u32 = 1 << 21;
pub const MAX_STOCK: u32 = 1_000_000_000;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    pub sku: u32,
    pub cents: u32,
    pub stock: u32,
}
impl Offer {
    pub fn initial(sku: u32) -> Self {
        Self {
            sku,
            cents: (sku as u64 * 48271 % 10007) as u32 + 100,
            stock: 16,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edit {
    Reserve {
        units: NonZeroU32,
        cents: NonZeroU32,
    },
    Restock {
        units: NonZeroU32,
    },
}

impl Record for Offer {
    type Op = Edit;
    type Reply = Outcome;

    fn apply(&self, op: &Edit) -> Change<Self, Outcome> {
        let stock = match *op {
            Edit::Reserve { cents, .. } if self.cents != cents.get() => {
                return Keep(Outcome::Requote);
            }
            Edit::Reserve { units, .. } => {
                let Some(left) = self.stock.checked_sub(units.get()) else {
                    return Keep(Outcome::Unavailable);
                };
                left
            }
            Edit::Restock { units } if units.get() > MAX_STOCK - self.stock => {
                return Keep(Outcome::Overflow);
            }
            Edit::Restock { units } => self.stock + units.get(),
        };
        Set(Self { stock, ..*self }, Outcome::Applied(stock))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub ids: Vec<u32>,
    pub units: u32,
}
impl Search {
    pub fn valid(&self) -> bool {
        (1..=1024).contains(&self.ids.len())
            && self.ids.iter().all(|&i| i < OFFERS)
            && (1..=MAX_STOCK).contains(&self.units)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Restock,
    Reserve,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub op: Op,
    pub sku: u32,
    pub units: u32,
    #[serde(default)]
    pub cents: u32,
}
impl Request {
    pub fn command(self) -> Option<Command<Edit>> {
        if !self
            .id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || self.sku >= OFFERS
            || self.units > MAX_STOCK
        {
            return None;
        }
        let units = NonZeroU32::new(self.units)?;
        let edit = match self.op {
            Op::Reserve => Edit::Reserve {
                units,
                cents: NonZeroU32::new(self.cents)?,
            },
            Op::Restock if self.cents == 0 => Edit::Restock { units },
            Op::Restock => return None,
        };
        Some(Command::new(self.id, self.sku, edit))
    }

    // Keep the existing JSON receipts readable by both versions.
    #[cfg(feature = "controls")]
    pub fn stored(cmd: &Command<Edit>) -> Self {
        let (op, units, cents) = match cmd.op {
            Edit::Reserve { units, cents } => (Op::Reserve, units, cents.get()),
            Edit::Restock { units } => (Op::Restock, units, 0),
        };
        Self {
            id: cmd.id.clone(),
            sku: cmd.key,
            op,
            units: units.get(),
            cents,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Basket {
    pub id: String,
    pub(crate) items: Vec<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    sku: u32,
    units: NonZeroU32,
    cents: NonZeroU32,
}

impl Basket {
    pub fn edits(self) -> Option<(String, Vec<(u32, Edit)>)> {
        if !self
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        let edits = self
            .items
            .into_iter()
            .map(|item| {
                let Line { sku, units, cents } = serde_json::from_value(item.into()).ok()?;
                (sku < OFFERS && units.get() <= MAX_STOCK)
                    .then_some((sku, Edit::Reserve { units, cents }))
            })
            .collect::<Option<Vec<_>>>()?;
        Some((self.id, edits))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", content = "remaining", rename_all = "snake_case")]
pub enum Outcome {
    Applied(u32),
    Unavailable,
    Requote,
    Overflow,
    Conflict,
}

#[test]
fn largest_basket_fits_one_receipt() {
    use ramdb_ops::{Attempt, Decision};
    let edits = (0..256)
        .map(|_| {
            (
                OFFERS - 1,
                Edit::Reserve {
                    units: NonZeroU32::new(MAX_STOCK).unwrap(),
                    cents: NonZeroU32::MAX,
                },
            )
        })
        .collect();
    let decision = Decision::Applied {
        replies: vec![Outcome::Applied(MAX_STOCK); 256],
    };
    let bytes = serde_json::to_vec(&Attempt { edits, decision }).unwrap();
    assert!(bytes.len() + "ops:".len() + 64 + 24 <= 65536);
}
