# Typed operations in live inventory

This trial used a custom storage adapter. See [the default store
comparison](STORES.md) for the same app with JSON records and automatic snapshots.

The same browser can talk to either version. The original server
queued requests, merged changes and managed replies. Now it parses
an HTTP request and calls `table.batch(commands)`. The [shared writer](../ops/src/lib.rs)
handles admission, merging, durable receipts and replies.

## What got simpler

[Offer::apply](src/model.rs) takes an immutable offer and an operation.
There are two operations. A reservation carries a nonzero quantity and
a nonzero quoted price. A restock carries a nonzero quantity. You can't
forget the price on a reservation or pass one to a restock. The rule
either replaces the offer with `Set` or keeps it with `Keep`. Both
decisions survive a retry.

A new app can use [Table::open](../ops/README.md) and skip writing
storage code. The [seat example](../ops/examples/seats.rs) does that.
Inventory has more constraints. It preserves the exact HTTP fields,
compact eight-byte offers, JSON receipts and SQLite tables used by
[the original demo](https://github.com/vmunix/ramdb-workerd/tree/ec8fdbaa10ac9e9320fc5c76cc46da18d186c85b/inventory).
It also reads many keys from a single snapshot for a quote. So it
implements [Store](src/store.rs) and keeps its own query path.

The three application files grew from 421 to 436 lines of Rust.
The queue and publication code moved out, but converting between the
old wire format and the new types took more lines than that saved.
The shared crate adds 313 lines of implementation. The strongest
benefit here is that a second application can reuse the writer.

## What we measured

Mean HTTP requests per second over two passes. The mixed workload
used 80% 128-ID quotes and 20% single changes. The last column gives
the two write p99s for that workload in milliseconds.

| Path | 128 IDs | 1,024 IDs | Mixed | Write p99 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Native RamDB, original | 156,215 | 28,249 | 125,333 | 1.120 / 1.117 |
| Native RamDB, typed | 157,505 | 27,806 | 127,991 | 1.087 / 1.080 |
| Native SQLite, original | 50,032 | 12,943 | 8,253 | 8.203 / 8.417 |
| Native SQLite, typed | 49,945 | 12,905 | 8,418 | 8.533 / 8.605 |
| Worker → RamDB, original | 10,211 | 9,149 | 10,126 | 5.296 / 5.008 |
| Worker → RamDB, typed | 10,007 | 9,148 | 9,947 | 5.044 / 5.297 |

Mixed throughput moved +2.1%, +2.0% and −1.8% respectively. Two
short passes give little reason to choose the API for speed alone.

For large batches the unit is **commands per second**.
Both versions merged updates to the same SKU.

| Path | Original | Typed | Change |
| --- | ---: | ---: | ---: |
| Native RamDB | 1,039,638 | 995,283 | −4.3% |
| Native SQLite | 385,660 | 369,278 | −4.2% |
| Worker → RamDB | 839,407 | 810,569 | −3.4% |

Native RamDB lost 5.1% and 3.5% in the two passes. Through the Worker
it lost 1.6% and 5.3%. SQLite lost 10.6% in one pass and gained 2.7%
in the other. Its mean is inconclusive.

Native RamDB batch p99 rose from 5.38 and 5.45 ms to 6.20 and
5.75 ms. The new adapter reconstructs the old receipt and copies
an ID for each edit. We haven't isolated the cost of that conversion
from the other changes. Each native RamDB batch trial took only
about 1.3 seconds.

## Reproduce

On Linux install the [inventory prerequisites](README.md#try-it),
Go and taskset. Start in the repository root. Use a spare directory
for the old code and make both CPU lists fit your machine.

```sh
npm ci --ignore-scripts
old=$(mktemp -d)
git archive ec8fdba inventory | tar -xf - -C "$old"
cargo build --manifest-path "$old/inventory/Cargo.toml" --release --locked
cd inventory
python3 -B verify.py
go build -o client bench.go
NODE_MODULES="$PWD/../node_modules" CLIENT_CPUS=24-31 taskset -c 8-15 \
  python3 -B paired.py "$old/inventory" > new.jsonl
python3 compare.py new.jsonl
```

[paired.py](paired.py) first writes accepted and declined orders with
the old server, replays them after a delivery on the new one, and
checks that the old server can replay the new receipt. It does this
for both RamDB and SQLite. The two versions then take turns going
first on fresh stores. Each build uses the [same client](bench.go),
32 closed-loop connections and local NVMe on hog1, an AMD EPYC 9554.
We used Rust 1.100.1, RamDB 0.3.2, SQLite 3.54.1 and stock workerd
2026-12-16. One Rust writer takes up to 32 calls per commit.

The [workload and timing boundaries](README.md#reproduce) are unchanged.
The mixed phase alternates single reservations and restocks among
128-ID quotes. Each client writes its own hot SKU. Batch runs use
127 edits for one SKU per request and store every receipt. The typed
path also skips unchanged stock writes on rejection. Timed commands
all succeed. Correctness tests cover contention and rejections.

Run `python3 compare.py` to check the [saved observations](data/paired.jsonl).
These runs compare whole builds, including the inventory adapter.
They don't measure the JSON convenience store, bucket replication or
long-term space use. SQLite uses its default WAL auto-checkpoint.
The RamDB runs have no periodic snapshot schedule.
