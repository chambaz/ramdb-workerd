# Does the launcher need to relay HTTP?

Keep the TCP relay by default. It works with a normal proxy, reserves
the port before claiming the bucket and caps upstream connections.
If the proxy runs under the same Linux account and shares /tmp, it can
[connect to workerd directly](../../npm/RUN.md#linux-reverse-proxy).
That removes the launcher's per-request CPU cost. It didn't make
bucket-backed requests faster here.

## Results

One Linux host, HTTP/1.1 keep-alive, same Kudos Worker, local MinIO.
The client connects over TCP to a Go reverse proxy. The proxy connects
to the launcher over loopback TCP or directly to workerd over Unix.
Each cell shows TCP relay → direct. Throughput and latency are medians
of six trial rates and percentiles. CPU is the total launcher CPU time
divided by the total measured time including warmup across the six trials.

| Route | Clients | Requests/s | p50 ms | p99 ms | Launcher cores |
| --- | ---: | ---: | ---: | ---: | ---: |
| Invalid ID, no storage | 1 | 2,795 → 3,227 | 0.345 → 0.297 | 0.560 → 0.496 | 0.11 → 0.00 |
| Invalid ID, no storage | 32 | 35,029 → 33,244 | 0.791 → 0.836 | 5.75 → 5.87 | 0.44 → 0.00 |
| Local SQLite increment | 16 | 5,092 → 5,079 | 3.00 → 3.02 | 3.69 → 3.81 | 0.14 → 0.00 |
| Fenced STORE read | 32 | 11,575 → 11,428 | 2.55 → 2.59 | 4.40 → 4.88 | 0.33 → 0.00 |
| Bucket STORE increment | 32 | 1,556 → 1,552 | 19.71 → 19.62 | 33.18 → 40.20 | 0.05 → 0.00 |

A third variant kept the byte relay and used Unix on both sides of it.
With one client and no storage, p50 went from 345 µs over TCP to 331 µs
through that Unix relay and 297 µs direct. At 32 clients the Unix relay
served 35,187 requests/s. Removing it reduced throughput in all six
blocks versus TCP on that route. This benchmark doesn't explain why.

Without a proxy, direct access cut single-client p50 from 172 to 100 µs
on the same HTTP 400 route. At 32 clients throughput fell from 38,964 to
34,519 requests/s. STORE reads went from 12,614 to 12,584 requests/s
and writes from 1,930 to 1,771. Writes varied substantially between
blocks. Through the proxy, direct write p99 was higher in five of six
blocks, and read p99 more than tripled in two. These short trials don't
establish a tail latency bound. No TLS, WAN, real S3 or Cloudflare edge
was involved. The saved launcher time isn't a measurement of total host CPU.

## What changes at startup

The packaged workerd rejected a bound but non-listening TCP descriptor
passed with `-S`. Passing a listening one would let workerd serve HTTP
before the bucket claim. In direct mode workerd still starts on a
private socket. The launcher reserves a fresh 0700 directory before
the claim. Only after workerd reports listening and objectd reports
activation does the launcher create the public-facing socket link there.
Until then the proxy gets ENOENT. Only trusted processes should run as
the service user. The proxy must cap and drain its own connections.

Run `npm run test:build` on Linux with the package installed by the test.
It holds a claim, checks that neither the SQLite nor STORE route is
reachable at the advertised socket, then checks takeover on an existing
HTTP connection. The test Worker maps stale STORE failures to 503.
SQLite remains local. Killing the launcher also kills its two children
in direct mode. A fresh endpoint recovers the acknowledged write.
The test uses a conditional-write fixture. It doesn't simulate power loss.

## Reproduce

The December 22, 2026 run used a release build of the preview on
[8f609ee](https://github.com/vmunix/ramdb-workerd/tree/8f609ee101d959e6ea5806a005c1e5a2e5c4c6c9)
on an AMD EPYC 9554 (64 cores, 128 threads) with local NVMe.
The timed runs used the same preview.4 objectd, Worker and stock workerd
1.20261216.1 with the prototype launcher. Before the no-proxy run we
fixed startup control-channel cleanup and directory collision handling.
Neither runs in the request loop. A separate smoke run used the rebuilt
preview.5 package.

On Linux x64 with the repository prerequisites, Python 3, Go 1.21+,
curl and taskset, use a **disposable copy** of this tree. Supply a
MinIO server binary at ./minio. We used the build from commit
07c3a429bfed. The control generator edits Cargo.toml in this copy.

```sh
npm ci
npm run pack:worker
(
  cd benchmarks/relay/kudos
  npm init -y
  npm install --ignore-scripts wrangler@4.176.0 ../../../dist/ramdb-workerd-0.1.0-preview.5.tgz
  npx ramdb-workerd build --target linux-x64
)
tar xzf benchmarks/relay/kudos/ramdb-linux-x64.tar.gz
python3 benchmarks/relay/control.py --scratch
cargo build --release --locked --features launcher --bin relay-unix
cp target/release/relay-unix ramdb-linux-x64/
go build -o load benchmarks/relay/load.go
python3 benchmarks/relay/bench.py 2s 6 > proxy.jsonl
python3 benchmarks/relay/bench.py 1.25s 6 --plain > plain.jsonl
python3 benchmarks/relay/summary.py proxy.jsonl plain.jsonl
```

The harness pins MinIO to CPUs 0–7, the app to 8–15, proxy to 16–23
and clients to 24–31. It uses a new state directory and bucket prefix
per trial and runs all six orders of the three variants. A MinIO
conditional-write probe during initialization returned IncompleteMessage
with pooled connections in two setup attempts. Only init and status set
`AWS_POOL_MAX_IDLE_PER_HOST=0`. The measured owner uses its defaults.

Each closed-loop client sends one request at a time. Each increment
client uses a separate key and checks every returned count. All readers
check the seeded value. Latency includes request construction through
reading the response body. Throughput excludes 350 ms of warmup per
route and includes final drain. Launcher cores use /proc CPU ticks over
warmup plus measured time, rounded to two decimals. The two runs are
separate experiments. Run the summary script on the checked-in
[proxy](proxy.jsonl) and [no-proxy](plain.jsonl) rows to see paired deltas.
