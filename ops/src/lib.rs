//! Ordered operations with durable, replayable replies.
//! See examples/seats.rs for a complete local application.

mod collection;
mod feed;
mod local;
mod procedure;
pub use collection::{Collection, Counter, Rows};
pub use feed::{Feed, Report};
pub use local::{Snapshot, View};
pub use procedure::{Draft, Procedure, ProcedureStore, ProcedureView, Procedures};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::{mpsc, oneshot};

/// Implement one deterministic decision. Do no I/O or external work here.
pub trait Record: Sized + Send + 'static {
    type Op: Eq + Send + 'static;
    type Reply: Send + 'static;
    fn apply(&self, op: &Self::Op) -> Change<Self, Self::Reply>;
}

/// Both variants persist the decision. Only Set replaces the record.
pub enum Change<S, R> {
    Set(S, R),
    Keep(R),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Command<O> {
    pub id: String,
    pub key: u32,
    pub op: O,
}

impl<O> Command<O> {
    pub fn new(id: impl Into<String>, key: u32, op: O) -> Self {
        Self {
            id: id.into(),
            key,
            op,
        }
    }
}

/// One decision for an ordered list. Rejection discards every edit.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision<R> {
    Applied { replies: Vec<R> },
    Rejected { index: usize, reason: R },
}

/// Storage adapters keep the entire input, even after the first rejection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt<O, R> {
    pub edits: Vec<(u32, O)>,
    pub decision: Decision<R>,
}

#[derive(Clone, Debug)]
pub enum Saved<O, R> {
    Single(Command<O>, R),
    All(Attempt<O, R>),
}

/// An ID belongs to one request across the whole table.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub enum Receipt<R> {
    Reply(R),
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Empty or oversized batch, or empty or oversized ID. Nothing was queued.
    Invalid,
    /// Nothing was queued.
    Busy,
    /// The owner stopped. Resolve the cause before reopening and replaying.
    Closed,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Closed => "writer stopped, outcome unknown",
            Self::Invalid => "invalid batch or id",
            Self::Busy => "admission queue full",
        })
    }
}
impl std::error::Error for Error {}

/// Single-owner storage adapter. Receipt lookups and loads see earlier
/// writes in this transaction. Only commit publishes to external readers.
/// Drop must discard uncommitted changes.
/// On storage failure stop the writer (unwind), never return success.
pub trait Store<T: Record>: Send + 'static {
    fn begin(&mut self) {}
    fn load(&self, key: u32) -> T;
    fn save(&mut self, key: u32, state: &T);
    fn receipt(&self, id: &str) -> Option<Saved<T::Op, T::Reply>>;
    fn record(&mut self, cmd: &Command<T::Op>, reply: &T::Reply);
    fn record_all(&mut self, id: &str, attempt: &Attempt<T::Op, T::Reply>);
    fn commit(&mut self, changed: bool);
}

enum Call<T: Record> {
    Batch {
        commands: Vec<Command<T::Op>>,
        respond: oneshot::Sender<Vec<Receipt<T::Reply>>>,
    },
    All {
        id: String,
        edits: Vec<(u32, T::Op)>,
        respond: oneshot::Sender<Receipt<Decision<T::Reply>>>,
    },
}

/// Dropping the last handle closes admission and waits for the writer to drain.
pub struct Table<T: Record>(Arc<Owner<Call<T>>>);
struct Owner<C> {
    // Drop order matters. Disconnect the queue before joining the writer.
    tx: mpsc::Sender<C>,
    _writer: JoinOnDrop,
}
struct JoinOnDrop(Option<std::thread::JoinHandle<()>>);
impl Drop for JoinOnDrop {
    fn drop(&mut self) {
        let _ = self.0.take().unwrap().join();
    }
}
impl<T: Record> Clone for Table<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Record> Table<T> {
    pub fn start(store: impl Store<T>) -> Self {
        Self::spawn(store, true)
    }

    /// Benchmark control. Still commits the group atomically.
    pub fn unmerged(store: impl Store<T>) -> Self {
        Self::spawn(store, false)
    }

    fn spawn(mut store: impl Store<T>, merge: bool) -> Self {
        Self(Owner::start(move |calls| publish(&mut store, calls, merge)))
    }

    pub async fn submit(
        &self,
        id: impl Into<String>,
        key: u32,
        op: T::Op,
    ) -> Result<Receipt<T::Reply>, Error> {
        let mut replies = self.batch(vec![Command::new(id, key, op)]).await?;
        Ok(replies.pop().unwrap())
    }

    /// Decisions are independent. The whole batch becomes visible together.
    /// Submit 1..=256 commands. IDs must be 1..=64 bytes. Dropping the
    /// future after admission does not cancel any of the commands.
    pub async fn batch(
        &self,
        commands: Vec<Command<T::Op>>,
    ) -> Result<Vec<Receipt<T::Reply>>, Error> {
        if !(1..=256).contains(&commands.len())
            || commands.iter().any(|c| !(1..=64).contains(&c.id.len()))
        {
            return Err(Error::Invalid);
        }
        self.0
            .request(|respond| Call::Batch { commands, respond })
            .await
    }

