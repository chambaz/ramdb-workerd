use serde::{Deserialize, Serialize};

pub const OFFERS: u32 = 1 << 21;
pub const MAX_STOCK: u32 = 1_000_000_000;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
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

    // Decide in admission order. Only the final stock needs to be stored,
    // but each caller gets the value at its own position in that order.
    pub fn apply(&mut self, change: &Change) -> Outcome {
        match change.op {
            Op::Reserve if self.cents != change.cents => Outcome::Requote,
            Op::Reserve if self.stock < change.units => Outcome::Unavailable,
            Op::Reserve => {
                self.stock -= change.units;
                Outcome::Applied(self.stock)
            }
            Op::Restock if change.units > MAX_STOCK - self.stock => Outcome::Overflow,
            Op::Restock => {
                self.stock += change.units;
                Outcome::Applied(self.stock)
            }
        }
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
pub struct Change {
    pub id: String,
    pub op: Op,
    pub sku: u32,
    pub units: u32,
    #[serde(default)]
    pub cents: u32,
}
impl Change {
    pub fn valid(&self) -> bool {
        (1..=64).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && self.sku < OFFERS
            && (1..=MAX_STOCK).contains(&self.units)
            && (self.op == Op::Reserve) == (self.cents > 0)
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
