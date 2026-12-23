use super::*;
use Change::{Keep, Set};
use Receipt::{Conflict, Reply};

#[derive(Default, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Count(pub(super) u32);
impl Record for Count {
    type Op = i32;
    type Reply = Option<u32>;
    fn apply(&self, delta: &i32) -> Change<Self, Self::Reply> {
        match self.0.checked_add_signed(*delta) {
            Some(v) => Set(Count(v), Some(v)),
            None => Keep(None),
        }
    }
}

#[tokio::test]
async fn seed_only_before_the_first_commit() {
    let dir = std::env::temp_dir().join(format!("ops-seed-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    drop(Table::<Count>::open(&dir).unwrap());
    let rows = [(3, Count(4)), (3, Count(5)), (u32::MAX, Count(8))];
    let (table, view) = Table::open_seeded(&dir, rows).unwrap();
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.lsn(), 1);
    assert_eq!(snapshot.get(u32::MAX), Count(8));
    assert_eq!(table.submit("a", 3, -1).await, Ok(Reply(Some(4))));
    assert_eq!(snapshot.get(3), Count(5));
    drop((snapshot, table, view));
    let never = std::iter::once_with(|| panic!("reseeded after restart"));
    let (table, view) = Table::<Count>::open_seeded(&dir, never).unwrap();
    assert_eq!(table.submit("a", 3, -1).await, Ok(Reply(Some(4))));
    assert_eq!(view.get(3), Ok(Count(4)));
    drop((table, view));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_seed_does_not_publish_a_prefix() {
    #[derive(Default, Serialize, Deserialize)]
    struct Text(String);
    impl Record for Text {
        type Op = ();
        type Reply = ();
        fn apply(&self, _: &()) -> Change<Self, ()> {
            Keep(())
        }
    }
    let dir = std::env::temp_dir().join(format!("ops-bad-seed-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let rows = [(1, Text("first".into())), (2, Text("x".repeat(65536)))];
    assert!(matches!(
        Table::open_seeded(&dir, rows),
        Err(ramdb::Error::TooBig { .. })
    ));
    let (table, view) = Table::open_seeded(&dir, [(3, Text("new".into()))]).unwrap();
    assert_eq!(view.get(1).unwrap().0, "");
    assert_eq!(view.get(3).unwrap().0, "new");
    drop((table, view));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn restart_with_rejections_and_conflicts() {
    let dir = std::env::temp_dir().join(format!("ops-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (table, view) = Table::<Count>::open(&dir).unwrap();
    assert_eq!(table.submit("abc", u32::MAX, -1).await, Ok(Reply(None)));
    let invalid = vec![Command::new("first", 1, 5), Command::new("", 1, 3)];
    assert_eq!(table.batch(invalid).await, Err(Error::Invalid));
    assert_eq!(view.get(1), Ok(Count(0)));
    let mut jobs = vec![];
    for i in 0..32 {
        let t = table.clone();
        jobs.push(tokio::spawn(async move {
            t.submit(format!("plus-{i}"), u32::MAX, 1).await.unwrap()
        }));
    }
    let mut seen = vec![];
    for job in jobs {
        let Reply(Some(count)) = job.await.unwrap() else {
            panic!()
        };
        seen.push(count);
    }
    seen.sort();
    assert_eq!(seen, (1..=32).collect::<Vec<_>>());
    drop(table);
    assert_eq!(view.get(1), Err(Error::Closed));
    let (table, view) = Table::<Count>::open(&dir).unwrap();
    assert_eq!(table.submit("abc", u32::MAX, -1).await, Ok(Reply(None)));
    assert_eq!(table.submit("abc", u32::MAX, 1).await, Ok(Conflict));
    assert_eq!(table.submit("abc", 0, -1).await, Ok(Conflict));
    assert_eq!(view.get(u32::MAX), Ok(Count(32)));
    drop(table);
    drop(view);
    std::fs::remove_dir_all(dir).unwrap();
}

// The adapter observes the actual write count and the reply barrier.
#[derive(Default)]
struct Probe {
    stock: u32,
    saves: u32,
    ids: BTreeMap<String, Saved<i32, Option<u32>>>,
    fail: bool,
}
impl Store<Count> for Probe {
    fn load(&self, _: u32) -> Count {
        Count(self.stock)
    }
    fn save(&mut self, _: u32, state: &Count) {
        self.stock = state.0;
        self.saves += 1;
    }
    fn receipt(&self, id: &str) -> Option<Saved<i32, Option<u32>>> {
        self.ids.get(id).cloned()
    }
    fn record(&mut self, c: &Command<i32>, r: &Option<u32>) {
        assert!(
            self.ids
                .insert(c.id.clone(), Saved::Single(c.clone(), *r))
                .is_none()
        );
    }
    fn record_all(&mut self, id: &str, attempt: &Attempt<i32, Option<u32>>) {
        assert!(
            self.ids
                .insert(id.into(), Saved::All(attempt.clone()))
                .is_none()
        );
    }
    fn commit(&mut self, changed: bool) {
        assert!(changed);
        assert!(!self.fail, "injected commit failure");
    }
}

#[test]
fn pending_declines_and_conflicts_span_calls() {
    for merge in [true, false] {
        let mut store = Probe::default();
        let (tx, rx) = oneshot::channel();
        drop(rx);
        let (respond, mut rx) = oneshot::channel();
        let calls = vec![
            Call::Batch {
                commands: vec![Command::new("a", 0, -1), Command::new("b", 0, 3)],
                respond: tx,
            },
            Call::Batch {
                commands: vec![
                    Command::new("a", 0, -1),
                    Command::new("b", 1, 3),
                    Command::new("c", 0, -2),
                    Command::new("d", 0, -2),
                    Command::new("e", 0, -1),
                ],
                respond,
            },
        ];
        publish(&mut store, calls, merge);
        assert_eq!(
            rx.try_recv().unwrap(),
            [
                Reply(None),
                Conflict,
                Reply(Some(1)),
                Reply(None),
                Reply(Some(0))
            ]
        );
        assert_eq!(store.saves, if merge { 1 } else { 3 });
        assert_eq!(store.ids.len(), 5);
        assert_eq!(store.stock, 0);
    }
}

#[test]
fn failed_commit_cannot_release_a_reply() {
    let (respond, mut rx) = oneshot::channel();
    let calls = vec![Call::Batch {
        commands: vec![Command::new("a", 1, 3)],
        respond,
    }];
    let mut store = Probe {
        fail: true,
        ..Probe::default()
    };
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| publish(
            &mut store, calls, true
        )))
        .is_err()
    );
    assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
}

#[tokio::test]
async fn writer_failure_closes_admission_before_returning() {
    let table = Table::<Count>::start(Probe {
        fail: true,
        ..Probe::default()
    });
    assert_eq!(table.submit("a", 0, 1).await, Err(Error::Closed));
    assert!(table.0.tx.is_closed());
    assert_eq!(table.submit("b", 0, 1).await, Err(Error::Closed));
}

#[test]
fn view_decode_does_not_keep_the_writer_alive() {
    use std::sync::Barrier;
    static PAUSE: Barrier = Barrier::new(2);
    #[derive(Serialize, Deserialize)]
    struct Slow;
    impl Default for Slow {
        fn default() -> Self {
            PAUSE.wait();
            PAUSE.wait();
            Slow
        }
    }
    impl Record for Slow {
        type Op = ();
        type Reply = ();
        fn apply(&self, _: &()) -> Change<Self, ()> {
            Keep(())
        }
    }
    let dir = std::env::temp_dir().join(format!("ops-view-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (table, view) = Table::<Slow>::open(&dir).unwrap();
    let reading = std::thread::spawn(move || view.get(0));
    PAUSE.wait();
    drop(table);
    let reopened = Table::<Slow>::open(&dir);
    PAUSE.wait();
    reading.join().unwrap().unwrap();
    drop(reopened.unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn json_preserves_finite_values_on_replay() {
    #[derive(Default, Serialize, Deserialize)]
    struct Total(f64);
    impl Record for Total {
        type Op = ();
        type Reply = f64;
        fn apply(&self, _: &()) -> Change<Self, f64> {
            let next = self.0 + 0.01;
            Set(Self(next), next)
        }
    }
    let dir = std::env::temp_dir().join(format!("ops-json-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (t, view) = Table::<Total>::open(&dir).unwrap();
    let mut sum = 0.0;
    for n in 1..=10 {
        sum += 0.01;
        assert_eq!(t.submit(n.to_string(), 0, ()).await, Ok(Reply(sum)));
    }
    assert_eq!(view.get(0).unwrap().0, sum);
    assert_eq!(t.submit("10", 0, ()).await, Ok(Reply(sum)));
    drop((t, view));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn unwind_discards_pending_receipts_and_stock() {
    #[derive(Default, Serialize, Deserialize)]
    struct Flag(bool);
    impl Record for Flag {
        type Op = bool;
        type Reply = bool;
        fn apply(&self, op: &bool) -> Change<Self, bool> {
            assert!(op, "injected handler panic");
            Set(Flag(true), true)
        }
    }
    let dir = std::env::temp_dir().join(format!("ops-unwind-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (table, view) = Table::<Flag>::open(&dir).unwrap();
    let batch = vec![
        Command::new("first", 1, true),
        Command::new("second", 2, false),
    ];
    assert_eq!(table.batch(batch).await, Err(Error::Closed));
    assert!(matches!(view.get(1), Err(Error::Closed)));
    drop((view, table));
    let (table, view) = Table::<Flag>::open(&dir).unwrap();
    assert!(!view.get(1).unwrap().0);
    assert_eq!(table.submit("first", 1, true).await, Ok(Reply(true)));
    assert!(view.get(1).unwrap().0);
    drop((view, table));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn full_queue_rejects_work_without_exposing_or_cancelling_pending_calls() {
    use std::sync::Barrier;
    static PAUSE: Barrier = Barrier::new(2);
    #[derive(Default, Serialize, Deserialize)]
    struct Gate(u32);
    impl Record for Gate {
        type Op = bool;
        type Reply = u32;
        fn apply(&self, pause: &bool) -> Change<Self, u32> {
            if *pause {
                PAUSE.wait();
                PAUSE.wait();
            }
            Set(Self(self.0 + 1), self.0 + 1)
        }
    }

    let dir = std::env::temp_dir().join(format!("ops-queue-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (table, view) = Table::<Gate>::open(&dir).unwrap();
    let enqueue = |commands| {
        let (respond, rx) = oneshot::channel();
        table
            .0
            .tx
            .try_send(Call::Batch { commands, respond })
            .unwrap();
        rx
    };
    let mut pending = enqueue(vec![
        Command::new("initial", 0, false),
        Command::new("wait", 0, true),
    ]);
    PAUSE.wait();
    // Fill the queue. The next group spans 32 full batches on distinct keys.
    for i in 0..table.0.tx.max_capacity() as u32 {
        let width = if i < 32 { 256 } else { 1 };
        drop(enqueue(
            (0..width)
                .map(|j| {
                    let key = 1 + i * 256 + j;
                    Command::new(key.to_string(), key, false)
                })
                .collect(),
        ));
    }
    // A full queue must return immediately, even while the writer is blocked.
    let busy = {
        let mut attempt = std::pin::pin!(table.submit("another", 0, false));
        std::future::poll_fn(|cx| std::task::Poll::Ready(attempt.as_mut().poll(cx))).await
    };
    let count = view.get(0).unwrap().0;
    let early = pending.try_recv();
    PAUSE.wait();
    assert_eq!(busy, std::task::Poll::Ready(Err(Error::Busy)));
    assert_eq!(count, 0);
    assert_eq!(early, Err(oneshot::error::TryRecvError::Empty));
    assert_eq!(pending.await.unwrap(), [Reply(1), Reply(2)]);
    drop((table, view));
    let (table, view) = Table::<Gate>::open(&dir).unwrap();
    assert_eq!(view.get(8192).unwrap().0, 1);
    assert_eq!(view.get(1 + 255 * 256).unwrap().0, 1);
    assert_eq!(table.submit("another", 0, false).await, Ok(Reply(3)));
    drop((table, view));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn feed_window_replays_the_whole_report_and_refuses_old_positions() {
    use Report::*;
    let dir = std::env::temp_dir().join(format!("ops-feed-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let f = Feed::<Count>::open(&dir, 2, 2).unwrap();
    let one = vec![(1, 1), (2, 1)];
    assert_eq!(f.append(2, 1, one.clone()).await, Err(Error::Invalid));
    assert_eq!(f.append(0, 0, one.clone()).await, Err(Error::Invalid));
    assert_eq!(f.append(0, 2, one.clone()).await, Ok(Gap { next: 1 }));
    let initial = f.snapshot().unwrap();
    assert_eq!(
        f.append(0, 1, one.clone()).await,
        Ok(Reply(vec![Some(1); 2]))
    );
    let first = f.snapshot().unwrap();
    assert_eq!(f.append(0, 1, vec![(1, 1), (2, 2)]).await, Ok(Conflict));
    assert_eq!(f.append(0, 2, vec![(1, -10)]).await, Ok(Reply(vec![None])));
    assert_eq!(
        f.append(1, 1, one.clone()).await,
        Ok(Reply(vec![Some(2); 2]))
    );
    assert_eq!(
        f.append(0, 1, one.clone()).await,
        Ok(Reply(vec![Some(1); 2]))
    );
    for n in 3..=20 {
        assert_eq!(
            f.append(0, n, one.clone()).await,
            Ok(Reply(vec![Some(n as u32); 2]))
        );
    }
    assert_eq!(initial.latest(0), Some(0));
    assert_eq!(initial.get(1), Count(0));
    assert_eq!(first.latest(0), Some(1));
    assert_eq!(first.latest(1), Some(0));
    assert_eq!(first.latest(2), None);
    assert_eq!((first.get(1), first.get(2)), (Count(1), Count(1)));
    drop((initial, first, f));
    assert!(Table::<Count>::open(&dir).is_err());
    assert!(Feed::<Count>::open(&dir, 2, 3).is_err());
    assert!(Feed::<Count>::open(&dir, 1, 2).is_err());
    let f = Feed::<Count>::open(&dir, 2, 2).unwrap();
    assert_eq!(f.append(0, 18, one.clone()).await, Ok(Expired));
    assert_eq!(
        f.append(0, 19, one.clone()).await,
        Ok(Reply(vec![Some(19); 2]))
    );
    assert_eq!(
        f.append(1, 1, one.clone()).await,
        Ok(Reply(vec![Some(2); 2]))
    );
    assert_eq!(f.append(0, u64::MAX, one).await, Ok(Gap { next: 21 }));
    let v = f.snapshot().unwrap();
    assert_eq!(v.latest(0), Some(20));
    assert_eq!((v.get(1), v.get(2)), (Count(20), Count(20)));
    drop((v, f));
    let db = ramdb::Database::open(&dir, ramdb::Config::default()).unwrap();
    // Format, two records, two cursors, two hot receipts and one quiet receipt.
    assert_eq!(db.stats().items, 8);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn plain_snapshots_and_feed_mode_cannot_be_confused() {
    let dir = std::env::temp_dir().join(format!("ops-plain-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert!(Feed::<Count>::open(&dir, 0, 1).is_err());
    assert!(Feed::<Count>::open(&dir, 1, 0).is_err());
    let (t, v) = Table::<Count>::open(&dir).unwrap();
    let old = v.snapshot().unwrap();
    assert!(
        t.batch(vec![Command::new("a", 1, 1), Command::new("b", 2, 1)])
            .await
            .is_ok()
    );
    assert_eq!((old.get(1), old.get(2)), (Count(0), Count(0)));
    assert_eq!(v.snapshot().unwrap().get(2), Count(1));
    drop((old, t, v));
    assert!(Feed::<Count>::open(&dir, 1, 2).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn snapshot_hides_pending_puts_and_survives_publication() {
    let dir = std::env::temp_dir().join(format!("ops-publish-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut store = local::Local::open(&dir).unwrap();
    let reader = store.db.reader();
    store.save(1, &Count(20));
    store.save(2, &Count(30));
    assert_eq!(Store::<Count>::load(&store, 1), Count(20));
    let pinned = Snapshot::<Count>::new(&reader, None);
    assert_eq!((pinned.get(1), pinned.get(2)), (Count(0), Count(0)));
    Store::<Count>::commit(&mut store, true);
    let fresh = Snapshot::<Count>::new(&reader, None);
    assert_eq!((fresh.get(1), fresh.get(2)), (Count(20), Count(30)));
    assert_eq!((pinned.get(1), pinned.get(2)), (Count(0), Count(0)));
    drop((pinned, fresh, reader, store));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn automatic_snapshot_preserves_old_views_and_replays_the_tail() {
    let dir = std::env::temp_dir().join(format!("ops-auto-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let config = ramdb::Config {
        wal_file_threshold: 512,
        ..Default::default()
    };
    let db = ramdb::Database::open(&dir, config).unwrap();
    let reader = db.reader();
    let old = reader.snapshot();
    let table = Table::<Count>::start(local::Local::new(db));
    let batch = (0..128)
        .map(|i| Command::new(i.to_string(), 1, 1))
        .collect();
    assert_eq!(
        table.batch(batch).await.unwrap().last(),
        Some(&Reply(Some(128)))
    );
    assert_eq!(table.submit("checkpoint", 1, 1).await, Ok(Reply(Some(129))));
    let at_commit = reader.snapshot();
    assert_eq!(at_commit.lsn(), 2);
    assert_eq!(table.submit("later", 1, 1).await, Ok(Reply(Some(130))));
    drop(table);
    assert!(dir.join("2.snap").is_file());
    assert_eq!(old.get(&1u32.to_be_bytes()), None);
    assert_eq!(at_commit.get(&1u32.to_be_bytes()).unwrap(), b"129");
    let (table, view) = Table::<Count>::open(&dir).unwrap();
    assert_eq!(view.get(1), Ok(Count(130)));
    assert_eq!(table.submit("0", 1, 1).await, Ok(Reply(Some(1))));
    assert_eq!(table.submit("later", 1, 1).await, Ok(Reply(Some(130))));
    assert_eq!(view.snapshot().unwrap().lsn(), 3);
    drop((old, at_commit, reader, table, view));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn atomic_decisions_survive_restock_and_restart() {
    use Decision::*;
    let dir = std::env::temp_dir().join(format!("ops-all-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (table, view) = Table::open_seeded(&dir, [(1, Count(4)), (2, Count(2))]).unwrap();
    let before = view.snapshot().unwrap();
    for edits in [vec![], vec![(1, -1); 257]] {
        assert_eq!(table.try_all("order", edits).await, Err(Error::Invalid));
    }
    let declined = vec![(1, -1), (2, -3), (1, -1)];
    let rejection = || {
        Reply(Rejected {
            index: 1,
            reason: None,
        })
    };
    assert_eq!(
        table.try_all("no", declined.clone()).await.unwrap(),
        rejection()
    );
    assert_eq!(view.get(1), Ok(Count(4)));
    assert_eq!(table.submit("add", 2, 4).await, Ok(Reply(Some(6))));
    let order = vec![(1, -1), (2, -3), (1, -2)];
    let success = || {
        Reply(Applied {
            replies: vec![Some(3), Some(3), Some(1)],
        })
    };
    assert_eq!(
        table.try_all("order", order.clone()).await.unwrap(),
        success()
    );
    assert_eq!((before.get(1), before.get(2)), (Count(4), Count(2)));
    drop((table, view, before));
    let (table, view) = Table::<Count>::open(&dir).unwrap();
    assert_eq!(
        table.try_all("order", order.clone()).await.unwrap(),
        success()
    );
    assert_eq!(table.try_all("no", declined).await.unwrap(), rejection());
    assert_eq!(table.try_all("no", order.clone()).await, Ok(Conflict));
    assert_eq!(table.submit("order", 1, -1).await, Ok(Conflict));
    assert_eq!(table.try_all("add", vec![(2, 4)]).await, Ok(Conflict));
    assert_eq!((view.get(1), view.get(2)), (Ok(Count(1)), Ok(Count(3))));
    drop((table, view));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn same_group_decisions_read_preceding_writes_and_wait_for_commit() {
    for merge in [false, true] {
        for fail in [false, true] {
            let mut store = Probe {
                fail,
                ..Default::default()
            };
            let (respond, mut first) = oneshot::channel();
            let mut calls = vec![Call::Batch {
                commands: vec![Command::new("stock", 1, 5)],
                respond,
            }];
            let mut receivers = vec![];
            for (id, units) in [("no", 4), ("yes", 2), ("yes", 2), ("left", 1)] {
                let (respond, rx) = oneshot::channel();
                receivers.push(rx);
                calls.push(Call::All {
                    id: id.into(),
                    edits: vec![(1, -2), (1, -units)],
                    respond,
                });
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                publish(&mut store, calls, merge)
            }));
            assert_eq!(result.is_err(), fail);
            if fail {
                assert!(first.try_recv().is_err());
                for mut rx in receivers {
                    assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
                }
            } else {
                assert_eq!(first.try_recv().unwrap(), [Reply(Some(5))]);
                let results: Vec<_> = receivers
                    .into_iter()
                    .map(|mut r| r.try_recv().unwrap())
                    .collect();
                assert_eq!(
                    results[0],
                    Reply(Decision::Rejected {
                        index: 1,
                        reason: None
                    })
                );
                assert_eq!(
                    results[1],
                    Reply(Decision::Applied {
                        replies: vec![Some(3), Some(1)]
                    })
                );
                assert_eq!(results[2], results[1]);
                assert_eq!(
                    results[3],
                    Reply(Decision::Rejected {
                        index: 0,
                        reason: None
                    })
                );
                assert_eq!(store.stock, 1);
                assert_eq!(store.saves, if merge { 1 } else { 2 });
            }
        }
    }
}

#[test]
fn saved_decisions_preserve_wide_json_integers() {
    let applied = Decision::Applied {
        replies: vec![u128::MAX],
    };
    let rejected = Decision::Rejected {
        index: 0,
        reason: u128::MAX,
    };
    for decision in [applied, rejected] {
        let bytes = serde_json::to_vec(&decision).unwrap();
        assert_eq!(
            serde_json::from_slice::<Decision<u128>>(&bytes).unwrap(),
            decision
        );
    }
}
