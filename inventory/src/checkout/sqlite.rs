//! Direct SQL control with the same request queue, grouping and wire format.
use super::*;
use ramdb_ops::ProcedureStore;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::BTreeMap;

pub(super) fn open(root: &Path) -> Shop {
    std::fs::create_dir_all(root).unwrap();
    let file = root.join("checkout.sqlite");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;
        BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS offers(sku INTEGER PRIMARY KEY,cents INTEGER,stock INTEGER);
        CREATE TABLE IF NOT EXISTS credit(id INTEGER PRIMARY KEY,balance INTEGER);
        CREATE TABLE IF NOT EXISTS loyalty(id INTEGER PRIMARY KEY,points INTEGER);
        CREATE TABLE IF NOT EXISTS receipts(id TEXT PRIMARY KEY,data BLOB NOT NULL) WITHOUT ROWID;",
    )
    .unwrap();
    if !db
        .prepare("SELECT 1 FROM offers LIMIT 1")
        .unwrap()
        .exists([])
        .unwrap()
    {
        let mut insert = db.prepare("INSERT INTO offers VALUES(?,?,?)").unwrap();
        for sku in 0..OFFERS {
            let o = Offer::initial(sku);
            insert.execute((sku, o.cents, o.stock)).unwrap();
        }
        let mut credit = db.prepare("INSERT INTO credit VALUES(?,?)").unwrap();
        let mut loyalty = db.prepare("INSERT INTO loyalty VALUES(?,0)").unwrap();
        for customer in 0..CUSTOMERS {
            credit.execute((customer, CREDIT)).unwrap();
            loyalty.execute([customer]).unwrap();
        }
    }
    db.execute_batch("COMMIT").unwrap();
    Shop {
        orders: Procedures::start(Sql(db)),
        reads: Reads::Sql(file),
    }
}

struct Sql(Connection);

fn offer(db: &Connection, sku: u32) -> Offer {
    db.prepare_cached("SELECT cents,stock FROM offers WHERE sku=?")
        .unwrap()
        .query_row([sku], |r| {
            Ok(Offer {
                sku,
                cents: r.get(0)?,
                stock: r.get(1)?,
            })
        })
        .unwrap()
}

fn pay(db: &Connection, order: &Checkout) -> Result<Paid, Declined> {
    // Check every possible decline before the first write so earlier
    // orders in this transaction never need to roll back.
    let mut items = BTreeMap::new();
    let mut charged = 0;
    for (index, (sku, edit)) in order.items.iter().enumerate() {
        let item = items.entry(*sku).or_insert_with(|| offer(db, *sku));
        let (next, cost) = reserve(*item, edit, index)?;
        *item = next;
        charged += cost;
    }
    let balance = db
        .prepare_cached(
            "UPDATE credit SET balance=balance-?1 WHERE id=?2 AND balance>=?1 RETURNING balance",
        )
        .unwrap()
        .query_row((charged, order.customer), |r| r.get(0))
        .optional()
        .unwrap()
        .ok_or(Declined::InsufficientCredit)?;
    let earned = charged / 100;
    let points = db
        .prepare_cached("UPDATE loyalty SET points=points+? WHERE id=? RETURNING points")
        .unwrap()
        .query_row((earned, order.customer), |r| r.get(0))
        .unwrap();
    let mut save = db
        .prepare_cached("UPDATE offers SET stock=? WHERE sku=?")
        .unwrap();
    for (sku, item) in items {
        assert_eq!(save.execute((item.stock, sku)).unwrap(), 1);
    }
    Ok(Paid {
        charged,
        balance,
        earned,
        points,
    })
}

impl ProcedureStore<Checkout> for Sql {
    fn begin(&mut self) {
        self.0.execute_batch("BEGIN IMMEDIATE").unwrap()
    }
    fn decide(&mut self, id: &str, order: &Checkout) -> Receipt<Result<Paid, Declined>> {
        let db = &self.0;
        let saved: Option<Vec<u8>> = db
            .prepare_cached("SELECT data FROM receipts WHERE id=?")
            .unwrap()
            .query_row([id], |r| r.get(0))
            .optional()
            .unwrap();
        if let Some(bytes) = saved {
            let (original, result): (Checkout, _) = serde_json::from_slice(&bytes).unwrap();
            return if original == *order {
                Receipt::Reply(result)
            } else {
                Receipt::Conflict
            };
        }
        let decision = pay(db, order);
        db.prepare_cached("INSERT INTO receipts VALUES(?,?)")
            .unwrap()
            .execute((id, serde_json::to_vec(&(order, &decision)).unwrap()))
            .unwrap();
        Receipt::Reply(decision)
    }
    fn commit(&mut self) {
        self.0.execute_batch("COMMIT").unwrap()
    }
}

pub(super) fn statement(file: &Path, q: Query) -> Statement {
    let mut db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let tx = db.transaction().unwrap();
    let (balance, points) = tx
        .query_row(
            "SELECT balance,points FROM credit JOIN loyalty USING(id) WHERE id=?",
            [q.customer],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let items = q.skus.into_iter().map(|sku| offer(&tx, sku)).collect();
    Statement {
        balance,
        points,
        items,
    }
}
