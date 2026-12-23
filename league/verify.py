"""Test the HTTP contract against a disposable league, including a live kill."""

import json
import os
import re
import signal
import subprocess
import tempfile
import threading
import urllib.error
import urllib.request
from concurrent import futures

from benchmark import server


def result(url, number, status=200, **changes):
    game = {"pitch": 0, "number": number, "home": 0, "away": 1, "goals": [2, 1]}
    data = json.dumps(game | changes).encode()
    req = urllib.request.Request(
        url + "/api/result", data, {"Content-Type": "application/json"}
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            assert r.status == status
            return json.load(r)
    except urllib.error.HTTPError as e:
        assert e.code == status, (e.code, status)
        e.close()


def table(url):
    with urllib.request.urlopen(url + "/api/table", timeout=10) as r:
        board = json.load(r)
    total = sum(board["latest"])
    home, away = board["teams"][:2]
    assert home == {
        "wins": total,
        "draws": 0,
        "losses": 0,
        "scored": 2 * total,
        "conceded": total,
    }
    assert away == {
        "wins": 0,
        "draws": 0,
        "losses": total,
        "scored": total,
        "conceded": 2 * total,
    }
    return board


def test(root):
    with server(root, 3) as (url, _, __):
        with urllib.request.urlopen(url, timeout=10) as response:
            path = re.search(r"const run = '(/run-[0-9-]+)'", response.read().decode())[1]
        assert table(url+path)["latest"][0] == 0
        result(url, 0, 400)
        result(url, 1, 400, pitch=32)
        result(url, 1, 400, away=0)
        result(url, 1, 400, away=16)
        result(url, 1, 422, goals=[256, 0])
        result(url, 2, 409)
        assert table(url)["latest"][0] == 0
        with futures.ThreadPoolExecutor(16) as threads:
            replies = list(threads.map(lambda _: result(url, 1), range(32)))
        assert replies == [[{"played": 1, "points": 3}, {"played": 1, "points": 0}]] * 32
        result(url, 1, 409, away=2)
        result(url, 1, 409, goals=[3, 1])
        for n in range(2, 9):
            result(url, n)
        result(url, 5, 410)
        assert result(url, 6)[0]["played"] == 6
        assert table(url)["latest"][0] == 8
    with server(root, 3) as (url, pid, __):
        result(url + path, 9, 404)  # stale browser tab, even though 9 is the next number
        assert table(url)["latest"][0] == 8
        result(url, 1, 410)
        assert result(url, 8)[0]["played"] == 8
        killed = threading.Event()

        def write(pitch):
            last = 0
            while not killed.is_set():
                try:
                    result(url, last + 1, pitch=pitch)
                except OSError:
                    if not killed.is_set():
                        raise
                    break
                last += 1
            return last

        with futures.ThreadPoolExecutor(8) as pool:
            writers = [pool.submit(write, p) for p in range(1, 9)]
            try:
                for _ in range(50):
                    snapshot = table(url)
                assert sum(snapshot["latest"]) > 8
            finally:
                killed.set()
                os.kill(pid, signal.SIGKILL)
            acknowledged = [job.result() for job in writers]

    with server(root, 3) as (url, _, __):
        recovered = table(url)
        assert recovered["latest"][0] == 8
        for pitch, ack in enumerate(acknowledged, 1):
            n = recovered["latest"][pitch]
            assert ack <= n <= ack + 1
            if n:
                result(url, n, pitch=pitch)
            result(url, n + 1, pitch=pitch)
        assert sum(table(url)["latest"]) == sum(recovered["latest"]) + 8
        print(
            "live kill: acknowledged",
            sum(acknowledged),
            "recovered",
            sum(recovered["latest"]) - 8,
        )


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    subprocess.run(["cargo", "build", "--release", "--locked"], check=True)
    with tempfile.TemporaryDirectory() as root:
        test(root)
