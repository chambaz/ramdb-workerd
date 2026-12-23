use super::*;
use ramdb::{Config, Database, Reader, SnapshotHandle};
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::Path;

/// Latest committed point reads. An absent record has its default value.
pub struct View<T: Record> {
    reader: Reader,
    owner: mpsc::WeakSender<Call<T>>,
}

impl<T: Record + Default + DeserializeOwned> View<T> {
    fn check_open(&self) -> Result<(), Error> {
        // Never hold the owner or a sender through a user-defined decode.
        if self.owner.upgrade().is_none_or(|tx| tx.is_closed()) {
            return Err(Error::Closed);
        }
        Ok(())
    }

    /// Pin one committed version for all reads through the snapshot.
    pub fn snapshot(&self) -> Result<Snapshot<T>, Error> {
        self.check_open()?;
        Ok(Snapshot::new(&self.reader, None))
    }

    pub fn get(&self, key: u32) -> Result<T, Error> {
        self.check_open()?;
        Ok(decode(self.reader.get(&key.to_be_bytes())))
    }
}

impl<T: Record> Clone for View<T> {
    fn clone(&self) -> Self {
        Self {
            reader: self.reader.clone(),
            owner: self.owner.clone(),
        }
    }
}

/// Drop promptly so RamDB can reclaim old versions.
pub struct Snapshot<T> {
    pub(super) view: ramdb::ReadView,
    pub(super) producers: Option<u32>,
    marker: std::marker::PhantomData<fn() -> T>,
}
impl<T: Default + DeserializeOwned> Snapshot<T> {
    pub(super) fn new(reader: &Reader, producers: Option<u32>) -> Self {
        Self {
            view: reader.snapshot(),
            producers,
            marker: std::marker::PhantomData,
        }
    }
    pub fn get(&self, key: u32) -> T {
        decode(self.view.get(&key.to_be_bytes()))
    }
    pub fn lsn(&self) -> u64 {
        self.view.lsn()
    }
}

pub(super) fn decode<T: DeserializeOwned + Default>(bytes: Option<Vec<u8>>) -> T {
    bytes
        .map(|b| serde_json::from_slice(&b).unwrap())
        .unwrap_or_default()
}

pub(super) struct Local {
    pub(super) db: Database,
    pending: Option<SnapshotHandle>,
}

impl Local {
    pub(super) fn open(dir: impl AsRef<Path>) -> ramdb::Result<Self> {
        // RamDB recommends a snapshot after four segments or the previous
        // snapshot's size, whichever is larger. Keep small stores cheap to reopen.
        let config = Config {
            wal_file_threshold: 16 * 1024 * 1024,
            ..Config::default()
        };
        Ok(Self::new(Database::open(dir, config)?))
    }

    pub(super) fn new(db: Database) -> Self {
        Self { db, pending: None }
    }

