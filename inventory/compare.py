"""Validate paired.py output and compare rates. Latencies are milliseconds."""

import json
import sys
from pathlib import Path
from statistics import mean


def compare(path):
    trials = {}
    for line in path.read_text().splitlines():
        row = json.loads(line)
        key = row["mode"], row["phase"], row["variant"], row["trial"]
        if key in trials:
            raise ValueError(f"duplicate {key}")
        n = sum(row.get(op, {}).get("count", 0) for op in ["read", "write"])
        if abs(n - row["seconds"] * row["rps"]) > 0.01:
            raise ValueError(f"inconsistent request count for {key}")
        if row["phase"] == "batch" and row["write"]["count"] != 10240:
            raise ValueError(f"wrong batch count for {key}")
        trials[key] = row

    print("mode,phase,original_per_s,typed_per_s,delta,original_p99_ms,typed_p99_ms")
    for mode in ["native", "sqlite", "worker"]:
        for phase in ["128", "1024", "mixed", "batch"]:
            rates, tails = [], []
            for variant in ["original", "typed"]:
                rows = [trials.pop((mode, phase, variant, i)) for i in (1, 2)]
                rates.append(mean(r["rps"] for r in rows) * (127 if phase == "batch" else 1))
                side = "write" if phase in ("mixed", "batch") else "read"
                tails.append("/".join(str(r[side]["p99_us"] / 1000) for r in rows))
            delta = rates[1] / rates[0] - 1
            print(mode, phase, *map(round, rates), f"{delta:+.1%}", *tails, sep=",")
    if trials:
        raise ValueError(f"extra data {list(trials)}")


if __name__ == "__main__":
    compare(Path(sys.argv[1] if len(sys.argv) > 1 else "data/paired.jsonl"))
