//! One idempotency key covers a whole ordered report. Store sequence numbers
//! with the data so a forgotten receipt can never admit an old report again.
use super::*;
use local::Local;
use ramdb::{Config, Database, Reader};
use serde::de::DeserializeOwned;
use std::path::Path;

pub(super) const FORMAT: &[u8] = b"feed:v1";

/// Identical retries return the original Reply while retained. Older reports are Expired.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub enum Report<R> {
    Reply(Vec<R>),
    Conflict,
    Expired,
    Gap { next: u64 },
}

struct Submission<T: Record> {
    producer: u32,
    sequence: u64,
    edits: Vec<(u32, T::Op)>,
    respond: oneshot::Sender<Report<T::Reply>>,
}

/// Ordered producers with a fixed number of durable report slots per producer.
pub struct Feed<T: Record> {
    owner: Arc<Owner<Submission<T>>>,
    reader: Reader,
    producers: u32,
}
impl<T: Record> Clone for Feed<T> {
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            reader: self.reader.clone(),
            producers: self.producers,
        }
    }
}

fn cursor(producer: u32) -> [u8; 5] {
    let mut key = [b'c'; 5];
    key[1..].copy_from_slice(&producer.to_be_bytes());
    key
}
fn slot(producer: u32, index: u32) -> [u8; 9] {
    let mut key = [b's'; 9];
    key[1..5].copy_from_slice(&producer.to_be_bytes());
    key[5..].copy_from_slice(&index.to_be_bytes());
    key
}
fn latest(value: Option<Vec<u8>>) -> u64 {
    value
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .unwrap_or(0)
}

impl<T> Snapshot<T> {
    /// Last committed sequence, or zero before the first report. None for
    /// unknown producers and tables without producer sequences.
    pub fn latest(&self, producer: u32) -> Option<u64> {
        (producer < self.producers?).then(|| latest(self.view.get(&cursor(producer))))
    }
}

impl<T: Record + Default + Serialize + DeserializeOwned> Feed<T>
where
    T::Op: Serialize + DeserializeOwned,
    T::Reply: Serialize + DeserializeOwned,
{
    /// Both limits must be positive and match across reopens. Use a fresh
    /// directory, separate from tables with arbitrary string IDs.
    pub fn open(dir: impl AsRef<Path>, producers: u32, keep: u32) -> ramdb::Result<Self> {
        let invalid = || {
            ramdb::Error::InvalidArgument("expected dedicated feed directory with matching positive producer and retention limits".into())
        };
        if producers == 0 || keep == 0 {
            return Err(invalid());
        }
        let mut db = Database::open(dir, Config::default())?;
        let config = serde_json::to_vec(&(producers, keep)).unwrap();
        match db.get(FORMAT) {
            None if db.stats().current_lsn == 0 => {
                db.put(FORMAT, &config)?;
                db.sync()?;
            }
            Some(old) if old == config => {}
            _ => return Err(invalid()),
        }
        let reader = db.reader();
        let mut store = Local(db);
        let owner = Owner::start(move |calls| publish_reports::<T>(&mut store, calls, keep));
        Ok(Self {
            owner,
            reader,
            producers,
        })
    }

    /// Submit 1..=256 edits with the next sequence (starts at one).
    /// The entire report and its replies together must fit one JSON item.
    pub async fn append(
        &self,
        producer: u32,
        sequence: u64,
        edits: Vec<(u32, T::Op)>,
    ) -> Result<Report<T::Reply>, Error> {
        if producer >= self.producers || sequence == 0 || !(1..=256).contains(&edits.len()) {
            return Err(Error::Invalid);
        }
        self.owner
            .request(|respond| Submission {
                producer,
                sequence,
                edits,
                respond,
            })
            .await
    }

    /// Read records and producer positions at the same commit.
    pub fn snapshot(&self) -> Result<Snapshot<T>, Error> {
        if self.owner.tx.is_closed() {
            return Err(Error::Closed);
        }
        Ok(Snapshot::new(&self.reader, Some(self.producers)))
    }
}

type Saved<O, R> = (u64, Vec<(u32, O)>, Vec<R>);

