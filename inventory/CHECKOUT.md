# Checkout with store credit

A customer has $350 in store credit. They order a $1 item and three at
$83.43 each. The shop must reserve both items, charge $251.29 and add
251 loyalty points. A second order for the same basket would overdraw
the account. Even if it reaches the server a millisecond later, it must
leave both items on the shelf.

## Try it

From `inventory/`, use a new directory. Checkout is a separate native
Rust mode with local disk, one owner and no external payment system.
It starts with 2,097,152 offers and 524,288 customers. Allow space for
the live data, receipts and snapshots. Keep this demo on loopback.
Anyone with access can spend any customer's credit.

```sh
cargo run --release --locked --no-default-features -- checkout .state/shop 8787
```

In another terminal, send the same order twice and then change its ID.

```sh
for id in a a b; do
  curl -sS -H 'Content-Type: application/json' http://127.0.0.1:8787/api/checkout \
    -d '{"id":"'"$id"'","customer":7,"items":[{"sku":0,"units":1,"cents":100},{"sku":1,"units":3,"cents":8343}]}'
  echo
done
curl -sS -H 'Content-Type: application/json' http://127.0.0.1:8787/api/statement \
  -d '{"customer":7,"skus":[0,1]}'
```

Order `a` returns the same receipt twice. Order `b` returns
`insufficient_credit`. The statement reads one committed version.
It shows 9,871 cents, 251 points and stock of 15 and 13. To try
SQLite, stop the server and repeat with
`cargo run --release --locked -- checkout-sqlite .state/shop 8787`.
That mode uses its own file and needs SQLite with `RETURNING` support.

## What the developer writes

The earlier [basket](BASKETS.md) asks each item a question it can
answer on its own. Here the credit check needs the sum of all the
prices. The [Rust rule](src/checkout/mod.rs) sees the whole order.
It checks each quoted price against stored inventory, reserves units
in a private draft and adds up the cost. If the debit fails here,
all the earlier stock edits go away.

```rust
let customer = Customer(self.customer);
let balance = BALANCES.get(cart, customer)
    .checked_sub(charged)
    .ok_or(Declined::InsufficientCredit)?;
BALANCES.put(cart, customer, balance);
let earned = charged / 100;
let points = LOYALTY.add(cart, customer, earned)
    .expect("a customer can earn at most 350 points on the initial credit");
```

A successful checkout adds one point per full dollar on the total.
The [procedure store](../ops/src/procedure.rs) saves either decision
with the whole input. The handler just submits the validated order.

```rust
let receipt = shop.orders.submit(id, request).await.map_err(status)?;
```

- Use a fresh ID of 1–64 ASCII letters, digits or hyphens per purchase.
  Send 1–256 lines. Repeated SKUs consume stock in order. A price or stock
  rejection names the zero-based line. Invalid requests consume no ID.
- If a reply is lost, retry the same ID, customer and ordered lines.
  A changed input returns `conflict`, even for a line after a rejection.
  Both stores keep receipts indefinitely. There is no hold expiry or refund.
- Both versions run orders in sequence. Calls in the same group see
  earlier successes. Other readers see only committed groups. The writer
  sends replies after the shared commit.

The [SQLite version](src/checkout/sqlite.rs) expresses the balance check
well with a conditional `UPDATE … RETURNING`. It needs a plan for a
late decline because several orders share a transaction. Here it stages
the stock changes, checks credit, then writes the points and stock.
It also looks up, compares and saves receipts. A per-order savepoint
would be another option.

The [typed collections](../ops/README.md#name-the-collections-in-a-procedure)
keep stock, credit and points separate. The Rust compiler catches an
attempt to index credit by SKU or replace the points total through
the counter handle. The store has no top-ups, so a customer can earn
at most 350 points. A different rule may need to reject overflow.

See [the comparison with the original rule](COLLECTIONS.md) for the
32-order burst test and a replay test across both versions.

## Original checkout results on hog1

The following measurements used the [original numeric keys](https://github.com/vmunix/ramdb-workerd/tree/04370c8/inventory).

Three paired runs on December 23, 2026, with 262,144 three-line orders
per phase. Rates count all decisions, including declines. The table
shows medians of the three trials and the range of their maxima.
[Raw results](data/checkouts-long.jsonl).

| Orders per customer | Store | Orders/s | p50 ms | p99 ms | Max ms |
| --- | --- | ---: | ---: | ---: | ---: |
| One, all paid | RamDB | 71,544 | 0.415 | 0.852 | 1.8–3.8 |
| One, all paid | SQLite | 16,519 | 1.192 | 8.090 | 11.1–26.4 |
| Two, one paid | RamDB | 65,145 | 0.384 | 1.130 | 382–450 |
| Two, one paid | SQLite | 24,926 | 0.913 | 5.538 | 7.9–9.7 |

The typed store handled 4.3× as many orders per second when all paid,
and 2.6× when half were declined. SQLite had much shorter worst waits
in the second phase. In all three RamDB trials only the seed snapshot
was present after phase one. A newer snapshot was present after phase
two. We sampled file names after each phase's audits. We didn't trace
the cause of the stalls. The workload always runs in this order, so it
can't separate shared credit from database growth or background work.

In [shorter runs](data/checkouts.jsonl) with 131,072 orders per phase,
RamDB handled 68,697 and 76,608 orders/s. SQLite handled 16,218 and
24,827. [Increasing SQLite's page cache](data/checkouts-cache.jsonl)
to 256 MiB gave 15,786 and 23,723 orders/s. The paired RamDB runs gave
69,632 and 76,192. These trials didn't record later snapshot completion.

### Measurement boundary

- Native release builds on hog1, EPYC 9554, local ext4 under `/var/tmp`,
  Rust 1.100.1, RamDB 0.3.2, SQLite 3.54.1, Go 1.27.4. No workerd,
  remote network, bucket or failover. These are short throughput trials.
- One HTTP server, eight runtime threads and one ordered writer per run.
  Both use the same queue and a maximum of 32 calls per group. RamDB
  syncs state and JSON receipts together. SQLite uses WAL, FULL sync,
  default auto-checkpoints, prepared statements and one transaction
  per group. The data layouts and maintenance policies differ.
- Each trial starts fresh. Import and a warm-up rejection are outside
  timing. The harness waits for the initial RamDB snapshot. Store order
  rotates. The 32 loopback clients each wait for a reply before sending
  another order. Latency covers HTTP send through response body read.
- Every order uses a new ID and distinct SKUs. The first phase gives
  each customer one affordable order. In phase two either order alone
  fits but the pair exceeds the balance. Clients can drift apart.
  The client checks every receipt and requires exactly one winner per
  pair. It samples accounts and stock at both ends outside the timer.
  There is little opportunity to combine writes to hot keys here.
- Separate tests exercise simultaneous requests, duplicate lines, stale
  quotes, changed inputs, a process kill with an unread reply and replay
  after restart. These checks don't simulate power loss.

### Reproduce

Run from `inventory/` on a local filesystem with Python 3.11+, Rust,
pkg-config and SQLite development headers. The benchmark also uses
Go and Linux `taskset`. Adjust the two CPU sets for your host.

```sh
python3 -B checkouts.py
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B checkouts.py --bench --long > long.jsonl
python3 -B checkouts.py --summary long.jsonl
```

Omit `--long` for the shorter test. For the cache check only, add
`PRAGMA cache_size=-262144;` after `PRAGMA fullfsync=ON;` in
[the SQLite setup](src/checkout/sqlite.rs) and repeat the short test.
