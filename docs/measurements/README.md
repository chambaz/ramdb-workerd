# How much does sharing a commit save?

2026-12-22. The [published counter](https://github.com/vmunix/ramdb-workerd/tree/961b9e942860d6e395fc6da6f52bdc9cac00f85d)
uses stock workerd 1.20261216.1 and RamDB 0.3.2. We kept the Worker
binary identical and changed one argument to `start_groups` in
`runtime/src/service.rs`. The control takes one storage request per group.
The default takes up to 32 ready requests, including reads. Neither
waits to fill a group. Both use the same conditional bucket writes and
gate successful replies on publication.

| Measure | Limit 1 | Limit 32 |
| --- | ---: | ---: |
| Median time for 12 concurrent updates (100 bursts each) | 69.83 ms | 13.46 ms |
| Median time for 12 sequential updates (10 samples each) | 80.21 ms | 79.67 ms |
| Commits during 1,200 concurrent updates | 1,200 | 228 |
| Bucket GETs during those updates | 1,200 | 313 |
| Bucket PUTs during those updates | 3,660 | 684 |

The grouped bursts completed 5.2 times as fast and made 997
bucket requests compared with 4,860. A commit can need several requests.
These are group completion times, not individual latency percentiles.

## Method

We ran ten pairs, alternating which executable went first. Each run
started an empty [in-memory S3 test server](../../demo/bucket.mjs)
on loopback. The driver warmed up once, sent ten bursts and then sent
one sequential series. Each burst used Promise.all to POST once to each
of 12 different counters. Timing started just before dispatch and ended
after parsing and checking all 12 replies. Setup, the warmup, log
position probes and takeover were outside the timed interval.

We counted GETs and PUTs at the fixture, between the position probes,
and subtracted the published log positions to count commits. The client
checked every reply, took over, read all 12 counters on the replacement
and checked for a 503 from the old server. All 20 runs passed.
[Raw measurements](counter-groups.jsonl) contain times in milliseconds.

Use separate build directories for the two executables. When we reused
the control target in a later regression run, the demo correctly failed
its shared-commit check. The clean rebuild passed and matched the default
executable used here byte for byte.

One Apple M4 Max, Node 26.13.1, release builds, one client process.
This measures a particular burst pattern. It doesn't compare against
hosted Durable Objects, model wide-area latency or establish cloud pricing.
