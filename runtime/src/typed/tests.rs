use super::*;
use model::{Op, Reason, Value};
use ramdb_ops::{Change, Command, Record};
use serde_json::from_value;

#[test]
fn invalid_input_cannot_pin_a_schema_or_consume_an_id() {
    let dir = tempfile::tempdir().unwrap();
    let owner = Arc::new(Owner {
        path: dir.path().into(),
        store: OnceCell::new(),
    });
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async {
            let write = |key: u32, min: i64, by: i64| {
                let request = from_value(json!({
                    "schema":{"stock":{"kind":"counter","min":min}},
                    "key":key,"id":"x","op":{"kind":"decrement","field":"stock","by":by}
                }))
                .unwrap();
                submit(State(owner.clone()), Ok(Json(request)))
            };
            for request in [write(METADATA, 0, 1), write(1, 1, 1), write(1, 0, i64::MIN)] {
                assert!(matches!(request.await, Err(Error::Invalid)));
            }
            assert!(owner.store.get().is_none());
            assert!(write(1, -1, 1).await.is_ok());
            assert!(matches!(write(1, 0, 1).await, Err(Error::Mismatch)));
            assert!(matches!(write(2, -1, 1).await, Err(Error::Conflict)));
        });
}

#[test]
fn safe_integer_endpoints_and_ordered_deltas() {
    let max = (1_i64 << 53) - 1;
    let mut row = Row::default();
    for (by, expected) in [
        (100, 100),
        (10, 110),
        (8, 118),
        (-12, 106),
        (max - 106, max),
    ] {
        let op = Op::Delta {
            field: "stock".into(),
            by,
            min: -max,
            max,
        };
        let Change::Set(next, Reply::Value(value)) = row.apply(&op) else {
            panic!()
        };
        assert_eq!(value, expected);
        row = next;
    }
    let op = Op::Delta {
        field: "stock".into(),
        by: 1,
        min: -max,
        max,
    };
    assert!(matches!(
        row.apply(&op),
        Change::Keep(Reply::Rejected(Reason::AboveMax))
    ));
}

#[test]
fn full_sets_fit_and_duplicate_members_are_successful() {
    let dir = tempfile::tempdir().unwrap();
    let db = ramdb::Database::open(dir.path(), ramdb::Config::default()).unwrap();
    let members = (0..64)
        .map(|i| format!("{}{:02}", "\"".repeat(46), i))
        .collect::<std::collections::BTreeSet<_>>();
    let field = |i| format!("{}{}", "a".repeat(31), i);
    let row = Row::Data(
        (0..8)
            .map(|i| (field(i), Value::Members(members.clone())))
            .collect(),
    );
    assert!(db.item_fits(4, serde_json::to_vec(&row).unwrap().len()));
    let add = |value| Op::Member {
        field: field(0),
        value,
        add: true,
    };
    let duplicate = add(members.first().unwrap().clone());
    assert!(matches!(
        row.apply(&duplicate),
        Change::Set(_, Reply::Changed(false))
    ));
    let extra = add("\\".repeat(48));
    let Change::Keep(reason) = row.apply(&extra) else {
        panic!()
    };
    assert_eq!(reason, Reply::Rejected(Reason::SetFull));
    let command = Command::new("x".repeat(64), METADATA - 1, extra);
    assert!(db.item_fits(68, serde_json::to_vec(&(command, reason)).unwrap().len()));
}
