# Typed collections in checkout

The [original checkout](https://github.com/vmunix/ramdb-workerd/blob/04370c8/inventory/src/checkout/mod.rs)
had to know that loyalty points lived after the last credit balance.
Every read had to match a row variant. The [current rule](src/checkout/mod.rs)
names the collections once and uses the same handles to seed, update
and read them. Try the [checkout example](CHECKOUT.md) with either version.

```rust
let (next, cost) = reserve(ITEMS.get(cart, *sku), edit, index)?;
ITEMS.put(cart, *sku, next);
```

A credit debit still needs to check that the balance covers the basket.
For points, the application states how many to add. The counter handle
returns the total to put on the receipt.

```rust
let points = LOYALTY
    .add(cart, customer, earned)
    .expect("a customer can earn at most 350 points on the initial credit");
```

The distinction matters when two orders earn points for the same
customer. Adding 3 and 5 produces the same final 8 in either order.
The first buyer's receipt must still show the total at that purchase.
Each rule runs in queue order. The draft holds the new total and the
writer combines successful changes to the same key into one stored
value per group. This is the same execution strategy as the original
checkout. No work runs in parallel inside the writer.

The endpoints, stored tags, key offsets and receipt format stayed the
same. The comparison opens a database from the original binary with
the new one, then tests the other direction on a fresh database. Both
verify paid and declined orders, stock and individual points receipts
after a process kill. The [layout test](src/checkout/mod.rs) pins the
original keys and tags. The store does not detect changes to collection
sizes on reopen.

## What changed for the developer

The rule and statement no longer calculate offsets or unpack an enum.
We added a small `Customer` key type, a schema declaration and a
[macro in ramdb-ops](../ops/src/collection.rs). That moved complexity
out of the rule. You still have to choose the capacities, seed the rows
and keep the layout stable. SQLite gives each kind of data its own
table and supports queries outside the application.

## hog1

Throughput and p99 stayed close to the original on the two existing
workloads. In the new burst test the typed version handled 4.9% more
orders per second at the median. It was faster in all three burst runs,
but a sample of three gives little precision. The original already
combined repeated writes. This comparison gives us no reason to credit
a new execution strategy for the difference.

[Raw data](data/typed-collections.jsonl). Rates include declines.
The table shows medians of three trials and the range of their maxima.

| Workload | Implementation | Orders/s | p50 ms | p99 ms | Max ms |
| --- | --- | ---: | ---: | ---: | ---: |
| Single | Original | 71,143 | 0.416 | 0.886 | 2.6–7.1 |
| Single | Typed | 71,276 | 0.416 | 0.900 | 1.7–4.5 |
| Single | SQLite | 16,265 | 1.189 | 8.516 | 9.9–14.7 |
| Pair | Original | 66,092 | 0.379 | 1.127 | 324–459 |
| Pair | Typed | 65,359 | 0.377 | 1.121 | 459–541 |
| Pair | SQLite | 24,740 | 0.916 | 5.688 | 7.4–8.3 |
| Burst | Original | 52,305 | 0.408 | 0.723 | 1.3–1.4 |
| Burst | Typed | 54,847 | 0.383 | 0.674 | 1.1–19.0 |
| Burst | SQLite | 35,169 | 0.551 | 2.145 | 3.4–7.5 |

The worst waits still matter. In all six RamDB pair runs a new snapshot
appeared between the end-of-phase samples. Each typed pair run had a
longer maximum than its original counterpart. The experiment didn't
trace the cause or separate the cost of database growth from snapshots.
The 19 ms burst outlier occurred without a newer snapshot in the sample.
SQLite had the shortest worst waits in the pair workload.

### Workload and limits

Three runs per implementation on December 23, 2026. Each run used the
same release build settings, local ext4 under `/var/tmp`, an EPYC 9554,
Rust 1.100.1, RamDB 0.3.2, SQLite 3.54.1 and Go 1.27.4. The original
binary came from [04370c8](https://github.com/vmunix/ramdb-workerd/commit/04370c83613f6d4a24d97df003b8996e292f3671).
The new binary serves both typed collections and the unchanged direct
SQL implementation. We rotated the order across trials.

Each server starts with 2,097,152 offers and 524,288 customers. One
writer groups up to 32 calls. Both paths wait for durable commit, using
RamDB sync or SQLite WAL with FULL sync. Warm-up and the initial RamDB
snapshot finish before timing. No Worker, bucket or cross-host network.

- **Single.** Each of 32 loopback clients sends its next request after
  a reply. 262,144 customers each place one successful three-line order.
- **Pair.** On the same database, 262,144 more orders use new accounts
  and distinct SKUs. Each customer has enough credit for either of two
  orders. Exactly one succeeds. Clients can drift apart.
- **Burst.** On a fresh database, 4,096 customers each place 32 orders
  in a wave. Each order buys one unit of three items. Each half of the
  wave uses its own three SKUs with 16 units apiece. Every purchase
  succeeds. All clients wait for the wave to finish before starting the
  next. The barrier counts toward throughput and sits outside per-request
  latency. A wave can span multiple commits.

The [client](checkout/bench.go) checks each receipt, verifies that every
burst contains all 32 balance and point totals exactly once, and samples
final balances and stock outside timing. Latency covers HTTP send through
body read. These short trials measure two application implementations.
They don't isolate counter arithmetic from HTTP or storage costs.

### Reproduce

Use the [checkout prerequisites](CHECKOUT.md#reproduce). From `inventory/`
on a local Linux filesystem, adjust both CPU sets to the host.

```sh
baseline=$(mktemp -d ./baseline.XXXXXXXX)
git -C .. archive 04370c8 ops inventory | tar -x -C "$baseline"
(cd "$baseline/inventory" && cargo build --release --locked)
python3 -B checkouts.py
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B typed.py \
  --previous "$baseline/inventory/target/release/live-inventory" > comparison.jsonl
python3 -B typed.py --summary comparison.jsonl
```

Keep the previous executable separate from the current build. Remove
the temporary baseline directory when finished.

For this run the SHA-256 hashes of the two hog1 executables were

| Binary | SHA-256 |
| --- | --- |
| Original | `15db268620f2bdf35f7377d625dbe62065373413b93cd6c112b9b0e9bd60f655` |
| Typed and SQLite | `10dee7e93bbe7c6e0e7ffc83e4898e86200cc056cf50bfc88b8d9b07fbb51f2e` |
