//! One receiver freezes a group before taking its view. No result, including
//! a business rejection or read, can escape through the channel before release.
use super::{Backend, Objects, Record, invalid, key, stopped};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, io};
use tokio::sync::{mpsc, oneshot};

type Delivery = Box<dyn FnOnce()>;
type Decision<T> = Box<dyn FnOnce(&mut T) -> (bool, Delivery) + Send>;
enum Action<T> {
    Read(oneshot::Sender<T>),
    Update(Decision<T>),
}
impl<T> Action<T> {
    fn update<R: Send + 'static>(
        tx: oneshot::Sender<io::Result<R>>,
        decide: impl FnOnce(&mut T) -> io::Result<R> + Send + 'static,
    ) -> Self {
        Self::Update(Box::new(move |draft| {
            let result = decide(draft);
            (
                result.is_ok(),
                Box::new(move || {
                    let _ = tx.send(result);
                }),
            )
        }))
    }
}

struct Job<T> {
    key: String,
    action: Action<T>,
}

pub(super) const MAX_GROUP: usize = 32;

pub(super) fn start_groups<T: Send + 'static, J: Send + 'static>(
    mut pool: Objects<T>,
    limit: usize,
    run: fn(&mut Objects<T>, Vec<J>) -> io::Result<()>,
) -> io::Result<mpsc::Sender<J>> {
    if !(1..=MAX_GROUP).contains(&limit) {
        return Err(invalid("expected 1 to 32 calls per group"));
    }
    let (tx, mut rx) = mpsc::channel::<J>(64);
    std::thread::Builder::new().spawn(move || {
        while let Some(first) = rx.blocking_recv() {
            let mut jobs = vec![first];
            while jobs.len() < limit {
                let Ok(next) = rx.try_recv() else { break };
                jobs.push(next);
            }
            // On error all senders drop. Never deliver or replay uncertain edits.
            if let Err(e) = run(&mut pool, jobs) {
                eprintln!("object group failed: {e}");
                if pool.backend.is_none() {
                    return;
                }
            }
        }
        if let Err(e) = pool.finish() {
            eprintln!("closing pool failed: {e}");
        }
    })?;
    Ok(tx)
}

impl<T> Objects<T> {
    /// Private input for a frozen group. The view alone cannot authorize replies.
    pub(super) fn group_base(&self) -> io::Result<(u64, std::sync::Arc<super::BlockView>)> {
        Ok(match self.backend.as_ref().ok_or_else(stopped)? {
            Backend::Local(gate) => (0, gate.reader().current()),
            #[cfg(feature = "s3")]
            Backend::Remote(owner) => (owner.epoch(), std::sync::Arc::new(owner.execution_view()?)),
        })
    }

    /// A write fences the entire group. Even a group containing only reads or
    /// conflicts must establish ownership after every request has arrived.
    pub(super) fn commit_group(&mut self, writes: &[(String, Vec<u8>)]) -> io::Result<()> {
        if !writes.is_empty() {
            return self.publish_all(writes);
        }
        #[cfg(feature = "s3")]
        if let Backend::Remote(owner) = self.backend.as_mut().ok_or_else(stopped)? {
            owner.check_current()?;
        }
        Ok(())
    }
}

/// Bounded single-owner queue. Updates to an ID run in admission order.
/// Different IDs can share one atomic publication. There is no batch timer.
pub struct Batched<T>(mpsc::Sender<Job<T>>);

impl<T> Clone for Batched<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Default + Serialize + DeserializeOwned + Send + 'static> Batched<T> {
    /// Drain up to `limit` already admitted calls (1 through 32) per publication.
    /// The queue holds another 64 calls. Build outside Tokio with an S3 owner.
    pub fn start(pool: Objects<T>, limit: usize) -> io::Result<Self> {
        Ok(Self(start_groups(pool, limit, Objects::run_group)?))
    }

    async fn request<R>(
        &self,
        id: &str,
        action: impl FnOnce(oneshot::Sender<R>) -> Action<T>,
    ) -> io::Result<R> {
        let key = key(id)?;
        let (tx, rx) = oneshot::channel();
        self.0
            .try_send(Job {
                key,
                action: action(tx),
            })
            .map_err(|_| io::Error::other("object queue unavailable"))?;
        rx.await
            .map_err(|_| io::Error::other("group outcome unknown"))
    }

    /// Read the published snapshot at group entry, never an intermediate draft.
    pub async fn read(&self, id: &str) -> io::Result<T> {
        self.request(id, Action::Read).await
    }

    /// Run a trusted, synchronous decision. Keep all effects in the draft and
    /// return owned reply data. Returning Err discards this decision’s edits.
    /// Cancellation after admission cannot retract an edit. An error can mean
    /// the group committed. Reconcile before resubmitting.
    pub async fn update<R: Send + 'static>(
        &self,
        id: &str,
        decide: impl FnOnce(&mut T) -> io::Result<R> + Send + 'static,
    ) -> io::Result<R> {
        self.request(id, |tx| Action::update(tx, decide)).await?
    }
}

impl<T: Default + Serialize + DeserializeOwned + 'static> Objects<T> {
    fn run_group(&mut self, jobs: Vec<Job<T>>) -> io::Result<()> {
        let (_, base) = self.group_base()?;
        let load = |key: &str| -> io::Result<(u64, T)> {
            let Some(bytes) = base.view.get(key.as_bytes()) else {
                return Ok((0, T::default()));
            };
            let record: Record = serde_json::from_slice(&bytes)?;
            Ok((record.rev, serde_json::from_value(record.data)?))
        };
        let mut edits = BTreeMap::<String, Record>::new();
        let mut replies = Vec::<Delivery>::with_capacity(jobs.len());
        for Job { key, action } in jobs {
            match action {
                Action::Read(tx) => {
                    let (_, value) = load(&key)?;
                    replies.push(Box::new(move || {
                        let _ = tx.send(value);
                    }));
                }
                Action::Update(decide) => {
                    let (rev, mut draft) = match edits.get(&key) {
                        Some(r) => (r.rev, serde_json::from_value(r.data.clone())?),
                        None => load(&key)?,
                    };
                    let before = serde_json::to_value(&draft)?;
                    let (accepted, reply) = decide(&mut draft);
                    replies.push(reply);
                    if !accepted {
                        continue;
                    }
                    let data = serde_json::to_value(&draft)?;
                    // Even offsetting edits must pass the write fence.
                    if before != data {
                        edits.insert(key, Record { rev, data });
                    }
                }
            }
        }
        drop(base);
        let mut writes = Vec::with_capacity(edits.len());
        for (key, record) in edits {
            let bytes = Self::encode(&key, record.rev, record.data)?;
            writes.push((key, bytes));
        }
        self.commit_group(&writes)?;
        for send in replies {
            send();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
