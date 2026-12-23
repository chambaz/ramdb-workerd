//! Local-only typed STORE. The Worker declares the schema, never the public client.
mod model;
#[cfg(test)]
mod tests;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use model::{Edit, Reply, Row, Schema};
use ramdb_ops::{Receipt, Table, View};
use serde::Deserialize;
use serde_json::json;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::OnceCell;

const METADATA: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
enum Error {
    Invalid,
    Mismatch,
    Conflict,
    Busy,
    Stopped,
}

impl From<ramdb_ops::Error> for Error {
    fn from(error: ramdb_ops::Error) -> Self {
        match error {
            ramdb_ops::Error::Invalid => Self::Invalid,
            ramdb_ops::Error::Busy => Self::Busy,
            ramdb_ops::Error::Closed => Self::Stopped,
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::Invalid => (StatusCode::BAD_REQUEST, "invalid"),
            Self::Mismatch => (StatusCode::CONFLICT, "schema_mismatch"),
            Self::Conflict => (StatusCode::CONFLICT, "conflict"),
            Self::Busy => (StatusCode::SERVICE_UNAVAILABLE, "busy"),
            Self::Stopped => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        };
        (status, Json(json!({"code": code}))).into_response()
    }
}

struct Store {
    schema: Schema,
    table: Table<Row>,
    view: View<Row>,
}

struct Owner {
    path: PathBuf,
    store: OnceCell<Result<Store, Error>>,
}

impl Owner {
    fn open(&self, schema: Schema) -> Result<Store, Error> {
        let (table, view) = Table::open_seeded(&self.path, [(METADATA, Row::SchemaV1(schema))])
            .map_err(|err| {
                eprintln!("Could not open typed store {}: {err}", self.path.display());
                Error::Stopped
            })?;
        let Row::SchemaV1(schema) = view.get(METADATA)? else {
            return Err(Error::Mismatch);
        };
        Ok(Store {
            schema,
            table,
            view,
        })
    }

    async fn get(self: &Arc<Self>, schema: Schema) -> Result<&Store, Error> {
        if !model::valid(&schema) {
            return Err(Error::Invalid);
        }
        if self.store.get().is_none() {
            // Only one blocking open. The task outlives a disconnected first client.
            let owner = self.clone();
            let seed = schema.clone();
            tokio::spawn(async move {
                owner
                    .store
                    .get_or_init(|| async {
                        let db = owner.clone();
                        tokio::task::spawn_blocking(move || db.open(seed))
                            .await
                            .unwrap_or(Err(Error::Stopped))
                    })
                    .await;
            })
            .await
            .map_err(|_| Error::Stopped)?;
        }
        let store = self.store.get().unwrap().as_ref().map_err(|e| *e)?;
        if store.schema != schema {
            return Err(Error::Mismatch);
        }
        Ok(store)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    schema: Schema,
    key: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    schema: Schema,
    id: String,
    key: u32,
    op: Edit,
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

async fn read(
    State(owner): State<Arc<Owner>>,
    body: Result<Json<Read>, JsonRejection>,
) -> Result<Response, Error> {
    let Json(Read { schema, key }) = body.map_err(|_| Error::Invalid)?;
    if key == METADATA {
        return Err(Error::Invalid);
    }
    let store = owner.get(schema).await?;
    Ok(Json(store.view.get(key)?.read(&store.schema)).into_response())
}

async fn submit(
    State(owner): State<Arc<Owner>>,
    body: Result<Json<Submit>, JsonRejection>,
) -> Result<Response, Error> {
    let Json(Submit {
        schema,
        id,
        key,
        op,
    }) = body.map_err(|_| Error::Invalid)?;
    if key == METADATA || !valid_id(&id) {
        return Err(Error::Invalid);
    }
    let op = op.resolve(&schema).ok_or(Error::Invalid)?;
    let store = owner.get(schema).await?;
    let Receipt::Reply(reply) = store.table.submit(id, key, op).await? else {
        return Err(Error::Conflict);
    };
    Ok(Json(match reply {
        Reply::Value(value) => json!({"status":"applied","value":value}),
        Reply::Changed(changed) => json!({"status":"applied","changed":changed}),
        Reply::Rejected(reason) => json!({"status":"rejected","reason":reason}),
    })
    .into_response())
}

pub(super) fn binding(path: PathBuf) -> Router {
    Router::new()
        .route("/typed/v1/read", post(read))
        .route("/typed/v1/submit", post(submit))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(Arc::new(Owner {
            path,
            store: OnceCell::new(),
        }))
}