    fn finish_snapshot(&mut self) {
        if let Some(handle) = self.pending.take()
            && let Err(error) = handle.wait()
        {
            // The group is already durable. RamDB backs off future attempts.
            let _ = writeln!(
                std::io::stderr().lock(),
                "ramdb-ops snapshot failed: {error}"
            );
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.finish_snapshot();
    }
}

impl<T: Record + Default + Serialize + DeserializeOwned> Table<T>
where
    T::Op: Serialize + DeserializeOwned,
    T::Reply: Serialize + DeserializeOwned,
{
    /// One record type per dedicated directory. Keep the default value
    /// and JSON schema stable. State, operations and replies must round-trip
    /// losslessly. Bound values before admission to fit RamDB items.
    pub fn open(dir: impl AsRef<Path>) -> ramdb::Result<(Self, View<T>)> {
        Self::open_seeded(dir, std::iter::empty())
    }

    /// Like [Self::open], but load initial records in one durable commit
    /// without creating receipts. Only consumes rows at recovered LSN zero.
    /// An empty iterator leaves the table uninitialized. Last key wins.
    pub fn open_seeded(
        dir: impl AsRef<Path>,
        rows: impl IntoIterator<Item = (u32, T)>,
    ) -> ramdb::Result<(Self, View<T>)> {
        let mut store = Local::open(dir)?;
        if store.db.get(feed::FORMAT).is_some() || store.db.get(procedure::FORMAT).is_some() {
            return Err(ramdb::Error::InvalidArgument(
                "expected a dedicated table directory".into(),
            ));
        }
        if store.db.stats().current_lsn == 0 {
            let mut rows = rows.into_iter().peekable();
            if rows.peek().is_some() {
                let epoch = store.db.begin_epoch();
                for (key, value) in rows {
                    let bytes = serde_json::to_vec(&value)
                        .map_err(|e| ramdb::Error::InvalidArgument(e.to_string()))?;
                    epoch.put(&key.to_be_bytes(), &bytes)?;
                }
                epoch.sync()?;
            }
        }
        let reader = store.db.reader();
        let table = Self::start(store);
        let view = View {
            reader,
            owner: table.0.tx.downgrade(),
        };
        Ok((table, view))
    }
}

// Record keys are four bytes. Receipt keys are at least five.
fn receipt_key(id: &str) -> String {
    format!("ops:{id}")
}

impl<T: Record + Default + Serialize + DeserializeOwned> Store<T> for Local
where
    T::Op: Serialize + DeserializeOwned,
    T::Reply: Serialize + DeserializeOwned,
{
    fn load(&self, key: u32) -> T {
        decode(self.db.get(&key.to_be_bytes()))
    }
    fn save(&mut self, key: u32, state: &T) {
        self.db
            .put(&key.to_be_bytes(), &serde_json::to_vec(state).unwrap())
            .unwrap()
    }
    fn receipt(&self, id: &str) -> Option<Saved<T::Op, T::Reply>> {
        self.db.get(receipt_key(id).as_bytes()).map(|b| {
            // Existing single-command receipts are JSON pairs.
            if b.starts_with(b"[") {
                let (command, reply) = serde_json::from_slice(&b).unwrap();
                Saved::Single(command, reply)
            } else {
                Saved::All(serde_json::from_slice(&b).unwrap())
            }
        })
    }
    fn record(&mut self, cmd: &Command<T::Op>, reply: &T::Reply) {
        self.db
            .put(
                receipt_key(&cmd.id).as_bytes(),
                &serde_json::to_vec(&(cmd, reply)).unwrap(),
            )
            .unwrap()
    }
    fn record_all(&mut self, id: &str, attempt: &Attempt<T::Op, T::Reply>) {
        self.db
            .put(
                receipt_key(id).as_bytes(),
                &serde_json::to_vec(attempt).unwrap(),
            )
            .unwrap()
    }
    fn commit(&mut self, changed: bool) {
        self.publish(changed)
    }
}

impl Local {
    pub(super) fn publish(&mut self, changed: bool) {
        if self
            .pending
            .as_ref()
            .is_some_and(SnapshotHandle::is_finished)
        {
            self.finish_snapshot();
        }
        if !changed {
            return;
        }
        if self.pending.is_none() && self.db.snapshot_recommended() {
            let (_, handle) = self.db.sync_and_snapshot().unwrap();
            self.pending = Some(handle);
        } else {
            self.db.sync().unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn snapshot_error_does_not_undo_the_commit_or_stop_the_writer() {
        use crate::tests::Count;
        let dir = std::env::temp_dir().join(format!("ops-snap-fail-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let config = Config {
            wal_file_threshold: 512,
            ..Default::default()
        };
        let mut store = Local::new(Database::open(&dir, config).unwrap());
        store.db.put(b"seed", &[0; 4096]).unwrap();
        store.db.sync().unwrap();
        assert!(store.db.snapshot_recommended());
        // Reject the snapshot file without breaking the commit's WAL writes.
        let blocked = dir.join("__2.snap.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let (respond, mut rx) = oneshot::channel();
        let call = Call::Batch {
            commands: vec![Command::new("a", 1, 20)],
            respond,
        };
        publish::<Count>(&mut store, vec![call], true);
        assert_eq!(store.db.reader().snapshot().lsn(), 2);
        store.finish_snapshot();
        assert_eq!(store.db.stats().snapshot_failures, 1);
        assert_eq!(rx.try_recv().unwrap(), [Receipt::Reply(Some(20))]);
        std::fs::remove_dir(blocked).unwrap();
        let table = Table::<Count>::start(store);
        assert_eq!(table.submit("b", 2, 30).await, Ok(Receipt::Reply(Some(30))));
        drop(table);
        let (table, view) = Table::<Count>::open(&dir).unwrap();
        assert_eq!((view.get(1), view.get(2)), (Ok(Count(20)), Ok(Count(30))));
        drop((table, view));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