    /// Apply all edits in order under one ID. Every edit must return Set.
    /// The first Keep rejects the whole list and saves its zero-based index
    /// and reply. Identical retries replay the decision, including rejection.
    /// The complete input and decision must fit one receipt in the store.
    pub async fn try_all(
        &self,
        id: impl Into<String>,
        edits: Vec<(u32, T::Op)>,
    ) -> Result<Receipt<Decision<T::Reply>>, Error> {
        let id = id.into();
        if !(1..=256).contains(&edits.len()) || !(1..=64).contains(&id.len()) {
            return Err(Error::Invalid);
        }
        self.0
            .request(|respond| Call::All { id, edits, respond })
            .await
    }
}

impl<C: Send + 'static> Owner<C> {
    fn start(mut publish: impl FnMut(Vec<C>) + Send + 'static) -> Arc<Self> {
        let (tx, mut queue) = mpsc::channel(256);
        let writer = std::thread::spawn(move || {
            while let Some(first) = queue.blocking_recv() {
                let mut calls = vec![first];
                while calls.len() < 32 {
                    let Ok(next) = queue.try_recv() else { break };
                    calls.push(next);
                }
                publish(calls);
            }
        });
        Arc::new(Owner {
            tx,
            _writer: JoinOnDrop(Some(writer)),
        })
    }

    async fn request<R>(&self, build: impl FnOnce(oneshot::Sender<R>) -> C) -> Result<R, Error> {
        let (respond, rx) = oneshot::channel();
        self.tx.try_send(build(respond)).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => Error::Busy,
            mpsc::error::TrySendError::Closed(_) => Error::Closed,
        })?;
        match rx.await {
            Ok(replies) => Ok(replies),
            Err(_) => {
                // Unwinding drops the reply sender before the queue. Do not
                // report Closed while another client could still use the view.
                self.tx.closed().await;
                Err(Error::Closed)
            }
        }
    }
}

type Drafts<T> = BTreeMap<u32, (T, bool)>;

fn apply<T: Record>(
    store: &impl Store<T>,
    drafts: &mut Drafts<T>,
    key: u32,
    op: &T::Op,
) -> T::Reply {
    let state = drafts
        .entry(key)
        .or_insert_with(|| (store.load(key), false));
    match state.0.apply(op) {
        Change::Keep(reply) => reply,
        Change::Set(next, reply) => {
            *state = (next, true);
            reply
        }
    }
}

fn commit<T: Record>(store: &mut impl Store<T>, drafts: Drafts<T>, changed: bool) {
    for (key, (value, dirty)) in drafts {
        if dirty {
            store.save(key, &value);
        }
    }
    store.commit(changed);
}

fn decide<T: Record>(
    store: &mut impl Store<T>,
    drafts: &mut Drafts<T>,
    edits: &[(u32, T::Op)],
    merge: bool,
) -> Decision<T::Reply> {
    // Keep tentative changes private even from other calls in this commit.
    let mut pending = BTreeMap::<u32, T>::new();
    let mut replies = Vec::with_capacity(edits.len());
    for (index, (key, op)) in edits.iter().enumerate() {
        let state = pending.get(key).unwrap_or_else(|| {
            &drafts
                .entry(*key)
                .or_insert_with(|| (store.load(*key), false))
                .0
        });
        match state.apply(op) {
            Change::Keep(reason) => return Decision::Rejected { index, reason },
            Change::Set(next, reply) => {
                pending.insert(*key, next);
                replies.push(reply);
            }
        }
    }
    for (key, value) in pending {
        if merge {
            drafts.insert(key, (value, true));
        } else {
            drafts.remove(&key);
            store.save(key, &value);
        }
    }
    Decision::Applied { replies }
}

fn publish<T: Record>(store: &mut impl Store<T>, calls: Vec<Call<T>>, merge: bool) {
    store.begin();
    let mut drafts = BTreeMap::new();
    let mut changed = false;
    let mut responses: Vec<Box<dyn FnOnce()>> = Vec::with_capacity(calls.len());
    for call in calls {
        match call {
            Call::Batch { commands, respond } => {
                let mut replies = Vec::with_capacity(commands.len());
                for cmd in commands {
                    match store.receipt(&cmd.id) {
                        Some(Saved::Single(old, reply))
                            if old.key == cmd.key && old.op == cmd.op =>
                        {
                            replies.push(Receipt::Reply(reply))
                        }
                        Some(_) => replies.push(Receipt::Conflict),
                        None => {
                            let reply = apply(store, &mut drafts, cmd.key, &cmd.op);
                            if !merge {
                                let (value, dirty) = drafts.remove(&cmd.key).unwrap();
                                if dirty {
                                    store.save(cmd.key, &value);
                                }
                            }
                            store.record(&cmd, &reply);
                            changed = true;
                            replies.push(Receipt::Reply(reply));
                        }
                    }
                }
                responses.push(Box::new(move || {
                    let _ = respond.send(replies);
                }));
            }
            Call::All { id, edits, respond } => {
                let result = match store.receipt(&id) {
                    Some(Saved::All(Attempt {
                        edits: original,
                        decision,
                    })) if original == edits => Receipt::Reply(decision),
                    Some(_) => Receipt::Conflict,
                    None => {
                        let decision = decide(store, &mut drafts, &edits, merge);
                        let attempt = Attempt { edits, decision };
                        store.record_all(&id, &attempt);
                        changed = true;
                        Receipt::Reply(attempt.decision)
                    }
                };
                responses.push(Box::new(move || {
                    let _ = respond.send(result);
                }));
            }
        }
    }
    commit(store, drafts, changed);
    for send in responses {
        send();
    }
}

#[cfg(test)]
mod tests;