fn publish_reports<T: Record + Default + Serialize + DeserializeOwned>(
    store: &mut Local,
    calls: Vec<Submission<T>>,
    keep: u32,
) where
    T::Op: Serialize + DeserializeOwned,
    T::Reply: Serialize + DeserializeOwned,
{
    let mut drafts = Drafts::<T>::new();
    let mut responses = Vec::with_capacity(calls.len());
    let mut changed = false;
    for Submission {
        producer,
        sequence,
        edits,
        respond,
    } in calls
    {
        let head = cursor(producer);
        // The owning Database sees preceding reports even within this commit.
        let last = latest(store.0.get(&head));
        let key = slot(producer, (sequence % u64::from(keep)) as u32);
        let result = if sequence <= last {
            if last - sequence >= u64::from(keep) {
                Report::Expired
            } else {
                let bytes = store.0.get(&key).expect("retained receipt");
                let (saved, original, replies): Saved<T::Op, T::Reply> =
                    serde_json::from_slice(&bytes).unwrap();
                assert_eq!(saved, sequence);
                if original == edits {
                    Report::Reply(replies)
                } else {
                    Report::Conflict
                }
            }
        } else if sequence != last + 1 {
            Report::Gap { next: last + 1 }
        } else {
            let replies: Vec<_> = edits
                .iter()
                .map(|(k, op)| apply(store, &mut drafts, *k, op))
                .collect();
            let bytes = serde_json::to_vec(&(sequence, edits, &replies)).unwrap();
            store.0.put(&key, &bytes).unwrap();
            store.0.put(&head, &sequence.to_le_bytes()).unwrap();
            changed = true;
            Report::Reply(replies)
        };
        responses.push((respond, result));
    }
    commit(store, drafts, changed);
    for (respond, result) in responses {
        let _ = respond.send(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_reports_observe_cursor_and_slot_overwrite_in_one_commit() {
        use Report::*;
        #[derive(Default, Serialize, Deserialize)]
        struct Counter(i32);
        impl Record for Counter {
            type Op = i32;
            type Reply = i32;
            fn apply(&self, n: &i32) -> Change<Self, i32> {
                let value = self.0 + n;
                Change::Set(Counter(value), value)
            }
        }
        let dir = std::env::temp_dir().join(format!("ops-feed-group-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut local = Local(Database::open(&dir, Config::default()).unwrap());
        let mut replies = vec![];
        let calls = [(1, 1), (1, 1), (1, 2), (3, 3), (2, 2), (1, 1)]
            .into_iter()
            .map(|(sequence, n)| {
                let (respond, rx) = oneshot::channel();
                replies.push(rx);
                Submission {
                    producer: 0,
                    sequence,
                    edits: vec![(0, n)],
                    respond,
                }
            })
            .collect();
        publish_reports::<Counter>(&mut local, calls, 1);
        let got: Vec<_> = replies
            .into_iter()
            .map(|mut r| r.try_recv().unwrap())
            .collect();
        assert_eq!(
            got,
            [
                Reply(vec![1]),
                Reply(vec![1]),
                Conflict,
                Gap { next: 2 },
                Reply(vec![3]),
                Expired
            ]
        );
        assert_eq!(local.0.stats().current_lsn, 1);
        drop(local);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_group_cannot_advance_a_feed_or_evict_its_receipt() {
        #[derive(Default, Serialize, Deserialize)]
        struct Score(u32);
        impl Record for Score {
            type Op = i8;
            type Reply = u32;
            fn apply(&self, n: &i8) -> Change<Self, u32> {
                match n {
                    0 => Change::Keep(self.0),
                    1 => Change::Set(Self(self.0 + 1), self.0 + 1),
                    _ => panic!("fail after staging a report"),
                }
            }
        }
        let dir = std::env::temp_dir().join(format!("ops-feed-fail-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let feed = Feed::<Score>::open(&dir, 1, 1).unwrap();
        let original = vec![(3, 0), (3, 1), (3, 0)];
        assert_eq!(
            feed.append(0, 1, original.clone()).await,
            Ok(Report::Reply(vec![0, 1, 1]))
        );
        drop(feed);
        let mut store = Local(ramdb::Database::open(&dir, ramdb::Config::default()).unwrap());
        let (first, mut rx) = oneshot::channel();
        let (second, _) = oneshot::channel();
        let calls = vec![
            Submission {
                producer: 0,
                sequence: 2,
                edits: vec![(3, 1)],
                respond: first,
            },
            Submission {
                producer: 0,
                sequence: 3,
                edits: vec![(3, -1)],
                respond: second,
            },
        ];
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| publish_reports::<Score>(
                &mut store, calls, 1
            )))
            .is_err()
        );
        assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        drop(store);
        let feed = Feed::<Score>::open(&dir, 1, 1).unwrap();
        assert_eq!(feed.snapshot().unwrap().latest(0), Some(1));
        assert_eq!(
            feed.append(0, 1, original).await,
            Ok(Report::Reply(vec![0, 1, 1]))
        );
        assert_eq!(feed.snapshot().unwrap().get(3).0, 1);
        drop(feed);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
