# Matchday

A result changes two clubs' standings. A fan refreshing the table
should never see one club get a win while the other still has a game
left to play. A scorekeeper who loses the reply should be able to
send the score again without awarding points twice.

This local Rust app uses the [default typed JSON store](../ops/README.md).
It has 16 clubs, 32 independent scorekeepers and a browser UI. There
is no SQL schema, storage adapter or separate server to install.

## Run it

From the repository root on macOS or Linux, use Rust 1.96 or newer.

```sh
cd league
cargo run --release --locked
```

Open [localhost](http://127.0.0.1:8787) in two tabs.

1. **Post score** in one tab. The other polls every 1.5 seconds.
   Both rows change together. The footer checks that wins equal losses,
   goals scored equal goals conceded and each match has two appearances.
2. **Replay** the result. The reply includes the original points and
   games played for each club. No new points appear.
3. **Play 8 matches in parallel**. Each pitch reports independently.
   Replay the manual result again. Its receipt still shows the points
   at the time of the match.
4. Use the button under the receipt to play enough matches on that
   pitch to replace the old receipt. **Replay** now reports expiry.
   The match still counts exactly once.

Stop with Ctrl-C. Restart in the same directory to keep the season.
Reload after each restart. An open tab uses a URL specific to that
server process so it cannot post to a different season on the same
port. The UI keeps the last manual request in the open tab. After a lost
reply, use Replay before entering a new result. A real scorekeeper
would persist each outgoing report and its ID across reloads.

![The standings and the replayed score of a completed match](matchday.png)

## What the application owns

The [rules](src/model.rs) check that the clubs are distinct and valid.
Then they build two unconditional edits with the goals reversed. One
match number identifies the entire ordered pair. A win earns three
points and a draw earns one. The [server](src/main.rs) submits both
edits to one local writer.

```rust
let report = scores.append(pitch, number, edits).await?;
let snapshot = scores.snapshot()?;
let home = snapshot.get(home_id);
let away = snapshot.get(away_id);
let latest = snapshot.latest(pitch);
```

Check the report before treating the result as accepted. Only
`Report::Reply` confirms the decisions. The snapshot can include later
matches, but every club and pitch number in it comes from one commit.
Drop it promptly. The feed doesn't roll back one decision because
another returned `Keep`. That's why the app checks the entire fixture
first and both team operations always return `Set`.

The UI labels pitches 1–32. The HTTP API numbers pitches 0–31 and
clubs 0–15. On a fresh season try this twice.

```sh
curl -H 'Content-Type: application/json' http://127.0.0.1:8787/api/result \
  -d '{"pitch":0,"number":1,"home":0,"away":1,"goals":[2,1]}'
curl http://127.0.0.1:8787/api/table
```

Each pitch starts at match 1. Give each pitch one authority to assign
numbers. A duplicate within the last 32 reports returns the same reply.
A different score under a retained number or a gap returns HTTP 409.
An expired number returns 410, even if the caller changed the score.
Don't issue a fresh number for an uncertain result.

The optional arguments are a season directory, port and receipts per
pitch. For example, `cargo run --release --locked -- .season 8787 32`
uses the defaults. Changing the window requires a fresh directory.
This is a trusted loopback demo without authentication or replication.

## Measurements

With [automatic snapshots](SOAK.md), Matchday restarted in 31 ms on
average after 4.19 million matches, down from 823 ms. Sampled WAL
peaked at 80 MiB. Write p99 stayed around 0.9 ms on hog1. The OS
cache was warm and the live data fit in a 156 KiB snapshot.

With [millions of retained receipts](LARGE.md), automatic snapshots
still shortened restart and limited WAL growth. At 7.08 million live
receipts the full-run write p99 was 0.91 ms, but the slowest
writes during a snapshot took 1.48 seconds.

### Receipt retention before automatic snapshots

On hog1, keeping 32 receipts per pitch reduced server memory at the
end of the mixed run from **243.1 to 25.6 MiB**. Throughput changed by
less than 1%. Each trial posted 1,048,576 matches. The large window
kept every receipt in the trial. Both paths use the same feed.

| Reads per match | Receipts per pitch | Matches/s | HTTP requests/s | End RSS (MiB) | WAL (MiB) | Restart (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 32 | 102,760 | 102,760 | 25.8 | 266.1 | 160 |
| 0 | 32,768 | 99,876 | 99,876 | 243.2 | 266.2 | 192 |
| 3 | 32 | 36,257 | 145,029 | 25.6 | 319.6 | 229 |
| 3 | 32,768 | 36,554 | 146,217 | 243.1 | 318.5 | 262 |

With three full table reads after each match, write p99 was 0.913
and 0.902 ms for the small window, 0.902 and 0.878 ms for the large
one. Read p99 stayed between 0.618 and 0.632 ms. The figures above
are means of two runs in opposite order. RSS was sampled after the
client exited. It isn't a peak or a long-run memory bound.

The small window caps live receipts at 1,024. Each overwrite still
goes through the WAL. In this earlier test the store kept all WAL
files. The [current store](../ops/README.md#automatic-disk-snapshots)
schedules snapshots so RamDB can remove covered files.

### Reproduce

Use [28e9895](https://github.com/vmunix/ramdb-workerd/tree/28e9895/league)
to reproduce the receipt comparison. Run from its league directory on
Linux with Python 3.11+, Go, taskset and two disjoint CPU sets. Use
normal Python assertions.

```sh
python3 -B verify.py
go build -o client bench.go
CLIENT_CPUS=24-31 taskset -c 8-15 python3 -B benchmark.py > new.jsonl
python3 summary.py new.jsonl
```

[The client](bench.go) warms 32 loopback connections, then starts one
closed-loop client per pitch. Each submits 32,768 numbered results.
Timing includes client work and response checks. It excludes startup
and the final audit. Latency runs from HTTP request to body read. Each
read checks league totals and the client's position. The audit checks
that each team played games 1 through N exactly once in the replies
and reconstructs all final totals from the fixtures.

[The driver](benchmark.py) uses a fresh database for each trial. After
the audit it kills the server, restarts it with the same settings and
checks all totals again. Restart measures process launch to the URL
printed after open. The OS cache stays warm. [The separate HTTP test](verify.py)
kills the process during traffic and checks each recovered pitch against
its acknowledged prefix. Neither test simulates power loss.

We used hog1, an AMD EPYC 9554, eight server cores, local NVMe, Rust
1.100.1, Go 1.27.4 and RamDB 0.3.2. Run `python3 summary.py` to
check the [saved data](data/hog1.jsonl).
