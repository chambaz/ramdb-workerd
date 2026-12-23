# How much does the custom Inventory adapter buy us?

December 23, 2026. I'd start with the default store. On hog1 the native
app served 85,659 mixed requests/s. That's 77% of the custom adapter's
rate and 9.9 times SQLite's rate. The custom adapter earned its keep
when the client already had a large batch to send.

## What the application has to do

Try `python3 run.py default` from this directory. Order the last 16 units
with 32 buyers. Restart the server with the tab still open and replay the
orders. You get the same 16 winners and the same 16 rejections.

The [reservation rule](src/model.rs) didn't change. The [application](src/main.rs)
supplies opening stock and prices, checks incoming commands and picks the
cheapest available offer from a list of IDs. A single snapshot keeps that
quote consistent while buyers place orders. The reservation still checks
the price and quantity again. A quote doesn't hold any stock.

The missing API was a way to load initial data. Each of the 2,097,152
offers has a SKU and a price. A single default value can't describe that
catalog. Sending two million orders just to initialize it would permanently
retain two million receipts. [Table::open_seeded](../ops/src/local.rs)
loads an iterator in one durable commit, then skips it on restart.

`python3 run.py default` passes `--no-default-features`, leaving out
all 196 lines of [store.rs](src/store.rs), which contains **both**
controls. This path needs no application code for key
encoding, receipt storage, WAL sync, SQLite connections or snapshot
scheduling. We kept those lines for the comparison. The shared HTTP server
grew to support mode selection. The typed store still needs a stable JSON
schema, a default value for absent keys and a plan for how long to keep
receipts. Every distinct order ID stays live, including declines.

## Native Rust

Medians of three runs on fresh stores. The first three rate columns count
HTTP requests/s. The last counts individual commands/s at 127 per request.

| Store | 128 IDs | 1,024 IDs | Mixed | Mixed read / write p99 (ms) | Batch commands/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default JSON | 97,055 | 15,181 | 85,659 | 1.14 / 1.47 | 609,908 |
| Custom binary | 131,441 | 22,475 | 111,936 | 0.92 / 1.18 | 1,017,083 |
| SQLite | 50,745 | 12,901 | 8,662 | 8.21 / 8.32 | 345,544 |

| Store | Start and seed (ms) | RSS after mixed (MiB) | RSS after batch (MiB) | Batch request p99 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Default JSON | 915 | 281.6 | 444.2 | 13.18 |
| Custom binary | 698 | 220.2 | 374.2 | 5.53 |
| SQLite | 773 | 76.2 | 14.3 | 17.80 |

The 1,024-ID read-only result is a useful limit on the claim. The default
store beat SQLite by only 18% there. It copies and decodes each JSON
record. The custom adapter reads eight bytes in place with `get_with`.
The read-only phases precede automatic snapshots. They include HTTP,
request parsing, candidate selection and concurrent readers.

## Through stock workerd

The same Worker forwards each HTTP request over a loopback service
binding. The Rust owner runs the entire lookup loop. SQLite here is
behind that same Rust service. The [older DO trial](README.md#original-hog1-comparison)
used a different execution path.

| Store | 128 IDs | 1,024 IDs | Mixed | Mixed read / write p99 (ms) | Batch commands/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default JSON | 10,398 | 8,979 | 10,138 | 4.67 / 23.32 | 552,448 |
| Custom binary | 10,357 | 9,255 | 10,356 | 4.19 / 4.40 | 822,097 |
| SQLite | 9,727 | 8,089 | 6,936 | 9.91 / 9.22 | 364,367 |

The default store served 98% of the custom adapter's mixed rate. Its write
p99 was worse in every run (36.73, 23.32 and 22.77 ms). That matters
even when the medians look good. Each Worker run has about 16,000 writes
with RamDB, versus over 130,000 in each native run. A short stall can
affect a much larger share of the Worker sample.

### What if we move the first snapshot ahead of traffic?

In [three more runs](data/after_seed.jsonl) the default store handled
10,309 mixed requests/s with median write p99 of **4.90 ms**. The three
write p99s were 5.05, 4.90 and 4.55 ms. The [control](after_seed.py)
sent one extra reservation for 17 units against 16 available. That saved
one rejection, left stock unchanged and triggered the first snapshot.
We waited for the final filename before starting the same client. The
client ran eight seconds of reads before issuing any writes.

The filename tells us the file was renamed. It doesn't prove the final
directory sync or cleanup completed. The results suggest trying an
explicit checkpoint at the end of a large import. The control ran after
the other trials. It doesn't isolate a particular system call or tell
us what later snapshots cost during sustained writes.

## What the comparison measures

All paths use the same Rust HTTP handlers, ordered writer, order IDs,
reservation rule and [client](bench.go). Only the default store schedules
full RamDB snapshots. Its initial WAL crosses the snapshot threshold.
The first changed group starts a snapshot during the timed workload.
All three native mixed trials ended with `2.snap`. The native batch
trials ended with later snapshots. The default uses 16 MiB WAL segments.
The custom store syncs each changed group, uses a 128 MiB rollover
threshold and keeps its WAL. SQLite uses WAL with synchronous FULL and
automatic checkpoints. This compares the complete store policies.
The difference includes maintenance, layout and receipt encoding.

Each run starts a fresh server on local ext4 on the Micron 7450. We
rotate which store goes first. The server gets eight cores, the client
eight others. The 32 loopback clients check all replies and final stock.
They spend four seconds each on 128- and 1,024-ID quotes, then eight
seconds alternating 80% 128-ID quotes with 20% one-command updates.
Each client changes its own hot SKU. The separate batch process handles
10,240 requests, each with 127 changes for one SKU. These short runs
measure saturation. They don't predict p99 at equal offered rates.

Rates exclude setup. Start time includes process launch, seeding and
the first successful HTTP readiness check for the non-batch run.
RSS samples the Rust process after the client exits. It excludes most
filesystem cache. Timed runs store different numbers of receipts.
Batch runs create the same 1,300,480 receipts. The raw rows repeat
process-level fields for each phase. Snapshot filenames show what
remained at the end, excluding temporary files and older snapshots.

## Reproduce on Linux

Use the [Inventory prerequisites](README.md#try-it), Go and taskset.
We used hog1, an AMD EPYC 9554, Rust 1.100.1, Go 1.27.4, RamDB 0.3.2,
SQLite 3.54.1 and stock workerd 2026-12-16. The server is based on
[053a8de](https://github.com/vmunix/ramdb-workerd/tree/053a8de/inventory)
with the changes in this directory and the sibling ops crate.

```sh
npm ci --ignore-scripts
cd inventory
python3 -B verify.py default worker-default
python3 -B verify.py
go build -o client bench.go
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B stores.py > native.jsonl
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B stores.py --worker > worker.jsonl
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B after_seed.py > after_seed.jsonl
python3 -B stores.py native.jsonl
python3 -B stores.py --worker worker.jsonl
```

Use [data/stores.jsonl](data/stores.jsonl) and
[data/workers.jsonl](data/workers.jsonl) to check the original measurements.
The correctness tests cover stock contention, malformed batches, reads
during transfers, process kills, reopen and retry. There is no bucket,
power-loss simulation or managed Cloudflare service in this test.
