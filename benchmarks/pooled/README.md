# Does a fast point lookup help a web app?

December 22, 2026. We ran three experiments on one Linux host with
2,097,152 records. I'd use the SQLite Durable Object for the
bucket-backed Worker we ship today. The most promising RamDB case
was a quote service. It checked hundreds of offers in one consistent
view and returned one price.

- [One HTTP request, many lookups](#what-if-one-request-needs-many-keys).
  Can a caller see the benefit after paying for HTTP?
- [A Worker writing to a bucket](#one-pool-per-worker). What happens to
  the [counter comparison](../cluster/README.md) when live state grows?
- [Embedded databases](#what-the-engines-do-locally). What do the engines
  do when both get the same locally durable batches? Does combining
  increments change the choice of engine?

## What if one request needs many keys?

A shopper has a shortlist of offers. Find the lowest price still available.
One request identifies a deterministic set of candidate IDs. The service
looks them up in a consistent view, ignores sold-out offers and returns
one price. In a real app the IDs could come from a search index. We omit
search and the cost of transmitting a long list.

| Candidates | SQLite requests/s | RamDB requests/s | SQLite p99 | RamDB p99 |
|---:|---:|---:|---:|---:|
| 1 | 335,915 | 347,373 | 417 µs | 419 µs |
| 128 | 100,518 | 197,336 | 619 µs | 506 µs |
| 1,024 | 15,286 | 36,910 | 3,422 µs | 1,513 µs |

At 1,024 candidates and 36,910 requests/s the handler needs about
38 million price lookups per second. A single lookup per HTTP request
at that rate would require about 38 million HTTP requests/s. The
benefit depends on where the loop runs.

The single-key difference is small. At 128 keys the RamDB service
answered 1.96 times as many questions per second. At 1,024 keys it
answered 2.41 times as many. The application does enough work per
request for the choice of database to matter.

[Both servers](src/bin/offers.rs) use the same Rust HTTP handler with
eight worker threads. SQLite has a narrow table keyed by INTEGER PRIMARY
KEY and one cached statement per width per thread. It runs
`SELECT min(price) FROM offers WHERE price>0 AND id IN (…)`. RamDB
uses a committed read for one key or one ReadView across the whole set.
Each record holds a price, with zero meaning unavailable. Each server
uses a fresh database. There are no writers during the query phase.

The [client](offers.go) checks every answer. We used 32 loopback clients,
two seconds of warmup and ten measured seconds per width. We ran SQLite,
RamDB, RamDB, SQLite. The table shows the median rates and median trial
p99s from [both runs](data/offers.jsonl). These are local read-only HTTP
measurements. There is no workerd, bucket, lease check, or failover on
this path. A price quote cannot promise that a later reservation succeeds.

## One pool per Worker

We used the [same bundled Worker](app.ts), workerd 1.20261216.1 and
[ramdb-workerd b58b138](https://github.com/vmunix/ramdb-workerd/tree/b58b13831f1900764799613547021637a2f9382f).
Stock experimental clustering puts every record in one SQLite Durable
Object. The other deployment uses one RamDB pool behind the shipped
service binding, Rust owner and HTTP relay. Both wait for bucket
publication before acknowledging a write.

**For this Worker I'd use stock clustered SQLite.** Both pools hold
the same number of records. With 1 KiB payloads RamDB served 34% more
read-only requests/s, but its publication stalls dominated the mixed
workload. The same 6,400 updates touch 6,400 different keys.

| Fixed phase | Stock 256 B | RamDB 256 B | Stock 1 KiB | RamDB 1 KiB |
|---|---:|---:|---:|---:|
| Time for 32,000 requests | 5.73 s | 143.49 s | 6.93 s | 366.67 s |
| Requests/s | 5,580 | 223 | 4,616 | 87 |
| Write p99 | 16.0 ms | 7.98 s | 17.9 ms | 22.38 s |
| Metered request bytes | 17.9 MB | 12.02 GB | 3.35 MB | 39.83 GB |
| App RSS at end | 343 MiB | 1,153 MiB | 327 MiB | 2,737 MiB |

| Timed phases | Stock 256 B | RamDB 256 B | Stock 1 KiB | RamDB 1 KiB |
|---|---:|---:|---:|---:|
| Read-only requests/s | 12,212 | 11,949 | 8,461 | 11,334 |
| Read-only p99 | 4.0 ms | 8.4 ms | 6.4 ms | 8.7 ms |
| Mixed requests/s | 5,487 | 226 | 5,053 | 69 |
| Mixed read p99 | 17.1 ms | 6.62 s | 16.2 ms | 21.67 s |
| Mixed write p99 | 18.4 ms | 7.47 s | 19.0 ms | 21.71 s |

The meter counts positive Content-Length values. Bodies with no
declared length are missing. The 3.35 MB reported for stock at 1 KiB
is lower than the 256 B run. We did not isolate its encoding or
how much background compaction landed in each window. Avoid using
this table to project storage costs.

RSS sums the app and immediate child processes. It can double count
shared pages and misses filesystem cache outside the processes. This
is one sample per phase. The timed runs do different amounts of work.
For example, at 256 bytes stock touched 525,876 distinct records across
all phases. RamDB touched 179,252. Use the fixed phase to compare equal
work, with the caveat that the preceding reads warmed different numbers
of records.

The [client](load.go) runs 32 independent lanes without think time.
Each walks its part of a permutation of the whole keyspace. One request
reads or increments one record. The server reads a record ID, a counter
and a generated ASCII payload. Updates retain the payload. The sizes
above describe the payload alone. Each caller checks the count. The
handler checks the stored ID and body length. Afterward we read back
every changed count from the live service. This checks neither bytewise
payload integrity nor crash recovery.

The [trial](trial.py) seeds all records before timing. One path uses
SQLite KV calls in groups of 512. The other imports a [native
snapshot](src/bin/seed.rs) through objectd. Setup times are not
comparable. Each deployment runs a 15-second read phase, a fixed
32,000-request phase and a 90-second mixed phase including final drain.
The fixed phase revisits the read prefix. It contains 25,600 reads and
6,400 writes in the same order per lane. The timed mixed phase continues
that pattern. Every fifth request per client is a write, with staggered
offsets. These are closed-loop saturation measurements. No claim about
p99 at equal arrival rates follows from them.

We used one run per layout per size, stock first at 256 bytes and
RamDB first at 1,024. The HTTP trials sample the populated keyspace.
See `distinct_so_far` in the [256-byte](data/small.jsonl) and
[1,024-byte](data/large.jsonl) records for cumulative coverage.
The embedded mixed passes below visit every key.

### What held up publication?

In the matched 1 KiB phase we counted **17 full snapshot PUTs** and
1,706 HEAD PUTs for 6,400 successful updates. Snapshots accounted for
39,823,132,451 of 39,834,128,475 request body bytes (99.97%). That
works out to 6.22 MB of metered request bodies per increment. All other requests accounted for
about 11 MB. The write median was 18.5 ms and the
p99 was 22.38 seconds. During that phase the application processes
averaged 0.46 CPU cores, excluding the bucket, meter and client.

We counted 3.75 updates per HEAD PUT on average. Packing
more commands into a commit would amortize the cost, even for different
keys. Folding updates to the same key would do little for this exact
trace. Every key in the mixed workload's fixed phase is distinct.

The [owner](../../runtime/src/lib.rs) starts a full checkpoint after
96 committed groups. At a lag of 128, [the publisher](https://github.com/vmunix/ramdb-archiver/blob/dd8f6b9da446c4e0efac0bc48f2cfda00c7c52dd/src/bucket/s3/owner.rs#L683-L709)
waits for the upload to finish. The [group queue](../../runtime/src/batch.rs)
waits for each publication before taking the next group, so reads can
queue behind the same checkpoint. A group with only reads checks
ownership in the bucket. The [SDK](../../runtime/objects.ts) first loads
each record through the binding and sends a versioned replacement if it
changes. This path does little work per ownership check.

Stock workerd can serve reads locally on the leader. It holds outputs
until writes they can reveal have proof of bucket publication. The
[cluster contract](https://github.com/cloudflare/workerd/blob/12d79f4236ce9115700f348e7fb9dbd31246c6fc/site/docs-site/content/docs/guarantees.md)
uses leases and self-fencing on lease loss. RamDB uses a fresh ownership
check for read-only groups. In the 256-byte read phase we counted
10 stock bucket GETs and 19,930 RamDB GETs. We didn't test lease expiry
or takeover here.

We also [uploaded](put.py) a prebuilt 707 MB body using curl. Two
direct PUTs took 2.32 and 2.56 s. Two through the proxy took 2.40
and 2.41 s ([data](data/put.jsonl)). That makes a large proxy penalty
unlikely here. Those PUTs omit snapshot generation, staging and
verification, and use a different client. They don't tell us which
part of building or uploading a checkpoint takes longest.

The proxy counts HTTP attempts and positive request Content-Length
values at admission. Windows can include work from an earlier phase or
miss an upload that starts later. These are neither bills nor exact
physical bytes on disk. We added counters for RamDB snapshot and HEAD
PUTs after the 256-byte run. We did not instrument internal thread
waits. The repeated uploads, long tails and the replay limit explain
why increasing the speed of a map lookup alone cannot fix this workload.

## What the engines do locally

The [native harness](src/bin/native.rs) strips out the network, Worker,
JSON, archive and bucket. Both engines store the same fixed length byte
records on local disk. The first eight bytes contain a counter. We read
those bytes in place for the read test and copy the whole value on the
mixed path. SQLite uses prepared statements, integer primary keys,
4 KiB pages and WAL with synchronous FULL. We requested an 8 GiB
mapping. SQLite 3.54.1 capped it at 2,147,418,112 bytes. RamDB 0.3.2
uses its defaults. The live data fits in host RAM. The initial read
passes open a new connection per SQLite reader. Page faults and loading the connection
cache can count against the timed read. The 1 KiB SQLite database
exceeds its mapping cap. RamDB reuses the open database.

Here are the 1 KiB read results in millions of lookups per second.
Each cell gives the two passes from [the 256-operation run](data/test-1024-256.csv)
and [the 4,096-operation run](data/test-1024-4096.csv). For configurations
measured twice in a run we use the median of those two passes.

| Readers | Lookups per view | SQLite | RamDB |
|---:|---:|---:|---:|
| 1 | 1 | 0.26 / 0.26 | 2.86 / 2.79 |
| 1 | 128 | 0.64 / 0.63 | 2.86 / 2.77 |
| 8 | 128 | 2.64 / 2.63 | 22.17 / 21.53 |

The mixed test counts **all operations** per second, 80% reads and
20% updates. Each row is one full pass per engine and configuration.
The last column moves SQLite checkpoint work out of the timed interval.

| Record bytes | Operations per commit | SQLite | RamDB | SQLite deferred |
|---:|---:|---:|---:|---:|
| 256 | 256 | 86,445 | 48,412 | 38,969 |
| 256 | 4,096 | 218,831 | 515,661 | 163,661 |
| 1,024 | 256 | 89,685 | 42,657 | 36,699 |
| 1,024 | 4,096 | 197,652 | 444,664 | 127,248 |

For 1 KiB records, increasing the group size reduced the number of
durable commits from 8,192 to 512. The order flipped. RamDB could
amortize the cost of syncing over many updates to different keys.
Waiting for that many arrivals can itself be expensive. There is
no queue or client wait in the embedded test. The Worker owner
accepts at most 32 calls per group.

### How much does SQLite's cache matter?

The 1 KiB SQLite file was 2,870,530,048 bytes. We increased the page
cache budget from 64 MiB to 1 GiB per connection for a separate
[control](data/warm.csv). Eight readers each did a warmup pass over
their partition before timing the same keys with the same connections.
For 128 lookups per view, three trials gave 5.82–6.15 million lookups/s
for SQLite and 20.36–22.48 million for RamDB. The medians were 6.01
and 22.14 million/s. Use this smaller gap for the warm comparison.
The regular eight-thread SQLite trials ranged from 1.85 to 3.43 million/s.

### Timing boundaries

Each read pass visits every key in a deterministic permutation and
checks the sum. A point read uses one implicit SQLite transaction or
Reader::get_with. At width 128 each thread uses one explicit transaction
or pinned view per 128 lookups. There are no concurrent writes in this
test. The separate offer test gives SQLite the option of one SQL
statement for a whole answer.

Each mixed pass uses one writer, visits every record once and increments
every fifth record. A batch is one SQLite transaction or one RamDB sync.
The timing includes computing keys and checking all replies after commit.
After the mixed phase we run four more hot-key passes, totaling
1,048,576 increments. Then we measure the final SQLite checkpoint.
We close and reopen each database and check all 2,097,152 counts.
This is a finite run. RamDB snapshots at setup. SQLite normally
checkpoints throughout the run. A separate SQLite run defers automatic
checkpoints and measures its final checkpoint separately. It keeps WAL
sync on every commit. This control skips the five prior read passes,
so it has a different cache history too. The growing WAL changes
lookup and write costs.
For 1 KiB and 4,096 operations per group, the deferred run ended with
420,126 frames. Its final checkpoint took 1.65 seconds. The regular run
ended with 768 frames. The deferred column measures a different WAL
policy. You cannot subtract the columns to infer checkpoint cost. See [SQLite's WAL documentation](https://www.sqlite.org/wal.html).

## What can merge?

The native hot workload cycles over eight keys. It compares doing all
the read-modify-writes inside a transaction with keeping the latest
draft per key in a Rust map. The second path loads and saves each key
once. Both return every intermediate count in input order **after** the
same durable commit. No caller sees a speculative result.

With 1 KiB records we ran 262,144 increments per pass in the order
direct, combined, combined, direct. The rates are medians in logical
increments per second. Each row has the same number of durable commits
on both paths.

| Engine | Increments per commit | Direct | Combined |
|---|---:|---:|---:|
| SQLite | 256 | 116,064 | 144,328 |
| RamDB | 256 | 56,062 | 55,959 |
| SQLite | 4,096 | 870,340 | 2,935,580 |
| RamDB | 4,096 | 441,110 | 848,616 |

At 4,096 commands the combiner reduced 4,096 key loads and replacements
to eight of each. This helped both engines, with a larger speedup for
SQLite. At 256 commands RamDB was essentially flat. SQLite led this
hot-key test at both group sizes with and without combining. This measures an
ordered fold with the same Rust code on both sides. It doesn't measure
network contention, an atomic SQL increment on an integer column, or
a new engine primitive.

There is run-to-run variation. For example, in the 1 KiB, 4,096 group
SQLite run the direct rates were 1.02 and 0.72 million increments/s.
The combined rates were 2.89 and 2.98 million/s. The single mixed
passes are directional. The data files contain the individual timings.

The [command test](../../tests/commands.rs) exercises the existing
Rust object API with a filesystem bucket. Sixteen restocks return
counts 1 through 16. Then 32 concurrent requests compete for 16 units.
Sixteen succeed, sixteen are rejected and the recovered count is zero.
There is no application lock or read before the update.

An addition can commute when the domain permits it. Returning each
new balance still requires an order. A reservation has a stronger
constraint. With three units left, requests for two, two and one
should accept the first and last. Combining them into a request for
five would give the wrong answer. A queue can still run the decisions
in order on one draft and persist it once. Combining changes does not
make retries safe. Repeating an increment can count it twice.

## What I would build

A good fit has a set of known keys and a decision that needs many of
them at once. Examples include checking a cart against many warehouses,
choosing eligible bidders, or computing a game tick from a shared view.
The system has to keep the working set in memory. A small variable
number of indexed rows, joins or range scans favor starting with SQL.

For a Worker, I would try two application calls. These are sketches.

```ts
const offer = await inventory.cheapestAvailable(candidateIds);
if (offer) await inventory.reserve(offer.id, quantity, requestId);
```

The first call would return a quote from one committed view. The
loop runs near the data. The second call checks stock again in
admission order. A real reservation must also check
the quoted terms and remember the request ID and result durably before
allowing a retry. The command test covers available units only.

That design lets the application describe what may be combined. It
also keeps locks and version retries out of the handler. A single
SQLite Durable Object can expose the same API. Measure both with
concurrent writers, the same ownership guarantee and the same retry
contract before choosing. A query on a bucket-backed RamDB owner still
needs an ownership check covering the request before release. Serving
an old owner's memory directly would change the contract.

The first deployment issue to solve is the amount of state rewritten
per checkpoint. Measure how much changed since the last checkpoint and
what it costs to restore. A longer interval alone can increase recovery
time. Keep a tested replay limit and the conditional HEAD publication
that gates visibility.

## Reproduce

Use a fresh Linux x64 directory on disk with space for multiple full
snapshots, the [preview.6 tarball](../../npm/README.md), Node 22.19+,
npm, Python 3.11+, Rust 1.96+, a current Go toolchain, pkg-config,
SQLite development headers, curl with SigV4 support and taskset.
Copy this directory and the sibling cluster directory. Run from a disposable copy of this
directory. The Worker build may also run on macOS with the combined
package. Copy the resulting ramdb-linux-x64 directory to the Linux host.

```sh
cp ../cluster/{run.py,bench.go,build.mjs,wrangler.json,stock.capnp} .
npm init -y
npm install --ignore-scripts wrangler@4.176.0 ./ramdb-workerd-0.1.0-preview.6.tgz
node build.mjs
GOBIN="$PWD" go install github.com/minio/minio@v0.0.0-20250907161309-07c3a429bfed
go build -o bench bench.go
go build -o load load.go
go build -o offers-client offers.go
cargo build --locked --release --bins
ulimit -Sn 65536
python3 trial.py 2097152 256 90 stock ramdb >small.jsonl
python3 trial.py 2097152 1024 90 ramdb stock >large.jsonl
python3 put.py >put.jsonl
export TMPDIR="$PWD"
python3 offers.py sqlite ramdb ramdb sqlite >offers.jsonl
for size in 1024 256; do
  for width in 4096 256; do
    f=test-$size-$width
    python3 native.py 2097152 "$size" "$width" ramdb sqlite deferred >"$f.csv" 2>"$f.txt"
  done
done
WARM_READS_ONLY=1 python3 native.py 2097152 1024 256 sqlite ramdb >warm.csv 2>warm.txt
```

Run `python3 summary.py` to check and summarize [the saved trials](data/).
To check new runs, replace the files in the disposable copy's data directory.
From the repository root run `cargo test --test commands` for the
programming example.

We used hog1, an AMD EPYC 9554 with 64 cores. MinIO ran on CPUs 0–7,
the Worker deployment on 8–15, the HTTP meter on 16–23 and clients on
24–31. The bucket and Worker used the same local NVMe. Native runs used
CPUs 40–47, HTTP clients on 48–55 and a separate disk array for TMPDIR.
The two suites overlapped in time and shared host memory bandwidth.
The Worker trials used a local S3-compatible server. No public cloud was involved.
The fixture and quote server originally used the default release panic
strategy. The final benchmark manifest aborts on a panic so a failed
native reader cannot strand other lanes at a barrier.
