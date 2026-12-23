"""Rotate native and Worker basket implementations on a local Linux filesystem."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time

from run import free_port, serve
from verify import post

MODES = ["default", "sqlite", "worker-default", "worker-sqlite", "stock"]


def trial(mode, long, count):
    with tempfile.TemporaryDirectory(dir=".") as root, serve(mode, root, free_port()) as (url, _):
        fill = dict(id="fill", op="restock", sku=0, units=count // 2 - 16)
        if post(url, "changes", [fill]) != [{"status": "applied", "remaining": count // 2}]:
            raise ValueError("unexpected stock")
        # Move the automatic post-import snapshot outside the request timer.
        if mode in ("default", "worker-default"):
            deadline = time.monotonic() + 30
            while not (Path(root) / "default/offers/2.snap").is_file():
                if time.monotonic() > deadline:
                    raise TimeoutError("seed snapshot did not appear")
                time.sleep(0.02)
        time.sleep(0.2)
        cmd = ["taskset", "-c", os.getenv("CLIENT_CPUS", "24-31"), "./basket-client", url]
        if long:
            cmd.append("long")
        return [json.loads(line) for line in subprocess.check_output(cmd, text=True).splitlines()]


def summarize(path, modes, count):
    rows = [json.loads(line) for line in Path(path).read_text().splitlines()]
    if len(rows) != 6 * len(modes):
        raise ValueError("expected two phases per store per trial")
    print("mode shared orders/s p50_us p99_us")
    for mode in modes:
        for shared in (False, True):
            group = [r for r in rows if r["mode"] == mode and r["shared"] == shared]
            if sorted(r["trial"] for r in group) != [1, 2, 3]:
                raise ValueError((mode, shared))
            for r in group:
                if (r["orders"] != count or r["wins"] != (count // 2 if shared else count)
                        or abs(r["rps"] * r["seconds"] - r["orders"]) > 0.01):
                    raise ValueError(r)
            print(mode, shared, *(round(median(r[k] for r in group))
                                  for k in ("rps", "p50_us", "p99_us")))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--long", action="store_true", help="eight times as many native orders")
    parser.add_argument("data", nargs="?")
    args = parser.parse_args()
    modes = MODES[:2] if args.long else MODES
    count = 262144 if args.long else 32768
    if args.data:
        summarize(args.data, modes, count)
    else:
        for n, offset in enumerate((0, 1, 0) if args.long else (0, 2, 4), 1):
            for mode in modes[offset:] + modes[:offset]:
                for row in trial(mode, args.long, count):
                    print(json.dumps(dict(row, mode=mode, trial=n)), flush=True)
