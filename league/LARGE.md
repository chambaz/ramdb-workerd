# Matchday with millions of live receipts

The [first soak](SOAK.md) wrote a lot of data, but the live snapshot
was only 156 KiB. Here we keep 1,769,472 or 7,077,888 real receipts
in memory. The app still updates two clubs per score. Each additional
match replaces a receipt, so the number of live keys stays fixed.

## Results

Keep automatic snapshots enabled. They limited WAL growth and
shortened restart in both trials. Budget for occasional slow scores.
The full-run write p99 was near 0.9 ms in every case, but at least seven
writes took about 1.48 seconds in the largest scheduled run.

| Live receipts | New snapshots | WAL peak / end (MiB) | Final snapshot (MiB) | Restart (ms) | HTTP/s | Write / read p99 (µs) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,769,472 | 4 | 263 / 19 | 259 | 133 | 138,236 | 915 / 624 |
| 1,769,472 | Off | 970 / 970 | 175 | 845 | 143,089 | 898 / 617 |
| 7,077,888 | Off | 3,329 / 3,329 | 667 | 2,824 | 142,150 | 909 / 617 |
| 7,077,888 | 3 | 1,062 / 612 | 1,062 | 1,067 | 138,868 | 906 / 617 |

Each row is one run, in execution order. The smaller pair added
2,621,440 matches per run in 73–76 seconds. The larger pair added
8,388,608 in 236–242 seconds. Throughput with snapshots was
3.4% and 2.3% lower respectively. Peak server RSS was about
455 MiB and 1.61 GiB per size with either policy. See the
[seeds](data/large-seeds.jsonl) and [mixed trials](data/large.jsonl).

The larger scheduled run reached its third new snapshot at 190 s.
WAL fell from about 1 GiB to under 250 MiB in the next ten-second
window and then grew to 612 MiB. At the end, the control still had
its initial 667 MiB snapshot and needed to replay much more WAL.
These restart times are single samples at those positions in the
cycle. The observed WAL peaks are not storage quotas.

### What the p99 misses

| Live receipts | Scheduling | Writes over 5 ms | Write p99.99 (ms) | Slowest write (ms) |
| ---: | --- | ---: | ---: | ---: |
| 1,769,472 | On | 332 | 42.13 | 701 |
| 1,769,472 | Off | 161 | 2.43 | 552 |
| 7,077,888 | Off | 608 | 3.71 | 541 |
| 7,077,888 | On | 584 | 3.66 | 1,479 |

For the smaller run, 256 of 20,870 writes started during a detected
snapshot copy took over 5 ms (1.23%). The corresponding number for
the larger run was 443 of 63,835 (0.69%). That crosses the 1% cutoff
and makes the p99 for those requests swing from **181.46 ms to
2.09 ms**. The larger run still had the longest pause. Read p99
during detected copies was 0.78 and 1.37 ms respectively. A single
slow commit can delay a group of up to 32 scores, so these events
cluster. Both controls also saw pauses. Initial seed writeback can
overlap the main runs. We can't attribute each outlier to a snapshot.

## How to read the results

