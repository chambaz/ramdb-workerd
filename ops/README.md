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
`Seats::default()`. Separate reads can straddle a commit. Use one snapshot when
the values must agree.

```rust
let snapshot = view.snapshot()?;
let pair = (snapshot.get(7), snapshot.get(8));
```

Drop the snapshot as soon as you have the values. It pins the old
versions needed to answer later reads at that commit.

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

With string IDs, the local owner keeps every receipt in RAM. Budget
for up to 8,192 commands in one commit and up to 256 queued batches.
The queue limits calls. You control their size. There is no replication
or automatic failover.

## Reserve several items together

Use `batch` for independent decisions. Use `try_all` when every edit
must succeed. One ID covers the complete ordered list of 1–256 edits.

```rust
let result = seats.try_all("trip-1", vec![(7, Op::Book), (8, Op::Book)]).await?;
match result {
    Receipt::Reply(Decision::Applied { replies }) => println!("Booked {replies:?}"),
    Receipt::Reply(Decision::Rejected { index, reason }) => println!("Failed at {index} with {reason:?}"),
    Receipt::Conflict => println!("Order ID already used"),
}
```

Each edit runs the same `Record::apply` rule as a single command.
Repeated keys see earlier changes in the order. If every edit returns
`Set`, all records and one receipt commit together. The first `Keep`
discards the order's changes and saves its zero-based position and reply.
Use this only when `Keep` means rejection for your operation. Each rule
in `try_all` can inspect only its own record.

The writer can still commit other orders in the same group. Retrying a
declined order after a restock returns the original rejection. Reordering
the edits, changing even an unvisited line, or using the ID for a single
command returns `Conflict`. The **whole list and decision** must fit one
receipt. [Inventory](../inventory/BASKETS.md) tests the maximum size.

Custom `Store` implementations now return `Saved` from `receipt` and
implement `record_all` for an `Attempt`. Use one ID namespace and the
same commit barrier for both. Existing single-command receipts still
load. Older versions can't decode a basket receipt. Don't downgrade a
directory once you start writing baskets.

## Make one decision from several records

When you need the basket total before you can debit the customer, implement
[`Procedure`](src/procedure.rs) on the request. See the
[checkout rule](../inventory/src/checkout/mod.rs) and [example](../inventory/CHECKOUT.md).

```rust
let (orders, reads) = Procedures::<Checkout>::open_seeded(directory, rows)?;
let result = orders.submit(order_id, checkout).await?;
let snapshot = reads.snapshot()?;
```

A committed ID replays its saved result. A crash before commit can
let the rule run again. Inside `run`, use `draft.get(key)` and
`draft.put(key, value)` in any order. A read sees the latest put in
this call, then earlier successful calls in the group, then stored state.
`Ok` keeps the writes. `Err` drops this call's writes. Both save the
request and result. Retrying after a lost reply returns that result.
Reusing the ID for a different request returns `Receipt::Conflict`.
The committed snapshot can include later orders.

Keep the rule short and deterministic. No external effects. Use independent
values for state and include every input in equality. Keep the schema,
default value and key mapping stable. Use a fresh directory per schema.
The initial seed commits once even if empty. Keep each row and each
request with its result within one RamDB item and validate before admission.
IDs take 1–64 bytes and receipts stay indefinitely. A single writer
runs these calls in order. Up to 32 calls can share a durable commit.

## Name the collections in a procedure

Use [`collections!`](src/collection.rs) for dense, seeded records. The
declaration generates a row enum and one typed handle per collection.
[Inventory checkout](../inventory/src/checkout/mod.rs) uses three.

```rust
collections! {
    #[derive(Clone, Copy, Serialize, Deserialize)]
    enum Row {
        Item(Offer) => ITEMS[u32; OFFERS],
        Credit(u32) => BALANCES[Customer; CUSTOMERS],
        Points(u32) => LOYALTY[Customer; CUSTOMERS] as counter,
    }
}
```

`ITEMS.get(cart, sku)` returns an `Offer`. The other two handles require
a `Customer` key. Define a stable conversion from each key type into
a zero-based `u32` index. Use `handle.seed(key, value)` to supply rows to
`Procedures::open_seeded`. Read with the same handle inside a draft or
through a committed snapshot.

`BALANCES.put(cart, customer, balance)` sets a value. The `LOYALTY`
handle exposes `add` instead of `put`. For example, in a rule where
overflow is a business rejection, use

```rust
let total = LOYALTY.add(cart, customer, earned).ok_or(Overflow)?;
```

Nonnegative additions that fit commute. Adding 3 then 5 to zero gives
receipts of 3 and 8. Reversing them gives 5 and 8. Overflow returns
`None` and leaves the counter unchanged. Return `Err` to discard the
other edits too. When either addition fits alone but their sum would
overflow, the first succeeds. The writer runs the calls in order and
stores one final value per changed key per group.

