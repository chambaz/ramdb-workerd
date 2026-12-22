use super::*;
use ramdb_archive::published_lsn;
use serde_json::json;

fn job(id: &str, edit: Option<Edit>) -> (Request, oneshot::Receiver<Response>) {
    let (reply, rx) = oneshot::channel();
    (
        Request {
            key: crate::key(id).unwrap(),
            edit,
            reply,
        },
        rx,
    )
}

fn put(id: &str, version: &str, data: Value) -> (Request, oneshot::Receiver<Response>) {
    job(
        id,
        Some(Edit {
            version: version.into(),
            data,
        }),
    )
}

#[test]
fn one_winner_per_published_version_and_one_epoch_for_both_ids() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = |s: &str| dir.path().join(s);
    let mut pool = Objects::open(path("db"), path("bucket"))?;
    let (bad, invalid) = put("a", "0:0", Value::Null);
    let (large, rejected) = put("a", "0:0", json!({"big":"x".repeat(65536)}));
    let (a, first) = put("a", "0:0", json!({"n":1}));
    let (get, prior) = job("a", None);
    let (b, other) = put("b", "0:0", json!({"n":2}));
    drop(other);
    let (loser, conflict) = put("a", "0:0", json!({"n":3}));
    let (future, guessed) = put("a", "0:1", json!({"n":4}));
    run_binding(&mut pool, vec![bad, large, a, get, b, loser, future])?;
    assert_eq!(invalid.blocking_recv().unwrap().status(), 400);
    assert_eq!(rejected.blocking_recv().unwrap().status(), 503);
    assert_eq!(first.blocking_recv().unwrap().status(), 204);
    let prior = prior.blocking_recv().unwrap();
    let bytes = tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(axum::body::to_bytes(prior.into_body(), 1024))
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"version":"0:0","data":null})
    );
    for reply in [conflict, guessed] {
        assert_eq!(reply.blocking_recv().unwrap().status(), 409);
    }
    assert_eq!(published_lsn(path("bucket"))?, 1);
    let (same, ack) = put("a", "0:1", json!({"n":1}));
    run_binding(&mut pool, vec![same])?;
    assert_eq!(ack.blocking_recv().unwrap().status(), 204);
    let (stale, conflict) = put("a", "0:1", json!({"n":9}));
    run_binding(&mut pool, vec![stale])?;
    assert_eq!(conflict.blocking_recv().unwrap().status(), 409);
    assert_eq!(published_lsn(path("bucket"))?, 2);
    pool.finish()?;
    ramdb_archive::restore(
        path("bucket"),
        path("fresh"),
        None,
        &ramdb::Config::default(),
    )?;
    let mut fresh = Objects::<Value>::open(path("fresh"), path("next"))?;
    assert_eq!(fresh.read("a")?, json!({"n":1}));
    assert_eq!(fresh.read("b")?, json!({"n":2}));
    fresh.finish()
}

#[test]
fn failed_publication_withholds_reads_conflicts_and_writes() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = |s: &str| dir.path().join(s);
    let mut pool = Objects::open(path("db"), path("bucket"))?;
    let (a, x) = put("a", "0:0", json!({}));
    let (b, y) = put("b", "0:0", json!({}));
    let (lost, z) = put("a", "0:0", json!({}));
    let (get, r) = job("b", None);
    std::fs::rename(path("bucket"), path("offline"))?;
    assert!(run_binding(&mut pool, vec![a, b, lost, get]).is_err());
    for reply in [x, y, z, r] {
        assert!(reply.blocking_recv().is_err());
    }
    assert!(pool.read("a").is_err());
    Ok(())
}
