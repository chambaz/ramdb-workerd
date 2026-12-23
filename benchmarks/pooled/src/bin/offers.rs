// A local HTTP query. One coherent view per answer, no concurrent mutations.
use axum::{Router, extract::Path, routing::get};
use ramdb::{Config, Database};
use rusqlite::{Connection, params_from_iter};
use std::{cell::OnceCell, io::Write};

const N: u32 = 1 << 21;
fn price(k: u32) -> i64 {
    if k.is_multiple_of(7) {
        0
    } else {
        (k.wrapping_mul(0x9e3779b1) >> 8) as i64 + 1
    }
}
fn key(x: u32) -> u32 {
    let v = x.wrapping_mul(0x9e3779b1) & (N - 1);
    (v ^ (v >> 11)).wrapping_mul(0x85ebca6b) & (N - 1)
}
fn sql() -> Connection {
    let c = Connection::open("offers.sqlite").unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
        PRAGMA mmap_size=1073741824;",
    )
    .unwrap();
    c
}
thread_local! {static DB:OnceCell<Connection>=const {OnceCell::new()};}

fn main() {
    let engine = std::env::args().nth(1).unwrap();
    let mut db = None;
    if engine == "ramdb" {
        let mut d = Database::open("offers", Config::default()).unwrap();
        for i in 0..N {
            d.put(&i.to_le_bytes(), &price(i).to_le_bytes()).unwrap();
        }
        d.sync().unwrap();
        db = Some(d);
    } else {
        assert_eq!(engine, "sqlite");
        let mut c = sql();
        c.execute_batch("CREATE TABLE offers(id INTEGER PRIMARY KEY, price INTEGER NOT NULL)")
            .unwrap();
        let tx = c.transaction().unwrap();
        {
            let mut put = tx.prepare("INSERT INTO offers VALUES (?,?)").unwrap();
            for i in 0..N {
                put.execute((i, price(i))).unwrap();
            }
        }
        tx.commit().unwrap();
    }
    let reader = db.as_ref().map(Database::reader);
    let mut app = Router::new();
    for width in [1u32, 128, 1024] {
        let marks = vec!["?"; width as usize].join(",");
        let query = format!("SELECT min(price) FROM offers WHERE price>0 AND id IN ({marks})");
        let query = std::sync::Arc::new(query);
        let reader = reader.clone();
        app = app.route(
            &format!("/{width}/{{start}}"),
            get(move |Path(start): Path<u32>| {
                let reader = reader.clone();
                let query = query.clone();
                async move {
                    let keys = (0..width).map(|i| key(start.wrapping_add(i)));
                    let best = if let Some(r) = reader {
                        let decode = |v: &[u8]| i64::from_le_bytes(v.try_into().unwrap());
                        if width == 1 {
                            r.get_with(&key(start).to_le_bytes(), decode).unwrap()
                        } else {
                            let view = r.snapshot();
                            keys.map(|i| view.get_with(&i.to_le_bytes(), decode).unwrap())
                                .filter(|&p| p > 0)
                                .min()
                                .unwrap_or(0)
                        }
                    } else {
                        DB.with(|cell| {
                            let db = cell.get_or_init(sql);
                            let mut stmt = db.prepare_cached(&query).unwrap();
                            stmt.query_row(params_from_iter(keys), |row| {
                                row.get::<_, Option<i64>>(0)
                            })
                            .unwrap()
                            .unwrap_or(0)
                        })
                    };
                    best.to_string()
                }
            }),
        );
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            println!("{}", socket.local_addr().unwrap());
            std::io::stdout().flush().unwrap();
            axum::serve(socket, app).await.unwrap();
        });
}
