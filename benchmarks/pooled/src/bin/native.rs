// Timed locally durable path. The HTTP and bucket trials run in trial.py.
use ramdb::{Config, Database, Reader};
use rusqlite::{Connection, params};
use std::{path::Path, thread, time::Instant};

fn open(dir: &Path) -> Connection {
    let c = Connection::open(dir.join("local.sqlite")).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
        PRAGMA mmap_size=8589934592; PRAGMA cache_size=-65536;",
    )
    .unwrap();
    c
}

fn permute(x: usize, n: usize) -> usize {
    let v = x.wrapping_mul(0x9e3779b1) & (n - 1);
    (v ^ (v >> 11)).wrapping_mul(0x85ebca6b) & (n - 1)
}

fn report(
    engine: &str,
    name: &str,
    threads: usize,
    width: usize,
    ops: usize,
    dt: std::time::Duration,
) {
    let dt = dt.as_secs_f64();
    println!(
        "{engine},{name},{threads},{width},{ops},{dt:.6},{:.0}",
        ops as f64 / dt
    );
}

fn count(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().unwrap())
}

fn read_test(dir: &Path, r: Option<&Reader>, n: usize, width: usize, threads: usize, warm: bool) {
    let barrier = std::sync::Barrier::new(threads + 1);
    let (dt, sum) = thread::scope(|scope| {
        let mut jobs = vec![];
        for t in 0..threads {
            let ready = &barrier;
            jobs.push(scope.spawn(move || {
                let mut sum = 0;
                let bases = (t * width..n).step_by(width * threads);
                if let Some(reader) = r {
                    for _ in 0..if warm { 2 } else { 1 } {
                        ready.wait();
                        ready.wait();
                        sum = 0;
                        for base in bases.clone() {
                            if width == 1 {
                                let k = permute(base, n);
                                sum += reader.get_with(&k.to_le_bytes(), count).unwrap();
                                continue;
                            }
                            let view = reader.snapshot();
                            for i in base..base + width {
                                let k = permute(i, n);
                                sum += view.get_with(&k.to_le_bytes(), count).unwrap();
                            }
                        }
                        ready.wait();
                    }
                } else {
                    let db = open(dir);
                    if warm {
                        db.execute_batch("PRAGMA cache_size=-1048576").unwrap();
                    }
                    let mut get = db.prepare("SELECT value FROM records WHERE id=?").unwrap();
                    let mut begin = db.prepare("BEGIN").unwrap();
                    let mut commit = db.prepare("COMMIT").unwrap();
                    for _ in 0..if warm { 2 } else { 1 } {
                        ready.wait();
                        ready.wait();
                        sum = 0;
                        for base in bases.clone() {
                            if width > 1 {
                                begin.execute([]).unwrap();
                            }
                            for i in base..base + width {
                                let k = permute(i, n);
                                sum += get
                                    .query_row([k as i64], |row| {
                                        Ok(count(row.get_ref(0)?.as_blob().unwrap()))
                                    })
                                    .unwrap();
                            }
                            if width > 1 {
                                commit.execute([]).unwrap();
                            }
                        }
                        ready.wait();
                    }
                }
                sum
            }));
        }
        if warm {
            barrier.wait();
            barrier.wait();
            barrier.wait();
        }
        barrier.wait();
        let start = Instant::now();
        barrier.wait();
        barrier.wait();
        let dt = start.elapsed();
        (dt, jobs.into_iter().map(|j| j.join().unwrap()).sum::<u64>())
    });
    assert_eq!(sum, (n * (n - 1) / 2) as u64);
    report(
        if r.is_some() { "ramdb" } else { "sqlite" },
        "read",
        threads,
        width,
        n,
        dt,
    );
}

