use super::*;
use ramdb::{Config, Database, Reader};
use serde::de::DeserializeOwned;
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

fn decode<T: DeserializeOwned + Default>(bytes: Option<Vec<u8>>) -> T {
    bytes
        .map(|b| serde_json::from_slice(&b).unwrap())
        .unwrap_or_default()
}

pub(super) struct Local(pub(super) Database);

impl<T: Record + Default + Serialize + DeserializeOwned> Table<T>
where
    T::Op: Serialize + DeserializeOwned,
    T::Reply: Serialize + DeserializeOwned,
{
    /// One record type per dedicated directory. Keep the default value
    /// and JSON schema stable. State, operations and replies must round-trip
    /// losslessly. Bound values before admission to fit RamDB items.
    pub fn open(dir: impl AsRef<Path>) -> ramdb::Result<(Self, View<T>)> {
        let db = Database::open(dir, Config::default())?;
        if db.get(feed::FORMAT).is_some() {
            return Err(ramdb::Error::InvalidArgument(
                "use Feed::open for this directory".into(),
            ));
        }
        let reader = db.reader();
        let table = Self::start(Local(db));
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
        decode(self.0.get(&key.to_be_bytes()))
    }
    fn save(&mut self, key: u32, state: &T) {
        self.0
            .put(&key.to_be_bytes(), &serde_json::to_vec(state).unwrap())
            .unwrap()
    }
    fn receipt(&self, id: &str) -> Option<(Command<T::Op>, T::Reply)> {
        self.0
            .get(receipt_key(id).as_bytes())
            .map(|b| serde_json::from_slice(&b).unwrap())
    }
    fn record(&mut self, cmd: &Command<T::Op>, reply: &T::Reply) {
        self.0
            .put(
                receipt_key(&cmd.id).as_bytes(),
                &serde_json::to_vec(&(cmd, reply)).unwrap(),
            )
            .unwrap()
    }
    fn commit(&mut self, changed: bool) {
        if changed {
            self.0.sync().unwrap();
        }
    }
}
