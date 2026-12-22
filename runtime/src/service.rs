//! Optional adapter for async HTTP handlers. One synchronous writer owns
//! the pool. Dropping the client does not cancel an admitted update.
pub use super::batch::Batched;
use super::{
    Objects, Record, Value,
    batch::{MAX_GROUP, start_groups},
    io,
};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio::sync::{mpsc, oneshot};

type Job<T> = Box<dyn FnOnce(&mut Objects<T>) + Send>;
pub struct Worker<T>(mpsc::Sender<Job<T>>);

impl<T> Clone for Worker<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Send + 'static> Worker<T> {
    /// Build outside Tokio when using an S3 owner.
    pub fn start(mut pool: Objects<T>) -> io::Result<Self> {
        let (tx, mut rx) = mpsc::channel::<Job<T>>(64);
        std::thread::Builder::new().spawn(move || {
            while let Some(job) = rx.blocking_recv() {
                job(&mut pool);
            }
            if let Err(e) = pool.finish() {
                eprintln!("closing pool failed: {e}");
            }
        })?;
        Ok(Self(tx))
    }

    /// Execute an admitted request. An error, a full queue or a stopped
    /// worker returns unavailable. Callers must reconcile uncertain writes.
    pub async fn respond(
        &self,
        f: impl FnOnce(&mut Objects<T>) -> io::Result<Response> + Send + 'static,
    ) -> Response {
        let (send, recv) = oneshot::channel();
        let job = Box::new(move |store: &mut Objects<T>| {
            let _ = send.send(f(store));
        });
        if self.0.try_send(job).is_ok() {
            match recv.await {
                Ok(Ok(r)) => return r,
                Ok(Err(e)) => eprintln!("object request failed: {e}"),
                Err(_) => {}
            }
        }
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    routing::get,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    version: String,
    data: Value,
}

struct Request {
    key: String,
    edit: Option<Edit>,
    reply: oneshot::Sender<Response>,
}
type Binding = mpsc::Sender<Request>;

async fn read(State(worker): State<Binding>, Path(id): Path<String>) -> Response {
    request(worker, id, None).await
}
async fn replace(
    State(worker): State<Binding>,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Response {
    request(worker, id, Some(edit)).await
}

async fn request(worker: Binding, id: String, edit: Option<Edit>) -> Response {
    let Ok(key) = super::key(&id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (reply, rx) = oneshot::channel();
    if worker.try_send(Request { key, edit, reply }).is_ok()
        && let Ok(response) = rx.await
    {
        return response;
    }
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}

fn run_binding(pool: &mut Objects<Value>, requests: Vec<Request>) -> io::Result<()> {
    let (epoch, base) = pool.group_base()?;
    let mut writes = Vec::new();
    let mut replies = Vec::with_capacity(requests.len());
    for Request { key, edit, reply } in requests {
        let record: Option<Record> = base
            .view
            .get(key.as_bytes())
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()?;
        let rev = record.as_ref().map_or(0, |r| r.rev);
        let version = format!("{epoch}:{rev}");
        let result = match edit {
            None => Json(Edit {
                version,
                data: record.map_or(Value::Null, |r| r.data),
            })
            .into_response(),
            // All callers compare against the published base. A second replacement
            // cannot observe or overwrite the first one's tentative value.
            Some(edit) if edit.version != version || writes.iter().any(|(id, _)| id == &key) => {
                StatusCode::CONFLICT.into_response()
            }
            Some(edit) if !edit.data.is_object() => StatusCode::BAD_REQUEST.into_response(),
            Some(edit) => match Objects::<Value>::encode(&key, rev, edit.data) {
                Ok(bytes) => {
                    // Equal-data replacements still consume the expected version.
                    writes.push((key, bytes));
                    StatusCode::NO_CONTENT.into_response()
                }
                Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            },
        };
        replies.push((reply, result));
    }
    drop(base);
    pool.commit_group(&writes)?;
    for (tx, result) in replies {
        let _ = tx.send(result);
    }
    Ok(())
}

/// Bind only on a private Unix socket. The binding has full access to all objects.
pub fn binding(pool: Objects<Value>) -> io::Result<Router> {
    Ok(Router::new()
        .route("/{id}", get(read).put(replace))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(start_groups(pool, MAX_GROUP, run_binding)?))
}

#[cfg(test)]
mod tests;
