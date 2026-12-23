mod model;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use model::{Match, PITCHES, TEAMS, Team};
use ramdb_ops::{Error, Feed, Report};
use serde::Serialize;
use serde_json::json;

#[derive(Clone)]
struct League {
    scores: Feed<Team>,
    keep: u32,
}

#[derive(Serialize)]
struct Board {
    teams: Vec<Team>,
    latest: Vec<u64>,
    keep: u32,
    lsn: u64,
}

async fn board(State(league): State<League>) -> Result<Json<Board>, StatusCode> {
    let snapshot = league.scores.snapshot().map_err(status)?;
    Ok(Json(Board {
        teams: (0..TEAMS).map(|id| snapshot.get(id)).collect(),
        latest: (0..PITCHES).map(|p| snapshot.latest(p).unwrap()).collect(),
        keep: league.keep,
        lsn: snapshot.lsn(),
    }))
}

fn status(e: Error) -> StatusCode {
    match e {
        Error::Invalid => StatusCode::BAD_REQUEST,
        Error::Closed | Error::Busy => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn result(
    State(league): State<League>,
    Json(game): Json<Match>,
) -> Result<Response, StatusCode> {
    let edits = game.edits().ok_or(StatusCode::BAD_REQUEST)?;
    let report = league
        .scores
        .append(game.pitch, game.number.into(), edits)
        .await
        .map_err(status)?;
    Ok(match report {
        Report::Reply(teams) => Json(teams).into_response(),
        Report::Conflict => (
            StatusCode::CONFLICT,
            Json(json!({"error":"different score or teams"})),
        )
            .into_response(),
        Report::Gap { next } => (
            StatusCode::CONFLICT,
            Json(json!({"error":"out of order","next":next})),
        )
            .into_response(),
        Report::Expired => {
            (StatusCode::GONE, Json(json!({"error":"receipt expired"}))).into_response()
        }
    })
}

#[tokio::main(worker_threads = 8)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A failed writer ends this local server. Restart from the same directory.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::exit(1);
    }));
    let mut args = std::env::args().skip(1);
    let dir = args.next().unwrap_or_else(|| ".season".into());
    let port = args
        .next()
        .unwrap_or_else(|| "8787".into())
        .parse::<u16>()?;
    let keep = args.next().unwrap_or_else(|| "32".into()).parse::<u32>()?;
    if args.next().is_some() {
        return Err("usage: live-league [directory [port [keep]]]".into());
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let scores = Feed::open(dir, PITCHES, keep)?;
    // An open scorekeeper tab must not replay a prior season's results
    // into a new database served at the same address. This is not auth.
    let boot = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let prefix = format!("/run-{}-{boot}", std::process::id());
    let page = include_str!("../index.html").replace("__RUN__", &prefix);
    let routes = Router::new()
        .route("/api/table", get(board))
        .route("/api/result", post(result));
    let app = Router::new()
        .route("/", get(move || async move { Html(page) }))
        .nest(&prefix, routes.clone())
        .merge(routes)
        .layer(DefaultBodyLimit::max(1024))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response
                    .headers_mut()
                    .insert("cache-control", "no-store".parse().unwrap());
                response
            },
        ))
        .with_state(League { scores, keep });
    println!("http://{}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}
