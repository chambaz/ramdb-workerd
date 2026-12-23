mod model;
mod store;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
};
use model::{Offer, Outcome, Request, Search};
use ramdb_ops::{Error, Receipt, Table};
#[derive(Clone)]
struct App {
    catalog: store::Catalog,
    table: Table<Offer>,
}

async fn quote(
    State(app): State<App>,
    Json(body): Json<serde_json::Map<String, serde_json::Value>>,
) -> Result<Json<Option<Offer>>, StatusCode> {
    let q: Search = serde_json::from_value(body.into()).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !q.valid() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(app.catalog.quote(q)))
}
async fn changes(
    State(app): State<App>,
    Json(body): Json<Vec<serde_json::Map<String, serde_json::Value>>>,
) -> Result<Json<Vec<Outcome>>, StatusCode> {
    let changes = body
        .into_iter()
        .map(|o| {
            if !o.get("op").is_some_and(|op| op.is_string()) {
                return Err(StatusCode::BAD_REQUEST);
            }
            serde_json::from_value::<Request>(o.into())
                .ok()
                .and_then(Request::command)
                .ok_or(StatusCode::BAD_REQUEST)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let replies = app.table.batch(changes).await.map_err(|e| match e {
        Error::Invalid => StatusCode::BAD_REQUEST,
        Error::Busy | Error::Closed => StatusCode::SERVICE_UNAVAILABLE,
    })?;
    Ok(Json(
        replies
            .into_iter()
            .map(|reply| match reply {
                Receipt::Reply(r) => r,
                Receipt::Conflict => Outcome::Conflict,
            })
            .collect(),
    ))
}
fn main() {
    // A failed writer must never leave the HTTP server answering from an old Reader.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::exit(1)
    }));
    let args: Vec<_> = std::env::args().collect();
    assert!(
        (4..=5).contains(&args.len()),
        "inventory ramdb|sqlite DIRECTORY PORT [direct]"
    );
    let fold = match args.get(4).map(String::as_str) {
        None => true,
        Some("direct") => false,
        _ => panic!("expected direct"),
    };
    let (owner, catalog) = store::open(&args[1], args[2].as_ref());
    let table = if fold {
        Table::start(owner)
    } else {
        Table::unmerged(owner)
    };
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("../index.html")) }))
        .route("/api/quote", post(quote))
        .route("/api/changes", post(changes))
        .layer(DefaultBodyLimit::max(65536))
        .with_state(App { catalog, table });
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let listener =
                tokio::net::TcpListener::bind(("127.0.0.1", args[3].parse::<u16>().unwrap()))
                    .await
                    .unwrap();
            println!("http://{}", listener.local_addr().unwrap());
            axum::serve(listener, app).await.unwrap()
        });
}
