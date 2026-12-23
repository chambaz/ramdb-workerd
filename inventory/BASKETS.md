# Reserve an entire basket

Run `python3 run.py default` from this directory and open
[the demo](http://127.0.0.1:8787). Scroll to **Reserve a basket**.
Reserve one of each item, replay the order, then ask for one too many.
The third line fails. Check that the first two counts stay unchanged.

## What the developer writes

The [Rust handler](src/main.rs) validates the request and submits
the same [reservation operations](src/model.rs) as the single-item path.

```rust
let receipt = table.try_all(order_id, edits).await?;
```

Each edit is a pair of SKU and `Edit::Reserve { units, cents }`. The
[writer](../ops/src/lib.rs) evaluates them in order. If each rule returns
`Set`, the order succeeds. The first `Keep` rejects the order. The
writer saves one decision either way, alongside any stock changes.
Other orders can commit in the same group. A quote made through one
snapshot sees all of a successful order or none of it.

This worked well because Inventory already has a rule for one item.
Repeated SKUs see earlier edits in the order. There is no application
lock, undo loop or receipt lookup. A rule that depends on the total
value of several records would need a different API. The existing
`batch` method still gives every command an independent decision.

Switch to `python3 run.py sqlite` and the Rust application rule and
handler stay identical. The [SQLite adapter](src/store.rs) wraps the
group in one transaction and persists the same order format. The typed
API is useful with either database.

For comparison, `python3 run.py stock` uses one SQLite Durable Object.
Its [basket method](worker.js) uses a synchronous transaction. The
application looks up the order ID, compares the input, checks prices
and quantities, keeps a draft for each SKU, applies successful changes
and saves a receipt. SQL owns atomic commit. The application decides
which changes survive a rejection and what to replay. This version
needs no Rust service. See the [setup instructions](README.md#try-it).

## HTTP

On a fresh demo database, send this twice.

```sh
curl -H 'Content-Type: application/json' http://127.0.0.1:8787/api/basket \
  -d '{"id":"cart-1","items":[{"sku":0,"units":1,"cents":100},{"sku":10007,"units":2,"cents":100}]}'
```

Both responses contain `{"status":"reserved","remaining":[15,14]}`.
Remaining counts describe each step of that order. A later quote can
observe subsequent orders. The browser refreshes each card separately.

- An order takes 1–256 items. The 1–64 character ID uses ASCII letters,
  digits or hyphens. Validate every line before admission. Malformed
  input gets a 4xx and consumes no ID.
- A valid order returns HTTP 200 with a reservation, a rejection such as
  `{"status":"rejected","index":1,"reason":{"status":"unavailable"}}`
  or a conflict. The failure index starts at zero. A price mismatch
  returns `requote`.
- Retry with the exact ID and ordered items after a lost reply. Changing
  even an unvisited line gives `{"status":"conflict"}`. IDs also cover
  single-item commands. A fresh purchase needs a fresh ID.
- The demo holds the last order in the open tab. A real client needs
  to persist the pending order across reloads. Receipts live indefinitely.
  Each order is local to one table and one owner.

## hog1

Three passes on December 23, 2026. Each fresh process starts with
2,097,152 offers. Each of 32 loopback clients submits three-line baskets
with new IDs. First all SKUs are distinct. Then every basket competes for
the same last SKU. Exactly half succeed. Rates count completed orders
including rejections. Latency is the median of trial p99s in milliseconds.

| Path | Distinct orders/s | p99 | Shared orders/s | p99 |
| --- | ---: | ---: | ---: | ---: |
| Rust → typed RamDB | 68,617 | 0.96 | 81,010 | 0.86 |
| Rust → typed SQLite | 16,189 | 8.84 | 29,819 | 7.64 |
| Worker → Rust → typed RamDB | 10,136 | 6.95 | 10,133 | 11.73 |
| Worker → Rust → typed SQLite | 8,431 | 10.43 | 9,620 | 11.78 |
| Worker → SQLite Durable Object | 3,611 | 17.28 | 4,066 | 13.92 |

The [short runs](data/baskets.jsonl) use 32,768 orders per phase.
The Worker narrows the difference between storage engines. With the
shared SKU, switching SQLite to RamDB behind the same Worker improved
throughput by about 5%. The stock DO also changes the language, request
path and scheduling. Its numbers are for local workerd.

### Larger native runs

The [longer trials](data/baskets-long.jsonl) use 262,144 orders per phase
since the short native RamDB phases took less than half a second each.

| Store | Distinct orders/s | p99 | Shared orders/s | p99 |
| --- | ---: | ---: | ---: | ---: |
| Typed RamDB | 69,747 | 0.89 | 91,487 | 0.71 |
| Typed SQLite | 17,483 | 8.14 | 32,992 | 5.86 |

RamDB served 4.0× as many distinct orders/s and 2.8× as many shared
orders/s. Rejected orders save a receipt but skip the three stock writes.
The shared phase runs second and changes the rejection rate as well as
key overlap. Don't attribute the speedup within a store to contention.

The worst RamDB requests took 299–328 ms in the distinct phase, versus
9–14 ms on SQLite. We didn't trace the cause. Even these longer RamDB
phases lasted only about three to four seconds. For a checkout with a
hard latency budget, measure sustained traffic and maintenance stalls
before choosing the store on throughput alone.

## Reproduce

Follow the [Inventory prerequisites](README.md#try-it). Use Linux with Go,
taskset and two disjoint CPU sets. Start at the repository root.

```sh
npm ci --ignore-scripts
cd inventory
python3 -B verify.py
go build -o basket-client basket/bench.go
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B baskets.py > short.jsonl
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B baskets.py --long > long.jsonl
python3 -B baskets.py short.jsonl
python3 -B baskets.py --long long.jsonl
```

The [driver](baskets.py) rotates the order of the five paths. It
restocks the shared SKU before timing, waits for the initial RamDB
snapshot name to appear and gives each path 200 ms before the client
starts. Observing the name alone doesn't prove directory sync completed.
The [client](basket/bench.go) warms connections, times HTTP through body
read, checks every answer and samples final stock at both ends of each
lane. It checks all winning counts for the shared SKU. Overall rates
include client work and exclude setup and final audits.

The Rust writer takes up to 32 ready calls per group. The JSON store
syncs the WAL before releasing replies and schedules automatic snapshots.
SQLite uses WAL and synchronous FULL in the Rust adapter. The DO uses
stock workerd defaults. We used local ext4 on a Micron 7450, EPYC 9554,
Rust 1.100.1, Go 1.27.4, RamDB 0.3.2, SQLite 3.54.1 for Rust and
workerd 2026-12-16. These are closed-loop saturation measurements.
There is no bucket, managed Cloudflare service or power-loss test.
