mod model;
mod store;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
};
use model::{Change, Offer, Outcome, Search};
use tokio::sync::{mpsc, oneshot};

type Call = (Vec<Change>, oneshot::Sender<Vec<Outcome>>);
#[derive(Clone)]
struct App {
    catalog: store::Catalog,
    tx: mpsc::Sender<Call>,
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
    if !(1..=256).contains(&body.len()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let changes = body
        .into_iter()
        .map(|o| {
            if !o.get("op").is_some_and(|op| op.is_string()) {
                return Err(StatusCode::BAD_REQUEST);
            }
            serde_json::from_value(o.into()).map_err(|_| StatusCode::BAD_REQUEST)
        })
        .collect::<Result<Vec<Change>, _>>()?;
    if !changes.iter().all(Change::valid) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (tx, rx) = oneshot::channel();
    app.tx
        .try_send((changes, tx))
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    rx.await
        .map(Json)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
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
    let (mut owner, catalog) = store::open(&args[1], args[2].as_ref());
    let (tx, mut queue) = mpsc::channel::<Call>(256);
    std::thread::spawn(move || {
        while let Some(first) = queue.blocking_recv() {
            let mut calls = vec![first];
            while calls.len() < 32 {
                let Ok(call) = queue.try_recv() else { break };
                calls.push(call);
            }
            let results = owner.commit(&calls, fold);
            for ((_, tx), result) in calls.into_iter().zip(results) {
                let _ = tx.send(result);
            }
        }
    });
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("../index.html")) }))
        .route("/api/quote", post(quote))
        .route("/api/changes", post(changes))
        .layer(DefaultBodyLimit::max(65536))
        .with_state(App { catalog, tx });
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
