"""Check a complete pair of runs and print means and individual write p99s."""
import json
from pathlib import Path
from statistics import mean
import sys


def summarize(path):
    rows = {}
    for line in path.read_text().splitlines():
        row = json.loads(line)
        key = row["mode"], row["phase"], row["fold"], row["trial"]
        if key in rows:
            raise ValueError(f"duplicate {key}")
        reads = row.get("read", {}).get("count", 0)
        writes = row.get("write", {}).get("count", 0)
        if abs(row["seconds"] * row["rps"] - reads - writes) > 0.01:
            raise ValueError(f"counts disagree with throughput for {key}")
        if row["phase"] == "batch" and (writes != 10240 or reads):
            raise ValueError(f"wrong batch size for {key}")
        rows[key] = row

    def pair(mode, phase, fold=True):
        return [rows.pop((mode, phase, fold, trial)) for trial in (1, 2)]

    def rate(trials):
        return mean(t["rps"] for t in trials)

    print("mode,128/s,1024/s,mixed/s,write_p99_ms_1,write_p99_ms_2,merged_cmd/s,direct_cmd/s")
    for mode in ["native", "sqlite", "worker", "worker-sqlite", "stock"]:
        mixed = pair(mode, "mixed")
        rates = [rate(pair(mode, "128")), rate(pair(mode, "1024")), rate(mixed)]
        tail = [t["write"]["p99_us"] / 1000 for t in mixed]
        merged = round(127 * rate(pair(mode, "batch")))
        direct = ""
        if mode in ("native", "sqlite"):
            direct = round(127 * rate(pair(mode, "batch", False)))
        print(mode, *map(round, rates), *tail, merged, direct, sep=",")
    if rows:
        raise ValueError(f"unexpected rows {list(rows)}")


if __name__ == "__main__":
    summarize(Path(sys.argv[1] if len(sys.argv) > 1 else "data/results.jsonl"))