The handles check types at compile time. They don't hide the underlying
row enum or prevent raw draft writes. Validate indices before admission.
An out-of-range access or a read of a missing or mismatched row panics.
Seed all rows. The declaration packs collections consecutively into the
existing 32-bit key space. **Keep the order, sizes, variants and key
conversions fixed.** Reopening checks the store format only. Changing a
size can silently redirect reads. Use a fresh directory and migrate the
data for a new layout.

## Automatic disk snapshots

Local tables, feeds and procedures schedule full snapshots. You don't
need a timer or a second database handle. A disk snapshot lets RamDB
retire old WAL files and replay less data on restart. It includes the
receipts. Use [ordered producers](#bound-receipts-for-ordered-producers)
if you need to limit how many of those stay live.

The writer checks RamDB's recommendation before syncing a changed
group. We use 16 MiB WAL segments. In RamDB 0.3.2 the trigger is 64 MiB
of uncovered WAL or the size of the last snapshot, whichever is larger.
The group commits before the background copy starts. Reads and replies
keep the same durability boundary. A replay alone doesn't start a snapshot.

Allow space for a partially covered segment, the previous snapshot and
writes during the copy. Large groups and slow or failed maintenance can
exceed the target. Monitor free space. If a snapshot fails, the writer
reports it to stderr when it observes completion on a later group or
shutdown. RamDB backs off further attempts. The commit still stands.
Closing the last owner waits for any outstanding snapshot.

RamDB can delete older history after publication. Keep the directory
private to the store. A local snapshot doesn't protect against losing
the disk. See the [Matchday soak](../league/SOAK.md) for measurements.

## Start with existing records

[Inventory](../inventory/README.md) loads two million offers with
different prices. Give the table an iterator of initial values.

```rust
let offers = (0..OFFERS).map(|sku| (sku, Offer::initial(sku)));
let (table, view) = Table::open_seeded(directory, offers)?;
```

The table consumes the iterator only at LSN zero. It saves all the rows
in one commit before returning, with no order IDs or receipts. For
repeated keys the last value wins. An empty iterator leaves the LSN at
zero. Use a lazy iterator so reopening skips the work. Budget for the
entire initial commit and keep the input stable across restarts.
Changing the iterator won't update an existing catalog.

For a custom layout, implement [Store](src/lib.rs) and use
`Table::start`. The [Inventory controls](../inventory/src/store.rs)
preserve the eight-byte offers and SQLite comparison.

## Bound receipts for ordered producers

[Live league standings](../league/README.md) uses `Feed` when a fixed
set of scorekeepers can number their reports. It uses the same local
JSON records, queue and group commit as `Table`. Here one ID covers
an entire ordered list of edits.

```rust
let feed = Feed::<Seats>::open(directory, 8, 32)?;
let report = feed.append(0, 1, vec![(7, Op::Book), (8, Op::Book)]).await?;
let Report::Reply(replies) = report else {
    return Err("check the producer and sequence before continuing".into());
};
assert_eq!(replies, [Reply::Booked, Reply::Booked]);
let snapshot = feed.snapshot()?;
assert_eq!(snapshot.latest(0), Some(1));
```

Use a fresh directory for this example. That opens eight producers numbered 0 through 7, with 32 receipts
each. Start each sequence at 1. Give each producer a single authority
and persist its sequence and payload across retries. Different producers
can work concurrently. The store checks the entire report before
applying any edit. Decisions within a new report remain independent.
One `Keep` doesn't cancel another edit.

| Input | Result |
| --- | --- |
| Next number | Save the report, decisions and sequence with the new state |
| Same retained number and identical edits | Return the original ordered replies |
| Same retained number with different edits | `Conflict` |
| Number outside retained history | `Expired` even if the payload differs |
| Skipped number | `Gap` with the next expected number |

Keep the feed open outside the request deadline. A timeout leaves the
outcome unknown. Submit the same producer, sequence and ordered edits
again. Dropping the last handle waits for the writer to drain.

Only a new report changes state. A producer keeps its own last sequence
and reuses its receipt slots. An old retry can never run again. After
expiry the original decisions are gone, so don't give an uncertain
report a fresh number. A busy producer can't evict a quiet one's history.

Use a dedicated directory. Keep the producer count, mapping, retention
and JSON schema stable. The store checks the two numeric limits on
reopen. Don't downgrade to a version without feed support. Up to 256
edits fit one report, subject to a **combined** JSON size limit of
65,503 bytes for the sequence, all edits and replies.
Each producer adds at most one cursor and the configured number of
receipt keys. This bounds live receipt records only. State keys,
WAL bytes and versions pinned by snapshots still need a separate budget.
