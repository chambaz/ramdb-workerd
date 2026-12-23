"""Kill Matchday during its first disk snapshot and check the recovered prefix."""

import json
import os
import signal
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

from benchmark import server


def board(url):
    with urllib.request.urlopen(url + "/api/table", timeout=10) as reply:
        return json.load(reply)


def check_suffix(before, after):
    # Extend the last committed table we saw with exactly the newly visible
    # fixtures from bench.go. Each pitch has one writer starting at match 1.
    teams = before["teams"]
    for p, (a, b) in enumerate(zip(before["latest"], after["latest"], strict=True)):
        assert a <= b <= 32768
        for n in range(a + 1, b + 1):
            home, away = (p + n) % 16, (p + n + 1 + p % 15) % 16
            x, y = (n + p * 3) % 5, (n * 3 + p) % 4
            for t, f, g in [(home, x, y), (away, y, x)]:
                teams[t]["wins" if f > g else "losses" if f < g else "draws"] += 1
                teams[t]["scored"] += f
                teams[t]["conceded"] += g
    assert after["teams"] == teams


def interrupt(root):
    # A larger receipt window makes the temporary snapshot easier to catch.
    with server(root, 32768) as (url, pid, _):
        with subprocess.Popen(
            ["./client", url, "32768", "0"], stderr=subprocess.DEVNULL
        ) as load:
            try:
                while True:
                    if load.poll() is not None or any(root.glob("*.snap")):
                        raise RuntimeError("missed first snapshot")
                    partial = next(root.glob("__*.snap.tmp"), None)
                    if partial is not None and partial.stat().st_size:
                        cutoff = int(partial.name[2:].split(".")[0])
                        before = board(url)
                        if before["lsn"] > cutoff:
                            break
                    time.sleep(0.002)
                os.kill(pid, signal.SIGKILL)
            finally:
                if load.poll() is None:
                    load.kill()
    assert partial.exists() and not any(root.glob("*.snap"))
    size = partial.stat().st_size
    with server(root, 32768) as (url, _, ms):
        after = board(url)
        assert after["lsn"] >= before["lsn"] and not partial.exists()
        check_suffix(before, after)
        print(json.dumps(dict(partial_bytes=size, cutoff=cutoff, observed_lsn=before["lsn"],
                              recovered_lsn=after["lsn"], before=sum(before["latest"]),
                              recovered=sum(after["latest"]), restart_ms=ms)))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("use normal assertions")
    with tempfile.TemporaryDirectory(dir=".") as directory:
        interrupt(Path(directory))
