# Live inventory

A shopper has a list of nearby sellers. Which one has the cheapest offer
in stock? Can they still buy it when 31 other shoppers click at once?

The browser sends one list of offer IDs and gets one quote. It then
sends a reservation with the quoted price. The server checks stock again,
decides who gets the last unit and saves each buyer's result. The browser
never writes a stock count.

This is a local experiment with its own API. It uses the public RamDB
crate and stock workerd. It doesn't use objectd, a bucket or the
single-record callback SDK.

For a cross-record rule, try [checkout](CHECKOUT.md). One order reserves
the basket, spends the customer's store credit and earns loyalty points.
Run it through the native Rust API with RamDB or SQLite.

## Try it

From the repository root, use Python 3.11+ and Rust 1.96+ on macOS or
Linux. The default typed store needs no SQLite installation or Worker.

```sh
cd inventory
python3 run.py default
```

For a Rust-only launch from `inventory/`, run
`cargo run --release --locked --no-default-features -- default .state/default 8787`.
For the Worker paths, run `npm ci --ignore-scripts` in the repository
root with Node 22+. For the custom and SQLite controls, install pkg-config
and SQLite development headers with room for at least 1,025 SQL parameters.

Open [localhost](http://127.0.0.1:8787). Each new store starts with
2,097,152 fixed-price offers and 16 units per offer.

1. Click **Send 32 buyers**. The browser issues separate requests. Its
   connection limit may queue some. On fresh stock, 16 get a unit.
2. Click **Replay requests**. Each buyer gets their original receipt.
   Hover over a receipt to see how many units remained at that point.
3. With zero left, click **Try a mixed batch**. Watch what happens to
   the second request for two units. Replay that batch too.
4. In **Reserve a basket**, click **Ask for one too many**. The third
   line fails and all three counts stay put. Change the last quantity
   to one and reserve the basket. Click **Replay order** to see the
   saved receipt without buying anything twice.

See [basket orders](BASKETS.md) for the typed API, the equivalent SQLite
transaction and the hog1 comparison.

Use Ctrl-C to stop. Restart with the same mode and directory to keep
stock and receipts. To start fresh, pass `--data` with a new directory.
Use one server at a time per store. The UI keeps request IDs in the
open tab until the next action or reload. A real checkout would keep
its order ID across reloads.

| Run with `python3 run.py …` | Request path |
| --- | --- |
| `default` | Rust → default typed JSON store on RamDB |
| `worker-default` | Stock workerd → same typed store via a loopback service binding |
| `worker` (when no mode is given) | Stock workerd → Rust → custom RamDB adapter |
| `native` | Rust → custom RamDB adapter, direct HTTP |
| `worker-sqlite` | Same Worker → Rust → SQLite |
| `sqlite` | Same Rust server and SQLite store, direct HTTP |
| `stock` | Stock workerd → one SQLite Durable Object for the catalog |

## The Rust API

[Offer](src/model.rs) implements [Record](../ops/README.md). A reserve
requires a price and quantity. A restock takes just a quantity. The
HTTP adapter turns the original request into a typed operation before
it enters the queue.

```rust
let op = Edit::Reserve { units: NonZeroU32::MIN, cents };
let receipt = table.submit("order-1", sku, op).await?;
```

The rule returns `Keep(Outcome::Unavailable)` when there isn't enough
stock. That saves the rejection without changing the offer. A successful
reservation returns `Set(updated, Outcome::Applied(left))`.

The [default store](../ops/README.md#start-with-existing-records) takes
an iterator of offers. It loads them once in a single commit. Restarting
keeps all previous sales. Each quote reads one committed snapshot.

```rust
let offers = (0..OFFERS).map(|sku| (sku, Offer::initial(sku)));
let (table, view) = Table::open_seeded(directory, offers)?;
let snapshot = view.snapshot()?;
let winner = ids.into_iter().map(|sku| snapshot.get(sku))
    .filter(|o| o.stock >= units)
    .min_by_key(|o| (o.cents, o.sku));
```

The [custom adapter](src/store.rs) remains available to compare
eight-byte offers and SQLite against the [default store](STORES.md).
Each store has its own directory. Switching modes doesn't migrate orders.
The two HTTP frontends for a given store share data when run in turn.

## What merges

Here is the mixed batch from the [browser](index.html). Each helper
creates a command with a unique ID. Reuse those commands to retry.

```js
const batch = [restock(item, 3), reserve(item, 2), reserve(item, 2), reserve(item, 1)];
const replies = await submit(batch);
```

| Change | Decision from empty stock | Units left |
| --- | --- | ---: |
| +3 | applied | 3 |
| −2 | applied | 1 |
| −2 | unavailable | 1 |
| −1 | applied | 0 |

Adding the numbers first gives −2 and loses the three successful
changes. Reservations are order-sensitive. The owner evaluates each
command against a private draft, then writes one final count per SKU
and a receipt per new command. A reader can see the batch before or
after commit. The intermediate counts belong to the receipts.

The [Rust rules](src/model.rs) have no locks or I/O. The
[writer](../ops/src/lib.rs) takes up to 32 already queued requests in admission
order. The [store](src/store.rs) publishes the counts and receipts in
one RamDB sync or SQLite transaction before releasing replies. Quotes
use a single committed RamDB read view or one SQL statement.
The [Durable Object](worker.js) uses a synchronous storage transaction
and merges within one call. Stock workerd controls its disk writes.
Neither path promises that concurrent HTTP replies arrive in order.

- `POST /api/quote` takes `{"ids":[0,42,9],"units":1}` with 1–1,024 IDs.
  It returns the cheapest available offer, breaking ties by lower SKU,
  or `null`. A quote doesn't hold stock.
- `POST /api/changes` takes 1–256 commands such as
  `[{"id":"order-1","op":"reserve","sku":0,"units":1,"cents":100}]`.
  Omit cents for `restock`. Use positive integer units and IDs of 1–64
  ASCII letters, digits or hyphens. Both endpoints accept JSON up to 64 KiB.
- `POST /api/basket` takes one order ID and 1–256 items. All reservations
  succeed together or none do. The same 64 KiB request limit applies.
- A malformed request applies nothing. Valid commands return individual
  decisions in array order. An unavailable item, price mismatch or
  stock overflow doesn't undo other commands. Repeat an ID with the same
  command for the saved decision, including declines. Changing the
  command returns a conflict. Unknown outcome? Resend the original IDs.

This is a trusted loopback demo. There is no authentication, receipt
expiry or remote recovery. Prices stay fixed. Both RamDB stores keep
all receipts in memory. The default store schedules disk snapshots to retire
covered WAL. The custom RamDB adapter retains all WAL.

## Original hog1 comparison

These measurements used [the original inventory implementation](https://github.com/vmunix/ramdb-workerd/tree/ec8fdbaa10ac9e9320fc5c76cc46da18d186c85b/inventory).
See [typed operations](TYPED.md) for the writer comparison and
[three stores](STORES.md) for the default JSON path.

RamDB's largest advantage came when quotes and reservations ran
together. In native Rust it served 15.46 times the mixed traffic
of SQLite. For read-only quotes the ratio was 2.87 at 128 candidates
and 2.14 at 1,024. Through the same Worker those read-only ratios
fell to 1.06 and 1.18. Moving the lookup loop into one request
still leaves a substantial gap between native Rust and the Worker.

Mean HTTP requests per second over two trials, with the two measured
mixed write p99s in milliseconds. One quote returns one winner.

| Path | 128 IDs | 1,024 IDs | 80% quotes, 20% changes | Write p99 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Native RamDB | 145,579 | 27,815 | 127,351 | 1.064 / 1.091 |
| Native SQLite | 50,663 | 12,972 | 8,235 | 8.363 / 8.493 |
| Worker → RamDB | 10,520 | 9,561 | 10,449 | 3.917 / 4.391 |
| Worker → SQLite | 9,885 | 8,104 | 6,944 | 9.362 / 9.381 |
| SQLite Durable Object | 2,414 | 434 | 2,532 | 17.330 / 16.976 |

The Worker with RamDB handled 4.13 times the mixed traffic of one
SQLite Durable Object. Switching just the engine behind the same Worker
gave 1.50 times the throughput. The DO comparison also changes the
execution model, SQL parameter handling and concurrency. The native
mixed gap was much larger than the read-only gap. These runs don't
isolate SQLite checkpoint work, cache behavior or time in the Worker.

### Does merging help?

Each client alternated reserve and restock for one SKU, 127 commands per
request. Each request changed the final count by one. Each trial started
fresh and processed 10,240 requests (1,300,480 commands). The control
read and saved stock after every command inside the same transaction
policy. Both variants saved every receipt. Actual commit group sizes
depend on arrivals.

| Path | Save each edit, commands/s | Merge by SKU, commands/s | Change |
| --- | ---: | ---: | ---: |
| Native RamDB | 961,600 | 1,059,777 | +10% |
| Native SQLite | 270,371 | 366,849 | +36% |
| Worker → RamDB | — | 859,793 | — |
| Worker → SQLite | — | 349,730 | — |
| SQLite Durable Object | — | 120,139 | — |

Merging helped SQLite more. The reason to use this API with either
engine is that callers can submit independent changes without reading,
locking or replacing stock. The mixed test sends one change
per write request. The batch numbers assume the caller already has
127 changes to send.

### Reproduce

For the original code check out `ec8fdba`. The same workload runs on
the current version. From this directory on Linux, install the root npm dependencies,
use Go, taskset and two disjoint CPU sets. The correctness test also
runs on macOS.

```sh
python3 -B verify.py
go build -o client bench.go
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B benchmark.py > results.jsonl
python3 summary.py results.jsonl
```

[Verification](verify.py) builds the release server. It races buyers,
reads while stock moves between offers, checks failed and duplicate
commands, kills the processes after sending a batch without reading
its reply, confirms the listener closed, then reopens and replays.
The kill can precede admission or follow commit. It doesn't simulate a power failure.

[The driver](benchmark.py) runs each path in both orders on fresh
stores on local NVMe (ext4). We used hog1, an AMD EPYC 9554, Rust
1.100.1, Go 1.27.4, system SQLite 3.54.1 and workerd 2026-12-16.
RamDB 0.3.2 uses its default config and waits for WAL fdatasync on
Linux. Rust SQLite uses WAL, synchronous FULL, cached statements and
per-thread readers with mmap enabled. The DO uses workerd defaults and
passes IDs via json_each. This measures local responses and checks
process restart. No bucket, cross-host failover or managed Cloudflare
service was involved.

[The client](bench.go) uses 32 closed-loop HTTP connections on loopback.
It checks every response and audits final stock. Timing starts after
seed and connection setup, includes client work and ends after the last
response check, before the final audit. Per-request latency runs from
HTTP POST through body read. Each read-only phase lasts four seconds,
cycling through a permutation of all IDs. The eight-second mixed phase
uses 128 IDs with a known cheapest offer per client. Each client changes
only its own winner, alternating one-unit reservations and restocks.
The separate 127-command test also uses one SKU per client. Contention
for the same unit across clients is a correctness test here.

Run `python3 summary.py` to check the [saved trials](data/results.jsonl).
These are short trials. They don't establish steady-state performance
as receipts accumulate or resolve the full checkpoint costs in the
[bucket tests](../benchmarks/pooled/README.md).