// Every batch has one local commit. Return the entire ordered result vector
// only after commit. Repeated keys carry their new value to the next command.
enum Store {
    Ram(Database),
    Sql(Connection),
}
impl Store {
    fn run(&mut self, keys: &[usize], write: impl Fn(usize) -> bool, merged: bool) -> Vec<u64> {
        let mut results = Vec::with_capacity(keys.len());
        let mut pending = std::collections::BTreeMap::new();
        let mut ram = None;
        let mut sql = None;
        match self {
            Store::Ram(d) => ram = Some(d),
            Store::Sql(c) => sql = Some(c.transaction().unwrap()),
        }
        let mut get = sql.as_ref().map(|s| {
            s.prepare_cached("SELECT value FROM records WHERE id=?")
                .unwrap()
        });
        let mut put = sql.as_ref().map(|s| {
            s.prepare_cached("UPDATE records SET value=? WHERE id=?")
                .unwrap()
        });
        let mut save = |db: &mut Option<&mut Database>, key: usize, bytes: &[u8]| {
            if let Some(d) = db {
                d.put(&key.to_le_bytes(), bytes).unwrap();
            } else {
                assert_eq!(
                    put.as_mut()
                        .unwrap()
                        .execute(params![bytes, key as i64])
                        .unwrap(),
                    1
                );
            }
        };
        for (i, &key) in keys.iter().enumerate() {
            let update = write(i);
            assert!(!merged || update);
            let mut data = if let Some(v) = pending.remove(&key) {
                v
            } else if let Some(d) = ram.as_ref() {
                d.get(&key.to_le_bytes()).unwrap()
            } else {
                get.as_mut()
                    .unwrap()
                    .query_row([key as i64], |r| r.get(0))
                    .unwrap()
            };
            let next = count(&data) + u64::from(update);
            results.push(next);
            if update {
                data[..8].copy_from_slice(&next.to_le_bytes());
                if merged {
                    pending.insert(key, data);
                } else {
                    save(&mut ram, key, &data);
                }
            }
        }
        for (k, v) in pending {
            save(&mut ram, k, &v);
        }
        drop(get);
        drop(put);
        if let Some(d) = ram {
            d.sync().unwrap();
        } else {
            sql.unwrap().commit().unwrap();
        }
        results
    }
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let dir = Path::new(&args[1]);
    let n = args[2].parse::<usize>().unwrap();
    let size = args[3].parse::<usize>().unwrap();
    assert!(n.is_power_of_two() && n >= 4096 && size >= 16);
    let engine = args[4].as_str();
    let width = args[5].parse::<usize>().unwrap();
    assert!([256, 4096].contains(&width));
    let mut bytes = vec![0; size];
    let mut store = if engine == "ramdb" {
        let mut db = Database::open(dir.join("db"), Config::default()).unwrap();
        for i in 0..n {
            bytes[..8].copy_from_slice(&i.to_le_bytes());
            db.put(&i.to_le_bytes(), &bytes).unwrap();
        }
        db.sync_and_snapshot().unwrap().1.wait().unwrap();
        Store::Ram(db)
    } else {
        assert!(matches!(engine, "sqlite" | "deferred"));
        let mut c = open(dir);
        if engine == "deferred" {
            c.execute_batch("PRAGMA wal_autocheckpoint=0").unwrap();
        }
        for name in [
            "journal_mode",
            "synchronous",
            "mmap_size",
            "page_size",
            "wal_autocheckpoint",
        ] {
            let value: String = c
                .query_row(&format!("PRAGMA {name}"), [], |r| {
                    Ok(format!("{:?}", r.get_ref(0)?))
                })
                .unwrap();
            eprintln!("{} {name} {value}", rusqlite::version());
        }
        c.execute_batch("CREATE TABLE records(id INTEGER PRIMARY KEY,value BLOB NOT NULL)")
            .unwrap();
        let tx = c.transaction().unwrap();
        {
            let mut ins = tx.prepare("INSERT INTO records VALUES (?,?)").unwrap();
            for i in 0..n {
                bytes[..8].copy_from_slice(&i.to_le_bytes());
                ins.execute(params![i as i64, bytes]).unwrap();
            }
        }
        tx.commit().unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        Store::Sql(c)
    };
    let r = match &store {
        Store::Ram(d) => Some(d.reader()),
        _ => None,
    };
    if std::env::var_os("WARM_READS_ONLY").is_some() {
        if engine == "sqlite" {
            eprintln!(
                "SQLite file bytes {}",
                dir.join("local.sqlite").metadata().unwrap().len()
            );
        }
        for _ in 0..3 {
            read_test(dir, r.as_ref(), n, 128, 8, true);
        }
        return;
    }
    for (width, threads) in [(128, 1), (1, 1), (128, 1), (128, 8), (128, 8)] {
        if engine != "deferred" {
            read_test(dir, r.as_ref(), n, width, threads, false);
        }
    }
    let mut expected: Vec<u64> = (0..n as u64).collect();
    for (phase, ops, merged) in [
        ("mixed", n, false),
        ("hot", 262144, false),
        ("fold", 262144, true),
        ("fold", 262144, true),
        ("hot", 262144, false),
    ] {
        let start = Instant::now();
        let mut keys = vec![0; width];
        for base in (0..ops).step_by(width) {
            let hot = phase != "mixed";
            for (i, k) in keys.iter_mut().enumerate() {
                *k = if hot { i % 8 } else { permute(base + i, n) };
            }
            let write = |i: usize| hot || (base + i).is_multiple_of(5);
            let results = store.run(&keys, write, merged);
            for (i, &k) in keys.iter().enumerate() {
                expected[k] += u64::from(write(i));
                assert_eq!(results[i], expected[k]);
            }
        }
        report(engine, phase, 1, width, ops, start.elapsed());
    }
    if let Store::Sql(c) = &store {
        let t = Instant::now();
        let (busy, log, done): (i32, i32, i32) = c
            .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!((busy, done), (0, log));
        eprintln!(
            "{engine} final checkpoint: {done} frames in {:?}",
            t.elapsed()
        );
    }
    drop(store);
    drop(r);
    if engine == "ramdb" {
        let db = Database::open(dir.join("db"), Config::default()).unwrap();
        for (k, v) in expected.iter().enumerate() {
            assert_eq!(db.get_with(&k.to_le_bytes(), count), Some(*v));
        }
    } else {
        let c = open(dir);
        let mut get = c
            .prepare("SELECT id,value FROM records ORDER BY id")
            .unwrap();
        let mut rows = get.query([]).unwrap();
        for (k, v) in expected.iter().enumerate() {
            let row = rows.next().unwrap().unwrap();
            assert_eq!(row.get::<_, i64>(0).unwrap(), k as i64);
            assert_eq!(count(row.get_ref(1).unwrap().as_blob().unwrap()), *v);
        }
        assert!(rows.next().unwrap().is_none());
    }
    eprintln!("{engine} verified {n} records after reopen");
}
