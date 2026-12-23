mod checkout;
mod model;
#[cfg(feature = "controls")]
mod store;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
};
use model::{Basket, OFFERS, Offer, Outcome, Request, Search};
use ramdb_ops::{Decision, Error, Receipt, Table, View};
use serde_json::{Value, json};

#[derive(Clone)]
enum Catalog {
    Typed(View<Offer>),
    #[cfg(feature = "controls")]
    Control(store::Catalog),
}

#[derive(Clone)]
struct App {
    catalog: Catalog,
    table: Table<Offer>,
}

fn inventory(root: &std::path::Path) -> App {
    let offers = (0..OFFERS).map(|sku| (sku, Offer::initial(sku)));
    let (table, view) = Table::open_seeded(root.join("offers"), offers).unwrap();
    App {
        catalog: Catalog::Typed(view),
        table,
    }
}

async fn quote(
    State(app): State<App>,
    Json(body): Json<serde_json::Map<String, serde_json::Value>>,
) -> Result<Json<Option<Offer>>, StatusCode> {
    let q: Search = serde_json::from_value(body.into()).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !q.valid() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let winner = match app.catalog {
        Catalog::Typed(view) => {
            let snapshot = view
                .snapshot()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            q.ids
                .into_iter()
                .map(|sku| snapshot.get(sku))
                .filter(|offer| offer.stock >= q.units)
                .min_by_key(|offer| (offer.cents, offer.sku))
        }
        #[cfg(feature = "controls")]
        Catalog::Control(catalog) => catalog.quote(q),
    };
    Ok(Json(winner))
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
    let replies = app.table.batch(changes).await.map_err(status)?;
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
fn status(e: Error) -> StatusCode {
    match e {
        Error::Invalid => StatusCode::BAD_REQUEST,
        Error::Busy | Error::Closed => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn basket(
    State(app): State<App>,
    Json(body): Json<serde_json::Map<String, Value>>,
) -> Result<Json<Value>, StatusCode> {
    let (id, edits) = serde_json::from_value::<Basket>(body.into())
        .ok()
        .and_then(Basket::edits)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let result = app.table.try_all(id, edits).await.map_err(status)?;
    Ok(Json(match result {
        Receipt::Reply(Decision::Applied { replies }) => {
            let remaining: Vec<_> = replies
                .into_iter()
                .map(|reply| {
                    let Outcome::Applied(left) = reply else {
                        unreachable!()
                    };
                    left
                })
                .collect();
            json!({"status":"reserved", "remaining":remaining})
        }
        Receipt::Reply(Decision::Rejected { index, reason }) => {
            json!({"status":"rejected", "index":index, "reason":reason})
        }
        Receipt::Conflict => json!({"status":"conflict"}),
    }))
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
        "inventory default|ramdb|sqlite|checkout|checkout-sqlite DIRECTORY PORT [direct]"
    );
    let fold = match args.get(4).map(String::as_str) {
        None => true,
        Some("direct") => false,
        _ => panic!("expected direct"),
    };
    let app = match args[1].as_str() {
        mode @ ("checkout" | "checkout-sqlite") if fold => checkout::router(mode, args[2].as_ref()),
        engine => inventory_router(engine, args[2].as_ref(), fold),
    }
    .layer(DefaultBodyLimit::max(65536));
    serve(app, args[3].parse().unwrap());
}

fn inventory_router(engine: &str, root: &std::path::Path, fold: bool) -> Router {
    let state = match engine {
        "default" if fold => inventory(root),
        #[cfg(feature = "controls")]
        engine @ ("ramdb" | "sqlite") => {
            let (owner, catalog) = store::open(engine, root);
            let table = if fold {
                Table::start(owner)
            } else {
                Table::unmerged(owner)
            };
            App {
                catalog: Catalog::Control(catalog),
                table,
            }
        }
        _ => panic!("use default, or enable controls for ramdb, sqlite and direct"),
    };
    Router::new()
        .route("/", get(|| async { Html(include_str!("../index.html")) }))
        .route("/api/quote", post(quote))
        .route("/api/changes", post(changes))
        .route("/api/basket", post(basket))
        .with_state(state)
}

fn serve(app: Router, port: u16) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .unwrap();
            println!("http://{}", listener.local_addr().unwrap());
            axum::serve(listener, app).await.unwrap()
        });
}
