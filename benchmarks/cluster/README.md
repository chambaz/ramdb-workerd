# Bucket-backed counters on stock workerd and RamDB

December 22, 2026. On one Linux host we ran [ramdb-workerd ff6d483](https://github.com/vmunix/ramdb-workerd/tree/ff6d4830bdd29ffa26ebe2b3cb4bc0a22f43519b)
and the experimental cluster mode in stock workerd 1.20261216.1.
Both wait for the bucket before returning a successful write.

For this app I'd put the counters in one SQLite Durable Object. It
handled twice as many local updates per second as one RamDB pool and
used fewer bucket requests. RamDB's clearest advantage was how soon
we could read after explicitly taking ownership on another process.

## What changes when stock workerd pools the keys?

We ran the same HTTP workload three ways. In the first two, the Worker
bundle is identical. The third [changes the mapping](packed.mjs) so one
stock Durable Object stores all the counters by key. This gives it the
same unit of ownership as one RamDB pool. Both give up the option to
move an individual key to a different owner.

| Measurement | Stock, one DO per key | RamDB, one pool | Stock, one DO for all keys |
| --- | ---: | ---: | ---: |
| 512 warm keys, local writes/s | 2,190 | 2,097 | 4,670 |
| Local p99, ms | 93.1 | 36.1 | 17.7 |
| Local PUTs per 1,000 writes | 1,089 | 381 | 63 |
| Same workload, +5 ms per bucket request, writes/s | 1,807 | 642 | 1,071 |
| With delay, p99, ms | 67.2 | 70.4 | 32.1 |
| Create 2,048 keys locally, writes/s | 479 | 1,817 | 3,588 |
| RSS after a second update to each key, MiB | 684 | 131 | 112 |
| Open descriptors after second update | 4,218 | 188 | 26 |

Pooling the keys made creation cheaper on stock workerd too.
It also lets SQLite batch writes across keys. With added bucket latency,
independently owned keys let stock workerd overlap more uploads. To
test an engine advantage next, hold the pool count fixed and increase
the live state and the size of each update. We tried that with
[2,097,152 records per pool](../pooled/README.md).

These are medians with 32 clients. We ran four paired warm trials and
two paired creation trials. We ran the single-DO control separately
twice. The local runs include a bucket request counter. Bypassing it in
two additional trials per layout gave 2,154 / 2,438 / 4,645 writes/s
in table order for 512 keys. The close result between the first two
reversed. The single-DO lead held.

## Warm counters

Each cell shows stock with one Durable Object per key, then RamDB.
Rates are requests/s. Latencies are medians of trial p99s in ms.
The same 32 clients ran each workload, except the single-client row.

| Workload | Local rate | Local p99 | +5 ms rate | +5 ms p99 |
| --- | ---: | ---: | ---: | ---: |
| One writer, one key | 344 / 173 | 4.5 / 7.1 | 67 / 44 | 15.5 / 24.5 |
| 32 writers, one key | 4,434 / 2,097 | 15.7 / 19.7 | 1,093 / 644 | 92.6 / 91.0 |
| 32 independent keys | 2,127 / 1,627 | 72.6 / 26.7 | 1,801 / 572 | 108.6 / 69.3 |
| 32 keys, reads only | 13,061 / 11,493 | 17.1 / 15.4 | 13,117 / 2,439 | 18.1 / 21.8 |
| 32 keys, 80% reads | 7,269 / 3,658 | 16.5 / 23.4 | 5,868 / 1,097 | 32.7 / 63.8 |
| 512 keys, round-robin writes | 2,190 / 2,097 | 93.1 / 36.1 | 1,807 / 642 | 67.2 / 70.4 |

Stock led median throughput in all 12 metered comparisons. On the local
512-key workload, RamDB reduced p99 in all four pairs. The advantage
disappeared with 5 ms added to each bucket request. A 2.5-second
closed-loop trial shows saturation behavior. It doesn't measure tail
latency at an equal offered rate. For 32 independent keys the four
local stock p99s ranged from 42.3 to 213.0 ms. RamDB ranged from
23.5 to 31.3 ms.

The bucket counters explain some of the tradeoff. With 32 independent
keys, stock issued 1,006 PUTs and 1,000 GETs per 1,000 local writes.
RamDB issued 376 PUTs and 39 GETs, but uploaded 172 bytes per update
versus 142. A single busy key reversed the PUT advantage. Stock used
63 PUTs per 1,000 updates and RamDB used 190. Both can batch requests
to one key.

A stock leader serves warm reads locally. RamDB checks bucket ownership
for every read group. At +5 ms we saw 63 bucket GETs per 1,000
read requests through RamDB and less than one through stock. The
[SDK](../../runtime/objects.ts) loads an object before sending its update.
The [owner](../../runtime/src/batch.rs) drains up to 32 queued calls into
a group and waits for publication or a fresh ownership check. A slower
bucket delays the next group too. Stock can overlap publication for
different objects. See the [workerd cluster contract](https://github.com/cloudflare/workerd/blob/12d79f4236ce9115700f348e7fb9dbd31246c6fc/site/docs-site/content/docs/guarantees.md).

## New counters and process loss

We also started fresh processes and created 2,048 counters with 32
clients, then incremented every counter a second time. This fixes the
work per system. The table uses two trials per setting.

| Metric | Stock local | RamDB local | Stock +5 ms | RamDB +5 ms |
| --- | ---: | ---: | ---: | ---: |
| First writes/s | 479 | 1,817 | 508 | 521 |
| Second writes/s | 2,667 | 2,298 | 1,485 | 563 |
| First pass PUTs per 1,000 writes | 2,716 | 384 | 2,505 | 373 |
| RSS after second pass, MiB | 684 | 131 | 687 | 132 |
| Open descriptors after second pass | 4,218 | 188 | 4,268 | 178 |

Stock opens a SQLite database per object. The default soft limit of
1,024 descriptors caused errors while populating 512 objects in the
smoke test. We raised it to 65,536 for both systems. RSS sums the app
processes and excludes the bucket and client. Shared pages can count
twice. These are point samples, not peak or per-object memory costs.

We killed the app process group with SIGKILL after all second-pass
writes completed. The bucket stayed up. We then read one key and
checked all 2,048 counts at concurrency 32. All eight recoveries
returned 2 for every key and acknowledged a subsequent increment to 3.

| Time from kill | Stock local | RamDB local | Stock +5 ms | RamDB +5 ms |
| --- | ---: | ---: | ---: | ---: |
| First verified read | 18.70–19.58 s | 62–65 ms | 17.38–17.70 s | 114–400 ms |
| Through the last verification read | 21.62–22.35 s | 330–377 ms | 21.61–21.77 s | 1.08–1.37 s |

In two more local trials we killed the owner of the single SQLite DO.
The peer took 18.88–19.04 s to return the first correct count and
19.09–19.30 s through the full audit. Both passed the same checks.

These measure different recovery contracts.

- Stock had a second process already running. We read through it while
  the original leader was alive. After the kill, it automatically took
  ownership on demand after lease expiry. We probed the first key every
  100 ms after a failed request. The peer closed 150–187 probe connections
  without a reply per trial. The wait reflects the remaining lease.
  A planned SIGTERM handoff is a different path.
- RamDB started a fresh process and restored the entire pool from the
  bucket using the exact position recorded before the kill. This measures
  recovery once authorized. It excludes failure detection, finding and
  confirming the position, human approval, transferring code and switching
  ingress. The time to check all keys includes client and read work.
  The final write is outside the timer.

This is process loss on one machine after a drained workload. It does
not test writes in flight, disk loss, geographic failure or peer partitions.
The uniform counts check for missing and stale updates. They would not
detect a swap of equal values.

## Method and reproduction

Use a disposable directory on Linux x64. The trial used an AMD EPYC
9554 with local NVMe, HTTP/1.1 keep-alive and a loopback MinIO process.
Go 1.27.4 built MinIO at commit 07c3a429bfed. No public endpoints or
cloud services were involved. Use Node 22.19+, Python 3.11+, a current
Go toolchain, taskset and the [npm preview](../../npm/README.md) with
Linux x64 binaries. Put the preview tarball and these files in a fresh
test directory.

```sh
GOBIN="$PWD" go install github.com/minio/minio@v0.0.0-20250907161309-07c3a429bfed
npm init -y
npm install --ignore-scripts wrangler@4.176.0 ./ramdb-workerd-0.1.0-preview.6.tgz
node build.mjs
node packed.mjs
go build -o bench bench.go
ulimit -Sn 65536
python3 run.py 2500 4 0 5 >warm.jsonl
python3 recovery.py 2048 2 0 5 >fixed.jsonl
python3 run.py 2500 2 direct >bypass.jsonl
python3 recovery.py 2048 2 packed 0 5 >pooled.jsonl
python3 direct_pool.py >single-direct.jsonl
python3 recovery.py 2048 2 peer 0 >single-recovery.jsonl
python3 summary.py warm.jsonl fixed.jsonl bypass.jsonl pooled.jsonl single-direct.jsonl single-recovery.jsonl
```

[The Worker](app.ts) implements POST to increment and GET to read.
[The build](build.mjs) checks that the stock module appears byte for byte
inside the RamDB release. Only the binding and storage path change.
Stock uses synchronous SQLite-backed KV in a Durable Object and
`--experimental --cluster-addr`. RamDB uses the shipped TCP relay,
stock workerd, the TypeScript SDK and objectd. We compare what an app
ships, including that relay. No runtime or database source was changed.

The scripts pin MinIO to CPUs 0–7, the app to 8–15, the metering proxy
to 16–23 and the client to 24–31. The proxy counts bucket HTTP attempts
and optionally waits 5 ms before forwarding each one. GET includes
listing. Bytes count positive request Content-Length values. These
windows include background work, including compaction from earlier
phases. They exclude seeding, can miss cleanup that runs later and
are not a bill. Only the RamDB init and status commands disable pooled
idle connections. The data path uses defaults.

Each warm trial gets a fresh prefix and state directory, then runs the
six phases in table order. We reverse system order each block. The keys
are distinct per phase and each gets one initial increment. Clients
issue one request at a time with no think time. The timer starts after
seeding and includes final drain. We check replies and read back all
counts after every phase. For the shared key we sort the replies and
check the entire sequence. Mixed traffic writes once per five requests
per client. Its p99 combines reads and writes. The throughput trials have
one active instance. The second stock instance joins only for recovery.

## Trial data

- [Paired warm trials](results.jsonl) and [fixed work with recovery](cold.jsonl)
- [Single-DO control](packed.jsonl) and [separate peer recovery trials](peer.jsonl)
- Direct to MinIO for the [paired layouts](direct.jsonl) and [single DO](unmetered.jsonl)

The two peer trials include their own setup passes. We used those trials
only for recovery. Two short peer smoke tests shared the host and disk
during the primary run. The harness now sends SIGTERM to the launcher
after normal trials so it can remove its sockets. The recovery trials
still use SIGKILL.
