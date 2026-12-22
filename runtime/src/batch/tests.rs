use super::*;
use ramdb_archive::published_lsn;

fn change(id: &str, suffix: &str) -> (Job<String>, oneshot::Receiver<String>) {
    let (tx, rx) = oneshot::channel();
    let suffix = suffix.to_owned();
    let action = Action::Update(Box::new(move |value: &mut String| {
        value.push_str(&suffix);
        let reply = value.clone();
        (
            true,
            Box::new(move || {
                let _ = tx.send(reply);
            }),
        )
    }));
    (
        Job {
            key: key(id).unwrap(),
            action,
        },
        rx,
    )
}

fn read(id: &str) -> (Job<String>, oneshot::Receiver<String>) {
    let (tx, rx) = oneshot::channel();
    (
        Job {
            key: key(id).unwrap(),
            action: Action::Read(tx),
        },
        rx,
    )
}

#[test]
fn independent_keys_one_epoch_private_prefixes_and_recovery() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = |s: &str| dir.path().join(s);
    let mut pool = Objects::open(path("db"), path("bucket"))?;
    let (a, first) = change("a", "1");
    let (b, other) = change("b", "2");
    drop(other); // An admitted edit survives the client going away.
    let (peek, prior) = read("a");
    let (again, last) = change("a", "3");
    let (tx, rx) = oneshot::channel();
    let abort = Job {
        key: key("a")?,
        action: Action::update(tx, |s: &mut String| {
            s.push_str("discard");
            Err::<(), _>(io::Error::other("abort"))
        }),
    };
    pool.run_group(vec![a, b, peek, abort, again])?;
    assert_eq!(
        rx.blocking_recv().unwrap().unwrap_err().to_string(),
        "abort"
    );
    assert_eq!(first.blocking_recv().unwrap(), "1");
    assert_eq!(prior.blocking_recv().unwrap(), "");
    assert_eq!(last.blocking_recv().unwrap(), "13");
    assert_eq!(published_lsn(path("bucket"))?, 1);
    let (noop, seen) = change("a", "");
    pool.run_group(vec![noop])?;
    assert_eq!(seen.blocking_recv().unwrap(), "13");
    assert_eq!(published_lsn(path("bucket"))?, 1);
    pool.finish()?;
    ramdb_archive::restore(
        path("bucket"),
        path("fresh"),
        None,
        &ramdb::Config::default(),
    )?;
    let mut recovered = Objects::<String>::open(path("fresh"), path("new"))?;
    assert_eq!(recovered.read("a")?, "13");
    assert_eq!(recovered.read("b")?, "2");
    assert_eq!(recovered.load(&key("a")?)?.unwrap().rev, 1);
    recovered.finish()
}

#[test]
fn validation_aborts_before_writing_and_uncertain_commit_stops_pool() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = |s: &str| dir.path().join(s);
    let mut pool = Objects::open(path("db"), path("bucket"))?;
    let (a, rx) = change("a", "1");
    let (bad, _) = change("b", &"x".repeat(65536));
    assert!(pool.run_group(vec![a, bad]).is_err());
    assert!(rx.blocking_recv().is_err());
    assert_eq!(pool.read("a")?, "");
    let (a, x) = change("a", "1");
    let (b, y) = change("b", "2");
    let (peek, z) = read("a");
    std::fs::rename(path("bucket"), path("offline"))?;
    assert!(pool.run_group(vec![a, b, peek]).is_err());
    for reply in [x, y, z] {
        assert!(reply.blocking_recv().is_err());
    }
    assert!(pool.read("a").is_err());
    Ok(())
}
