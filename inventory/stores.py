"""Compare three stores on Linux. Optionally add --worker and/or a saved JSONL path."""

import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time

from run import free_port, serve


def measure(modes):
    for trial in range(len(modes)):
        for batch in (False, True):
            for mode in modes[trial:] + modes[:trial]:
                with tempfile.TemporaryDirectory(dir=".") as root:
                    start = time.monotonic()
                    with serve(mode, root, free_port()) as (url, children):
                        ready = round(1000 * (time.monotonic() - start))
                        pid = children[0].pid
                        cmd = ["taskset", "-c", os.getenv("CLIENT_CPUS", "24-31"), "./client", url]
                        if batch:
                            cmd.append("batch-only")
                        rows = subprocess.check_output(cmd, text=True).splitlines()
                        status = Path(f"/proc/{pid}/status").read_text().splitlines()
                        rss = next(int(s.split()[1]) for s in status if s.startswith("VmRSS:"))
                        snaps = sorted(p.name for p in Path(root).rglob("*.snap"))
                        for line in rows:
                            row = dict(json.loads(line), trial=trial + 1, mode=mode,
                                       ready_ms=ready, end_rss_kib=rss, end_snapshots=snaps)
                            print(json.dumps(row), flush=True)


def summarize(path, modes):
    rows = [json.loads(line) for line in Path(path).read_text().splitlines()]
    if len(rows) != 36:
        raise ValueError("expected three complete rotations")
    print("mode phase rate/s read_p99_us write_p99_us ready_ms owner_end_rss_mib final_snap_files")
    for mode in modes:
        for phase in ("128", "1024", "mixed", "batch"):
            group = [r for r in rows if r["mode"] == mode and r["phase"] == phase]
            if sorted(r["trial"] for r in group) != [1, 2, 3]:
                raise ValueError((mode, phase))
            for row in group:
                reads = row.get("read", {}).get("count", 0)
                writes = row.get("write", {}).get("count", 0)
                if abs(reads + writes - row["rps"] * row["seconds"]) > 0.01:
                    raise ValueError(row)
                if phase == "batch" and (reads or writes != 10240):
                    raise ValueError(row)
                if phase == "mixed" and (not writes or abs(reads - 4 * writes) > 128):
                    raise ValueError(row)
                if phase in ("128", "1024") and (not reads or writes):
                    raise ValueError(row)

            def tail(k):
                return median(r[k]["p99_us"] for r in group) if k in group[0] else "-"

            rate = median(r["rps"] for r in group) * (127 if phase == "batch" else 1)
            end = phase in ("mixed", "batch")
            print(mode, phase, round(rate), tail("read"), tail("write"),
                  median(r["ready_ms"] for r in group) if end else "-",
                  round(median(r["end_rss_kib"] for r in group) / 1024, 1) if end else "-",
                  [r["end_snapshots"] for r in group] if end else "-")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", action="store_true")
    parser.add_argument("data", nargs="?")
    args = parser.parse_args()
    modes = (["worker-default", "worker", "worker-sqlite"] if args.worker
             else ["default", "native", "sqlite"])
    if args.data:
        summarize(args.data, modes)
    else:
        measure(modes)
