"""Summarize each six-block run. Latencies are medians of per-run percentiles."""
import json
import sys
from pathlib import Path
from statistics import median

for filename in sys.argv[1:]:
    rows = [json.loads(line) for line in Path(filename).read_text().splitlines()]
    modes = ["tcp", "relay-unix", "direct"]
    print(filename, sum(r["count"] for r in rows), "requests")
    print("route  clients  upstream      req/s   p50 us    p99 us  launcher cores")
    assert len(rows) == 90
    for kind, clients in [("http", 1), ("http", 32), ("sqlite", 16), ("read", 32), ("write", 32)]:
        samples = {}
        for mode in modes:
            batch = [r for r in rows if (r["kind"], r["clients"], r["mode"]) == (kind, clients, mode)]
            assert [r["block"] for r in batch] == list(range(6))
            samples[mode] = batch
            rate, p50, p99 = [median(r[k] for r in batch) for k in ("rps", "p50_us", "p99_us")]
            cpu = sum(r["launcher_cpu_s"] for r in batch) / sum(r["seconds"] + .350 for r in batch)
            print(f"{kind:6} {clients:7}  {mode:10} {rate:8.0f} {p50:8.0f} {p99:9.0f} {cpu:10.2f}")
        for metric in ("rps", "p99_us"):
            ratios = [a[metric] / b[metric] for a, b in zip(samples["direct"], samples["tcp"])]
            print(metric, "direct vs tcp", " ".join(f"{x-1:+.1%}" for x in ratios))
