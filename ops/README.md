# Typed operations for RamDB

Suppose four people are trying to book the last seat. Each caller sends
`Book` and an order ID. One gets `Booked`. The rest get `Full`. If the
winner loses the reply, submitting the same order again returns
`Booked` without consuming another seat.

Try the [complete example](examples/seats.rs) twice against the same
directory. It uses only Rust and local disk.

```sh
cd ops
cargo run --locked --example seats -- ./seats.db
cargo run --locked --example seats -- ./seats.db
```

## Write the rule

Implement `Record` for the state behind one numeric key. Return the
next state and a reply with `Set`, or just a reply with `Keep`.

```rust
impl Record for Seats {
    type Op = Op;
    type Reply = Reply;

    fn apply(&self, op: &Op) -> Change<Self, Reply> {
        match op {
            Op::Book if self.0 == 4 => Keep(Reply::Full),
            Op::Cancel if self.0 == 0 => Keep(Reply::Empty),
            Op::Book => Set(Self(self.0 + 1), Reply::Booked),
            Op::Cancel => Set(Self(self.0 - 1), Reply::Cancelled),
        }
    }
}
```

```rust
let (seats, view) = Table::<Seats>::open(directory)?;
let receipt = seats.submit("order-1", 7, Op::Book).await?;
let booked = view.get(7)?.0;
```

The reply describes that order. The read sees the latest committed
state, which can include later orders. A new key starts at
`Seats::default()`. Each read stands alone.

For a Rust app, use this local path dependency with Serde derive and
an async executor. This prototype isn't published on crates.io.

```toml
ramdb-ops = { path = "../ramdb-workerd/ops" }
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["rt", "macros"] }
```

## What the writer does

Clone the table to share it between tasks. One thread takes up to 32
queued calls at a time. It evaluates operations in admission order,
keeps one draft per key and saves each changed record once per group.
It writes a receipt even for `Keep`. Readers see the previous state
until the whole group commits. The writer releases replies after sync.
Replay-only calls can reuse a committed receipt. RamDB 0.3.2 syncs
the recovered WAL tail on writable reopen.

Submit several commands together with `table.batch(vec![...])` and
`Command::new(id, key, op)`. A batch contains 1–256 commands. Each
gets its own decision, returned in input order. One rejection doesn't
roll back another command. Intermediate states stay private.

- Choose a stable ID of 1–64 bytes, unique across the directory. Reuse
  it with the same key and equal operation to get the saved reply.
  Reusing it for another key or operation gives `Receipt::Conflict`.
- Keep the original commands for retries. `Invalid` and `Busy` mean
  nothing was admitted. Dropping a future doesn't cancel admitted work.
  `Closed` can mean an unknown outcome. Resolve the cause, drop all
  handles, reopen and resubmit the same IDs.
- Keep `apply` deterministic and free of side effects. Don't block or
  call the table from the writer. Dropping the last table waits for
  admitted work and closes the view. A panic or write failure stops
  the writer. The inventory server exits on panic.
- Use a dedicated directory per record type. State, operations and
  replies must round-trip through JSON. Keep the schema and default
  stable. Validate untrusted inputs before submitting. Each stored item
  must fit RamDB's default 65,536-byte limit including key and 24 bytes
  of overhead. Budget for the combined command and reply as well as the
  record itself. An oversized item stops the writer. Use bounded types
  for client-controlled fields and allow for JSON escaping.

This is a single local owner. There is no receipt expiry, snapshot
schedule, replication or automatic failover. Receipts and WAL grow
with use. Receipts stay in RAM. The queue bounds the call count, not
the total bytes. Budget memory for up to 8,192 commands in one commit
and up to 256 queued batches. There is no cross-record predicate or transaction rollback.

For a custom layout, implement [Store](src/lib.rs) and use
`Table::start`. [Live inventory](../inventory/README.md) does this
to preserve eight-byte offers, old receipts, snapshot quotes and the
SQLite comparison. It exercises the same writer as the seats example.
