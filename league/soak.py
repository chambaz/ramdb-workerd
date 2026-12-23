"""One continuous Matchday trial, followed by a kill, restart and audit."""

import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

from benchmark import server
from verify import result


def sample(root):
    wal = 0
    latest = 0
    for path in root.iterdir():
        if path.suffix == ".log":
            try:
                wal += path.stat().st_size
            except FileNotFoundError:
                pass  # concurrent retirement
        elif path.suffix == ".snap":
            latest = max(latest, int(path.stem))
    return wal, latest


def soak(root, binary, count):
    client = ["taskset", "-c", os.environ.get("CLIENT_CPUS", "24-31"), "./client"]
    samples = []
    start = time.monotonic()
    with server(root, 32, binary) as (url, pid, _):
        with tempfile.TemporaryFile(mode="w+") as output, subprocess.Popen(
            [*client, url, str(count), "3"], stdout=output, text=True
        ) as load:
            while load.poll() is None:
                samples.append((time.monotonic() - start, *sample(root)))
                time.sleep(0.1)
            if load.returncode:
                raise RuntimeError("load failed")
            output.seek(0)
            data = json.load(output)
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                data["rss_kib"] = int(line.split()[1])
            if line.startswith("VmHWM:"):
                data["peak_rss_kib"] = int(line.split()[1])
        # Repeat pitch zero's final fixture. This is outside load timing.
        fixture = dict(home=count % 16, away=(count + 1) % 16,
                       goals=[count % 5, (count * 3) % 4])
        receipt = result(url, count, **fixture)
    # After SIGKILL no cleanup thread can unlink files during the final sample.
    wal, latest = sample(root)
    data.update(
        binary=binary,
        end_wal=wal,
        peak_sampled_wal=max(wal, max(w for _, w, _ in samples)),
        snap_bytes=sum(p.stat().st_size for p in root.glob("*.snap")),
        snapshots_seen=len({s for _, _, s in samples if s} | ({latest} if latest else set())),
        # Keep a short time series with per-interval high water marks.
        windows=[
            [round(group[-1][0], 2), max(w for _, w, _ in group), group[-1][2]]
            for i in range(0, len(samples), 100)
            if (group := samples[i:i + 100])
        ],
    )
    with server(root, 32, binary) as (url, _, ms):
        data["restart_ms"] = ms
        result(url, count - 32, 410)
        assert result(url, count, **fixture) == receipt
        subprocess.run([*client, url, str(count), "-1"], check=True)
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("count", type=int, help="matches per pitch")
    parser.add_argument("--baseline", action="store_true", help="expect no snapshots")
    args = parser.parse_args()
    if not __debug__ or args.count <= 32:
        parser.error("use normal assertions and more than 32 results per pitch")
    with tempfile.TemporaryDirectory(dir=".") as directory:
        row = soak(Path(directory), args.binary, args.count)
        if args.baseline:
            assert row["snapshots_seen"] == 0
        elif row["snapshots_seen"] == 0:
            raise RuntimeError("no snapshot observed, check the workload size and stderr")
        print(json.dumps(row))
