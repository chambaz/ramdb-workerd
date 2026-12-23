use ramdb_ops::{
    Change::{self, Keep, Set},
    Receipt, Record, Table,
};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct Seats(u8);

#[derive(Eq, PartialEq, Serialize, Deserialize)]
enum Op {
    Book,
    Cancel,
}

impl Record for Seats {
    type Op = Op;
    type Reply = Reply;

    fn apply(&self, op: &Op) -> Change<Self, Self::Reply> {
        match op {
            Op::Book if self.0 == 4 => Keep(Reply::Full),
            Op::Cancel if self.0 == 0 => Keep(Reply::Empty),
            Op::Book => Set(Self(self.0 + 1), Reply::Booked),
            Op::Cancel => Set(Self(self.0 - 1), Reply::Cancelled),
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Reply {
    Booked,
    Cancelled,
    Full,
    Empty,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = std::env::args().nth(1).expect("pass a database directory");
    let (seats, view) = Table::<Seats>::open(directory)?;
    let receipt = seats.submit("order-1", 7, Op::Book).await?;
    let replay = seats.submit("order-1", 7, Op::Book).await?;
    let conflict = seats.submit("order-1", 7, Op::Cancel).await?;
    assert_eq!(conflict, Receipt::Conflict);
    println!(
        "Original {receipt:?}, replay {replay:?}, {} booked",
        view.get(7)?.0
    );
    Ok(())
}
