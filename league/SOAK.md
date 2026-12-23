# Matchday with automatic disk snapshots

Can a busy league keep restart time short without slowing down a score
submission? The [typed store](../ops/README.md#automatic-disk-snapshots)
now asks RamDB when to snapshot. Matchday didn't change any application
code. The baseline is [28e9895](https://github.com/vmunix/ramdb-workerd/tree/28e9895/league)
with 128 MiB WAL segments and no snapshots. The new policy uses 16 MiB
segments and automatic snapshots. This comparison measures both changes
together.

## Results

**Keep automatic snapshots on for the default store.** After 4.19
million matches, average restart fell from 823 to 31 ms. Both scheduled
runs saw 20 snapshots. The largest sampled WAL was about 80 MiB.
Mean throughput changed from 145,437 to 145,760 HTTP requests/s.
Across these two pairs we saw no consistent write p99 penalty.

| Run in order | HTTP/s | Write p99 (µs) | Read p99 (µs) | WAL peak / end (MiB) | Restart (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Baseline | 145,906 | 896 | 618 | 1,306 / 1,306 | 815 |
| Automatic | 146,427 | 881 | 608 | 80 / 41 | 32 |
| Automatic | 145,094 | 901 | 614 | 80 / 39 | 30 |
| Baseline | 144,967 | 901 | 619 | 1,306 / 1,306 | 831 |

In run order, 142, 138, 32 and 96 writes took more than 5 ms. The
slowest writes took 59.3, 19.4, 16.3 and 17.0 ms. We did not trace
the cause of those pauses.

We also stopped three shorter runs at different points after the
first snapshot. With 3.1, 30.1 and 57.1 MiB of WAL on disk, restart
took 9, 29 and 49 ms. A partially covered file can stay on disk, so
total WAL size can exceed the bytes replayed.

**These limits depend on the workload.** Matchday overwrites a
small set of keys. Its final snapshots were only 156 KiB. A larger
live set raises the snapshot threshold and takes longer to copy and
load. WAL can grow while a snapshot runs or if cleanup fails. We saw
no reason to change the engine for this workload.

## Kill during snapshot creation

[Three separate trials](data/cuts.jsonl) used write-only traffic and
32,768 receipts per pitch to make the first snapshot take longer.
The [test](interrupt.py) waited for a nonempty staging file and read a
committed table newer than the snapshot cutoff before sending SIGKILL.
All three restarts removed the partial file. Each recovered the observed
pitch positions or later ones. Adding the intervening fixtures to the
last observed table reproduced the recovered standings exactly. This
checks a committed prefix. The [smaller HTTP test](verify.py) separately
tracks individual acknowledgements across a live kill.

## What we measured

We ran two pairs in opposite order on hog1 (AMD EPYC 9554, Linux,
local NVMe, Rust 1.100.1, Go 1.27.4, RamDB 0.3.2). Each trial used
a fresh database, 32 pitches and 32 receipts per pitch. Each pitch
submitted 131,072 scores and read the full table three times after
each one. That's 4,194,304 matches and 16,777,216 HTTP requests per
trial. The server used CPUs 8–15 and the client used CPUs 24–31.

The [client](bench.go) measures loopback HTTP latency through the last
response byte. It waits for each response before sending another request
on that connection. A long stall also slows arrivals, so these numbers
can understate queueing with a fixed arrival rate. We include the slowest
write and the count above 5 ms to make rare stalls visible.

The [driver](soak.py) samples WAL file sizes and published snapshot
filenames about every 100 ms. The [raw rows](data/soak.jsonl) include
windows of 100 samples. Each triple gives elapsed seconds, the largest
sampled WAL size in bytes and the last sampled snapshot LSN. The sampler
can miss short peaks. It includes the final audit outside timed traffic.

Each read checks the totals and the pitch's latest match. After load,
the client checks every club's sequence of games and reconstructs the
table from the fixtures. We kill the server with SIGKILL and time a
fresh process from launch until it prints its listening URL after open.
We check that an expired result stays expired, retry a retained result
and verify the entire table again. The OS cache stays warm. This tests
local process restart after acknowledged writes. It doesn't simulate
power loss, a cold machine or bucket recovery.

For the four long runs we sampled final file sizes immediately before
the kill. The current driver samples them after exit to avoid a race
with file deletion. The three shorter probes use this driver, which
also compares the retained reply before and after restart and samples
the process memory high-water mark.

## Reproduce

From this directory on Linux with Python 3.11+, Rust, Go and taskset,
build the two release binaries in separate directories. Use an unused
path for the baseline and two disjoint sets of CPUs.

The three short counts are specific to hog1. Commit groups vary by
machine, which changes the WAL bytes per match. If a short probe
reports no snapshot and stderr shows no snapshot error, increase the
number of matches per pitch until you see the first snapshot.

```sh
base=$(mktemp -d)
git -C .. archive 28e9895 ops league | tar -x -C "$base"
cargo build --release --locked --manifest-path "$base/league/Cargo.toml"
cargo build --release --locked
go build -o client bench.go
export CLIENT_CPUS=24-31
old="$base/league/target/release/live-league"
new=target/release/live-league
for exe in "$old" "$new" "$new" "$old"; do
  if [ "$exe" = "$old" ]; then
    taskset -c 8-15 python3 -B soak.py "$exe" 131072 --baseline
  else
    taskset -c 8-15 python3 -B soak.py "$exe" 131072
  fi
done
for n in 7040 9856 12672; do
  taskset -c 8-15 python3 -B soak.py "$new" "$n"
done
for i in 1 2 3; do
  taskset -c 8-15 python3 -B interrupt.py
done
```

Each invocation prints one JSON row and removes its temporary database.
Remove the temporary baseline build directory when done.
