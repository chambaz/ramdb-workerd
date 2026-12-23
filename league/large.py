"""Paired, prefilled Matchday runs on local Linux storage. See LARGE.md."""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

from benchmark import server
from soak import sample
from verify import result


def client(url, count, reads, *extra):
    return ["taskset", "-c", os.environ.get("CLIENT_CPUS", "24-31"), "./client",
            url, str(count), str(reads), *map(str, extra)]


def files(root):
    logs = sum(p.stat().st_size for p in root.glob("*.log"))
    snaps = {int(p.stem): p.stat().st_size for p in root.glob("*.snap")}
    return dict(wal=logs, snapshots=snaps)


def seed(root, keep):
    root.mkdir()
    with server(root, keep) as (url, _, _):
        load = json.loads(subprocess.check_output(client(url, keep, 0)))
    return dict(keep=keep, load=load, **files(root))


def trial(root, binary, keep, count, reads):
    last = keep + count
    start_files = files(root)
    published = set(start_files["snapshots"])
    peaks = []
    copies = []
    peak = start_files["wal"]
    with server(root, keep, binary) as (url, pid, opened):
        start = time.monotonic()
        with tempfile.TemporaryFile(mode="w+") as out, subprocess.Popen(
            client(url, count, reads, keep, root), stdout=out
        ) as load:
            while load.poll() is None:
                elapsed = time.monotonic() - start
                wal, lsn = sample(root)
                peak = max(peak, wal)
                if len(peaks) <= int(elapsed / 10):
                    peaks.append(wal)
                peaks[-1] = max(peaks[-1], wal)
                if lsn and lsn not in published:
                    copies.append([round(elapsed, 3), lsn, wal])
                    published.add(lsn)
                time.sleep(0.05)
            if load.returncode:
                raise RuntimeError("load failed")
            out.seek(0)
            row = json.load(out)
        assert row["keep"] == keep

        def replay(address):
            # Sample the oldest, middle and newest retained result on every pitch.
            return [result(address, n, pitch=p, home=(p + n) % 16,
                           away=(p + n + 1 + p % 15) % 16,
                           goals=[(n + p * 3) % 5, (n * 3 + p) % 4])
                    for p in range(32) for n in (count + 1, count + keep // 2, last)]

        saved = replay(url)
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmHWM:"):
                row["peak_rss_kib"] = int(line.split()[1])
    end = files(root)
    with server(root, keep, binary) as (url, _, restart):
        result(url, count, 410)
        assert replay(url) == saved
        subprocess.run(client(url, last, -1), check=True)
    return dict(row, binary=binary, initial=start_files, end=end, open_ms=opened,
                restart_ms=restart, wal_peak=max(peak, end["wal"]),
                wal_windows=peaks, published=copies)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["seed", "control", "auto"])
    parser.add_argument("root", type=Path, help="dedicated seed directory")
    parser.add_argument("keep", type=int, help="seed matches per pitch")
    parser.add_argument("--count", type=int, help="additional matches per pitch")
    parser.add_argument("--reads", type=int, default=3)
    parser.add_argument("--profile", action="store_true", help="use variants.py --profile binaries")
    args = parser.parse_args()
    if not __debug__ or args.keep < 2 or args.reads < 0:
        parser.error("use normal assertions, at least two receipts and nonnegative reads")
    if args.action == "seed":
        data = seed(args.root, args.keep)
    else:
        if not args.count or args.count < 1:
            parser.error("set a positive --count")
        auto = args.action == "auto"
        name = f"profile-{args.action}" if args.profile else ("live-league" if auto else "control")
        binary = "target/release/" + name
        if (not (args.root / "LOCK").is_file()
                or not any(args.root.glob("*.log"))
                or Path.cwd().is_relative_to(args.root.resolve())):
            parser.error("use a separate seed directory created by this script")
        with tempfile.TemporaryDirectory(dir=".") as tmp:
            path = Path(tmp) / "season"
            shutil.copytree(args.root, path)
            # Diagnostic runs also isolate slow syncs from seed copy writeback.
            if args.profile:
                for item in path.iterdir():
                    with item.open("rb") as f:
                        os.fsync(f.fileno())
            data = trial(path, binary, args.keep, args.count, args.reads)
    print(json.dumps(data), flush=True)
    if args.action == "auto":
        assert len(data["published"]) >= 2 and data.get("copy_write")
    elif args.action == "control":
        assert not data["published"] and "copy_write" not in data
