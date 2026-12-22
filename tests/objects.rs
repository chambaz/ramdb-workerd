use ramdb_objects::Objects;
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Default, Serialize, Deserialize)]
struct Room {
    score: u32,
    name: String,
}

#[test]
fn restore_and_isolation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = |leaf: &str| root.path().join(leaf);
    let mut rooms = Objects::<Room>::open(path("source"), path("bucket"))?;
    assert!(Objects::<Room>::open(path("source"), path("bucket")).is_err());
    assert_eq!(
        rooms.update("a", |r| {
            r.score += 1;
            Ok(r.score)
        })?,
        1
    );
    rooms.update("b", |r| {
        r.score = 99;
        Ok(())
    })?;
    let a = rooms.read("a")?;
    rooms.update("a", |r| {
        r.score += 1;
        Ok(())
    })?;
    assert_eq!(a.score, 1);
    assert_eq!(rooms.read("b")?.score, 99);
    assert_eq!(rooms.read("c")?.score, 0);
    assert!(rooms.read("../a").is_err());
    assert!(
        rooms
            .update("a", |r| {
                r.name = "!".repeat(65536);
                Ok(())
            })
            .is_err()
    );
    assert_eq!(rooms.read("a")?.name, "");
    let aborted = rooms.update("a", |r| {
        r.score = 80;
        Err::<(), _>(io::Error::other("cancel"))
    });
    assert!(aborted.is_err());
    assert_eq!(rooms.read("a")?.score, 2);
    rooms.finish()?;
    let cfg = ramdb::Config::default();
    ramdb_archive::restore(path("bucket"), path("fresh"), None, &cfg)?;
    let mut restored = Objects::<Room>::open(path("fresh"), path("next"))?;
    assert_eq!(restored.read("a")?.score, 2);
    assert_eq!(restored.read("b")?.score, 99);
    restored.finish()
}

#[test]
fn no_publication_no_reply_or_subsequent_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = |leaf: &str| root.path().join(leaf);
    let mut rooms = Objects::<Room>::open(path("source"), path("bucket"))?;
    rooms.update("test", |r| {
        r.score = 7;
        Ok(())
    })?;
    std::fs::rename(path("bucket"), path("offline"))?;
    assert!(
        rooms
            .update("test", |r| {
                r.score += 1;
                Ok(r.score)
            })
            .is_err()
    );
    assert!(rooms.read("test").is_err());
    assert!(rooms.update("test", |_| Ok("rejection")).is_err());
    Ok(())
}

#[test]
fn an_unreadable_draft_cannot_replace_valid_state() -> io::Result<()> {
    #[derive(Default, Serialize, Deserialize)]
    struct Metric {
        value: f64,
    }
    let d = tempfile::tempdir()?;
    let mut store = Objects::<Metric>::open(d.path().join("db"), d.path().join("bucket"))?;
    let value = store.update("reading", |r| {
        r.value = 0.10008999100089991;
        Ok(r.value)
    })?;
    assert_eq!(store.read("reading")?.value, value);
    assert!(
        store
            .update("reading", |r| {
                r.value = f64::NAN;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(store.read("reading")?.value, value);
    store.finish()
}
