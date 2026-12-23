use crate::model::{Change, OFFERS, Offer, Outcome, Search};
use ramdb::{Config, Database, Reader};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    cell::OnceCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub enum Store {
    Ram(Database),
    Sql(Connection),
}

#[derive(Clone)]
pub enum Catalog {
    Ram(Reader),
    Sql(PathBuf),
}

fn encode(o: Offer) -> [u8; 8] {
    ((o.cents as u64) << 32 | o.stock as u64).to_le_bytes()
}
fn decode(sku: u32, b: &[u8]) -> Offer {
    let bits = u64::from_le_bytes(b.try_into().unwrap());
    Offer {
        sku,
        cents: (bits >> 32) as u32,
        stock: bits as u32,
    }
}
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Offer> {
    Ok(Offer {
        sku: r.get(0)?,
        cents: r.get(1)?,
        stock: r.get(2)?,
    })
}
pub fn open(engine: &str, root: &Path) -> (Store, Catalog) {
    std::fs::create_dir_all(root).unwrap();
    match engine {
        "ramdb" => {
            let mut db = Database::open(root.join("ramdb"), Config::default()).unwrap();
            if db.stats().current_lsn == 0 {
                let epoch = db.begin_epoch();
                for sku in 0..OFFERS {
                    epoch
                        .put(&sku.to_be_bytes(), &encode(Offer::initial(sku)))
                        .unwrap();
                }
                epoch.sync().unwrap();
            }
            let reader = db.reader();
            (Store::Ram(db), Catalog::Ram(reader))
        }
        "sqlite" => {
            let file = root.join("inventory.sqlite");
            let c = Connection::open(&file).unwrap();
            c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS offers(sku INTEGER PRIMARY KEY,cents INTEGER,stock INTEGER);
                CREATE TABLE IF NOT EXISTS receipts(id TEXT PRIMARY KEY, data BLOB NOT NULL) WITHOUT ROWID;").unwrap();
            if !c
                .prepare("SELECT 1 FROM offers LIMIT 1")
                .unwrap()
                .exists([])
                .unwrap()
            {
                let mut insert = c.prepare("INSERT INTO offers VALUES(?,?,16)").unwrap();
                for sku in 0..OFFERS {
                    insert.execute((sku, Offer::initial(sku).cents)).unwrap();
                }
            }
            c.execute_batch("COMMIT").unwrap();
            (Store::Sql(c), Catalog::Sql(file))
        }
        _ => panic!("expected ramdb or sqlite"),
    }
}

impl Catalog {
    pub fn quote(&self, q: Search) -> Option<Offer> {
        match self {
            Self::Ram(r) => {
                let view = r.snapshot();
                q.ids
                    .into_iter()
                    .map(|sku| {
                        view.get_with(&sku.to_be_bytes(), |v| decode(sku, v))
                            .unwrap()
                    })
                    .filter(|o| o.stock >= q.units)
                    .min_by_key(|o| (o.cents, o.sku))
            }
            Self::Sql(file) => {
                // A process serves one pool. Each runtime thread keeps a read connection.
                thread_local! {static READ:OnceCell<Connection>=const{OnceCell::new()};}
                READ.with(|slot| {
                    let c = slot.get_or_init(|| {
                        let c = Connection::open_with_flags(
                            file,
                            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                        )
                        .unwrap();
                        c.execute_batch("PRAGMA mmap_size=1073741824").unwrap();
                        c
                    });
                    let marks = vec!["?"; q.ids.len()].join(",");
                    let mut s = c
                        .prepare_cached(&format!(
                            "SELECT sku,cents,stock FROM offers
                        WHERE stock>=? AND sku IN ({marks}) ORDER BY cents,sku LIMIT 1"
                        ))
                        .unwrap();
                    s.query_row(
                        rusqlite::params_from_iter(std::iter::once(q.units).chain(q.ids)),
                        row,
                    )
                    .optional()
                    .unwrap()
                })
            }
        }
    }
}

impl Store {
    fn offer(&self, sku: u32) -> Offer {
        match self {
            Self::Ram(d) => d.get_with(&sku.to_be_bytes(), |v| decode(sku, v)).unwrap(),
            Self::Sql(c) => c
                .prepare_cached("SELECT sku,cents,stock FROM offers WHERE sku=?")
                .unwrap()
                .query_row([sku], row)
                .unwrap(),
        }
    }
    fn save(&mut self, o: Offer) {
        match self {
            Self::Ram(d) => d.put(&o.sku.to_be_bytes(), &encode(o)).unwrap(),
            Self::Sql(c) => {
                assert_eq!(
                    1,
                    c.prepare_cached("UPDATE offers SET stock=? WHERE sku=?")
                        .unwrap()
                        .execute((o.stock, o.sku))
                        .unwrap()
                );
            }
        }
    }
    // Fixed-width big-endian SKU keys always start with zero. Receipt keys start with '@'.
    fn receipt(&self, id: &str) -> Option<(Change, Outcome)> {
        let bytes: Option<Vec<u8>> = match self {
            Self::Ram(d) => d.get(format!("@{id}").as_bytes()),
            Self::Sql(c) => c
                .prepare_cached("SELECT data FROM receipts WHERE id=?")
                .unwrap()
                .query_row([id], |r| r.get(0))
                .optional()
                .unwrap(),
        };
        bytes.map(|b| serde_json::from_slice(&b).unwrap())
    }
    fn record(&mut self, change: &Change, result: Outcome) {
        let b = serde_json::to_vec(&(change, result)).unwrap();
        match self {
            Self::Ram(d) => d.put(format!("@{}", change.id).as_bytes(), &b).unwrap(),
            Self::Sql(c) => {
                c.prepare_cached("INSERT INTO receipts VALUES(?,?)")
                    .unwrap()
                    .execute(params![change.id, b])
                    .unwrap();
            }
        }
    }

    pub fn commit(&mut self, calls: &[crate::Call], fold: bool) -> Vec<Vec<Outcome>> {
        if let Self::Sql(c) = self {
            c.execute_batch("BEGIN IMMEDIATE").unwrap();
        }
        // RamDB puts join the current epoch. Only sync publishes it to Reader.
        let mut drafts = BTreeMap::new();
        let mut changed = false;
        let mut replies = Vec::new();
        for (commands, _) in calls {
            let mut reply = Vec::with_capacity(commands.len());
            for cmd in commands {
                // The writer sees its pending receipts, even across different SKUs.
                if let Some((original, result)) = self.receipt(&cmd.id) {
                    reply.push(if original == *cmd {
                        result
                    } else {
                        Outcome::Conflict
                    });
                    continue;
                }
                let offer = drafts.entry(cmd.sku).or_insert_with(|| self.offer(cmd.sku));
                let result = offer.apply(cmd);
                self.record(cmd, result);
                changed = true;
                reply.push(result);
                if !fold {
                    self.save(drafts.remove(&cmd.sku).unwrap());
                }
            }
            replies.push(reply);
        }
        for o in drafts.into_values() {
            self.save(o);
        }
        match self {
            Self::Ram(d) if changed => {
                d.sync().unwrap();
            }
            Self::Ram(_) => {}
            Self::Sql(c) => c.execute_batch("COMMIT").unwrap(),
        }
        replies
    }
}
