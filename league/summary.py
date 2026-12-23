"""Check the eight trials and print mean rates, sizes and per-trial tail latency."""

import json
import sys
from pathlib import Path
from statistics import mean


def summarize(path):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    if len(rows) != 8 or len({row["per_pitch"] for row in rows}) != 1:
        raise ValueError("expected two passes over the same workload")
    count = rows[0]["per_pitch"]
    if count <= 32:
        raise ValueError("run more than 32 matches per pitch")
    print("reads keep matches/s requests/s RSS_MiB WAL_MiB restart_ms write_p99_us read_p99_us")
    for reads in (0, 3):
        for keep in (32, count):
            pair = [r for r in rows if r["keep"] == keep and r["reads_per_match"] == reads]
            if sorted(r["trial"] for r in pair) != [1, 2]:
                raise ValueError("incomplete trials")
            for row in pair:
                if (
                    row["write"]["count"] != 32 * count
                    or row.get("read", {}).get("count", 0) != 32 * count * reads
                ):
                    raise ValueError("wrong request count")
                for field, n in [
                    ("matches_s", 32 * count),
                    ("requests_s", 32 * count * (1 + reads)),
                ]:
                    if abs(row[field] * row["seconds"] - n) > 0.01:
                        raise ValueError("inconsistent rate")

            def average(field, divisor=1, pair=pair):
                return mean(r[field] for r in pair) / divisor

            def tails(kind, pair=pair):
                return "/".join(str(r[kind]["p99_us"]) for r in pair)

            print(
                reads,
                keep,
                round(average("matches_s")),
                round(average("requests_s")),
                round(average("rss_kib", 1024), 1),
                round(average("wal_bytes", 1024**2), 1),
                round(average("restart_ms")),
                tails("write"),
                tails("read") if reads else "-",
            )


if __name__ == "__main__":
    summarize(Path(sys.argv[1] if len(sys.argv) > 1 else "data/hog1.jsonl"))