We used [bcbf27a](https://github.com/vmunix/ramdb-workerd/tree/bcbf27a/league)
on hog1 with RamDB 0.3.2, Rust 1.100.1 and Go 1.27.4. This is local
Linux storage on ext4 and a Micron 7450 NVMe drive. Server CPUs 8–15
and client CPUs 24–31 are on the same AMD EPYC 9554 machine.

- Fill each database through the HTTP API first. Start each trial on
  a separate copy of the stopped database. Both variants recover the
  same snapshot and WAL and use 16 MiB segments. The control skips
  scheduling **new** snapshots. Both sync before replying.
- Run 32 closed-loop clients. In the mixed workload each posts one
  result and reads the full table three times. HTTP latency includes reading
  the response body. The load generator waits for replies, so a pause slows new
  arrivals. Expect different tails under a fixed arrival rate.
- Sample WAL file sizes every 50 ms. Record the maximum per ten seconds
  and overall, including the initial and final client audits. Poll for a
  snapshot staging file every 10 ms from the client. The copy figures
  classify requests by start time. They can miss requests already in
  flight, short transitions and cleanup after rename.
- Check every returned game number and reconstruct all standings from
  the fixtures, including the initial state. Kill the idle server with
  SIGKILL. Time a fresh process until it prints its listening address
  after open. The OS cache stays warm. Check final standings, all 32
  cursors, receipt expiry and a sample of retained replies after restart.
  The first three trials sampled pitch zero's oldest and newest
  retained results. The fourth and diagnostic trials sampled three
  positions on all 32 pitches. This doesn't check every stored
  receipt, power loss or bucket recovery.

The seed snapshots were taken during growth, so the first new snapshot
can be due soon after open. RamDB schedules by uncovered WAL bytes,
using the larger of 64 MiB and the last snapshot size as its target.
Retained WAL includes partially covered segments and writes during
the copy. Restart depends on where the trial stops in that cycle.

## Diagnostic runs

Separate builds turn on RamDB's existing sync timings. The server logs
each changed group taking at least 5 ms from the start of writer
execution through commit. That excludes admission, queueing, logging
and reply delivery. The snapshot flag is sampled after that commit.
For these runs we also sync each copied seed file before opening it,
to keep copy writeback out of the measurement. The main runs used
the ordinary file copy on both sides.

The smaller diagnostic pair repeats the mixed workload for a shorter
interval. The larger pair uses write-only traffic to put more pressure
on the WAL. Compare within each pair. The workload, group sizes and
instrumentation affect the numbers.

[Profile rows and slow groups](data/large-profiles.jsonl) show where
the writer spent its time. Each pair used the same seed as above.

| Receipts | Traffic | New snapshots | Scores/s | Write p99 (µs) | Max write (ms) | Slow groups |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1,769,472 | Mixed | Off | 35,893 | 902 | 30 | 3 |
| 1,769,472 | Mixed | 2 | 33,891 | 924 | 788 | 7 |
| 7,077,888 | Writes only | 2 | 88,619 | 661 | 1,088 | 17 |
| 7,077,888 | Writes only | Off | 98,358 | 649 | 8 | 1 |

Of 24 slow groups with scheduling on, 22 still had a snapshot running
at return. All 22 committed after the corresponding snapshot cutoff,
so none launched that snapshot. Together they took 6,779 ms. The WAL
file's `fdatasync` accounted for 6,771 ms (99.87%). Vectored writes
took about 1 ms and other time inside WAL sync about 2 ms. The flag
also covers cleanup and can miss a snapshot that finished during a
slow commit. The timings locate the wait in these groups. They don't
identify which kernel or device behavior caused it.

## What to try next

On a shared disk, a background snapshot can still interfere with the
WAL. Test pacing Linux snapshot writes in small increments, starting
with 4 MiB, and measure both the longest WAL sync and total snapshot
time. Keep the final file sync, rename and directory sync. RamDB owns
the native snapshot writer, so this would be an engine experiment.
This benchmark leaves RamDB unchanged.

## Reproduce

Use Bash on Linux with Python 3.11+, Go, Rust and taskset. From this directory
choose a fresh seed path on the same filesystem as the working directory.
The driver copies each seed into a temporary directory here. Keep the
seeds offline. Allow extra disk space for the copies, snapshots and WAL.
The automatic runs require at least two new snapshots. If you see fewer
on another machine, check stderr for errors and increase the count on
both sides of the pair.

```sh
set -eu
go build -o client bench.go
python3 -B variants.py
export CLIENT_CPUS=24-31
seeds=$(mktemp -d ./seeds.XXXXXXXX)
run() {
  taskset -c 8-15 python3 -B large.py "$1" "$seeds/$2" "$2" "${@:3}"
}
run seed 55296
run seed 221184
run auto 55296 --count 81920
run control 55296 --count 81920
run control 221184 --count 262144
run auto 221184 --count 262144

python3 -B variants.py --profile
run control 55296 --count 49152 --profile
run auto 55296 --count 49152 --profile
run auto 221184 --count 147456 --reads 0 --profile
run control 221184 --count 147456 --reads 0 --profile
```

[variants.py](variants.py) builds temporary copies of the typed
store and app. It writes release binaries to `target/release/`.
[large.py](large.py) prints one JSON record per trial. For the
diagnostic builds, slow groups go to stderr. The saved profiles
include these JSON records in each trial's `slow_groups` array.
Delete the seed directory after the runs. No application or RamDB
changes are needed.
