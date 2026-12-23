"""Linux only. Pin the application and client to disjoint CPUs."""

import contextlib
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path


@contextlib.contextmanager
def server(root, keep, binary="target/release/live-league"):
    start = time.monotonic()
    with subprocess.Popen(
        [binary, root, "0", str(keep)], stdout=subprocess.PIPE, text=True
    ) as child:
        try:
            url = child.stdout.readline().strip()
            if not url.startswith("http://127.0.0.1:"):
                raise RuntimeError("failed to start")
            yield url, child.pid, (time.monotonic() - start) * 1000
        finally:
            if child.poll() is None:
                child.kill()


def trial(root, keep, reads, count):
    def client(url, ratio):
        return subprocess.check_output(
            [
                "taskset",
                "-c",
                os.environ.get("CLIENT_CPUS", "24-31"),
                "./client",
                url,
                str(count),
                str(ratio),
            ],
            text=True,
        )

    with server(root, keep) as (url, pid, _):
        result = json.loads(client(url, reads))
        if result["keep"] != keep:
            raise ValueError("wrong window")
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                result["rss_kib"] = int(line.split()[1])
    result["wal_bytes"] = sum(f.stat().st_size for f in Path(root).glob("*.log"))
    if not result["wal_bytes"]:
        raise ValueError("no WAL")
    # server() sends SIGKILL after the acknowledged results and final audit.
    with server(root, keep) as (url, _, ms):
        client(url, -1)
        result["restart_ms"] = ms
    return result


if __name__ == "__main__":
    count = int(os.environ.get("PER_PITCH", "32768"))
    for repeat in (1, 2):
        for reads in (0, 3):
            for keep in [32, count] if repeat == 1 else [count, 32]:
                with tempfile.TemporaryDirectory(dir=".") as root:
                    print(
                        json.dumps(dict(trial(root, keep, reads, count), trial=repeat)),
                        flush=True,
                    )
