"""Exercise each real HTTP path and recover from a process kill."""

import concurrent.futures as futures
import http.client as client
import json
import socket
import sys
import tempfile
import urllib.request as http
import urllib.error

from run import MODES, build, free_port, serve


def post(url, route, data):
    request = http.Request(
        url + "/api/" + route, json.dumps(data).encode(), {"Content-Type": "application/json"}
    )
    with http.urlopen(request, timeout=60) as reply:
        return json.load(reply)


def check(mode, root, direct=False):
    def quote(i=0):
        return post(url, "quote", {"ids": [i], "units": 1})

    def submit(*changes):
        return post(url, "changes", changes)

    def reserve(i, units=1):
        return dict(id=f"buy-{i}", sku=0, op="reserve", units=units, cents=100)

    with serve(mode, root, free_port(), direct) as (url, children):
        assert post(url, "quote", {"ids": list(range(1024)), "units": 16}) == {
            "sku": 0,
            "cents": 100,
            "stock": 16,
        }
        overflow = dict(id="overflow", op="restock", sku=0, units=1_000_000_000)
        assert submit(overflow) == [{"status": "overflow"}]
        # Two equal-priced SKUs. Once we drain one, each published version
        # must have a winner, even while one batch moves the entire stock.
        pair = {"ids": [20014, 10007], "units": 16}
        assert post(url, "quote", pair)["sku"] == 10007
        last = 2097151
        assert quote(last) == {"sku": last, "cents": 100 + last * 48271 % 10007, "stock": 16}

        def move(i, source, target):
            return submit(
                dict(reserve("x" + str(i), 16), sku=source),
                dict(id=f"move-{i}", op="restock", sku=target, units=16),
            )

        assert submit(dict(reserve("drain", 16), sku=20014))[0]["remaining"] == 0

        def transfers():
            a, b = 10007, 20014
            for i in range(40):
                assert move(i, a, b) == [
                    {"status": "applied", "remaining": 0},
                    {"status": "applied", "remaining": 16},
                ]
                a, b = b, a

        with futures.ThreadPoolExecutor(1) as background:
            writing = background.submit(transfers)
            while not writing.done():
                winner = post(url, "quote", pair)
                assert winner["sku"] in pair["ids"] and winner["stock"] == 16
            writing.result()
        with futures.ThreadPoolExecutor(32) as clients:
            results = list(clients.map(lambda i: submit(reserve(i))[0], range(32)))
        assert sorted(r["remaining"] for r in results if r["status"] == "applied") == list(
            range(16)
        )
        assert results.count({"status": "unavailable"}) == 16 and quote() is None
        assert submit(overflow) == [{"status": "overflow"}]
        restore = dict(id="delivery", op="restock", sku=0, units=3)
        mixed = [
            restore,
            restore,
            dict(restore, sku=1),
            reserve(32, 2),
            reserve(33, 2),
            reserve(34),
            dict(reserve(35), cents=123),
        ]
        expected = [{"status": "applied", "remaining": 3}] * 2 + [
            {"status": "conflict"},
            {"status": "applied", "remaining": 1},
            {"status": "unavailable"},
            {"status": "applied", "remaining": 0},
            {"status": "requote"},
        ]
        assert submit(*mixed) == expected
        assert quote() is None and quote(1)["stock"] == 16
        try:
            submit(dict(restore, id="invalid-batch"), reserve(36, 0))
        except urllib.error.HTTPError as e:
            assert e.code in (400, 422)
            e.close()
        else:
            raise AssertionError("accepted invalid changes")
        assert quote() is None
        for route, malformed in [
            ("changes", [["positional", "restock", 0, 1]]),
            ("changes", [dict(restore, id="bad", op={"reserve": None}, cents=100)]),
            ("changes", [restore] * 2000),
            ("quote", [[0], 1]),
            ("quote", {"ids": [2097152], "units": 1}),
        ]:
            try:
                post(url, route, malformed)
            except urllib.error.HTTPError as e:
                assert e.code in (400, 413, 422), e.code
                e.close()
            else:
                raise AssertionError("invalid request succeeded")
        # Ignore one response and replay the same command after restart.
        top = dict(restore, id="last", units=10)
        submit(top)
        # Send a complete batch, then kill the servers without reading its reply.
        # It may or may not have committed. A prefix cannot be visible.
        delivery = [dict(id=f"box-{i}", sku=2, op="restock", units=1) for i in range(256)]
        pending = client.HTTPConnection(url.removeprefix("http://"), timeout=10)
        try:
            pending.request(
                "POST",
                "/api/changes",
                json.dumps(delivery),
                {"Content-Type": "application/json"},
            )
            for child in children:
                child.kill()
        finally:
            pending.close()
    with socket.socket() as check_port:
        assert check_port.connect_ex(("127.0.0.1", int(url.rsplit(":", 1)[1]))) != 0, (
            "old server survived"
        )
    with serve(mode, root, free_port(), direct) as (url, _):
        assert quote()["stock"] == 10
        assert quote(2)["stock"] in (16, 272)
        assert submit(*delivery) == [
            {"status": "applied", "remaining": n} for n in range(17, 273)
        ]
        assert quote(2)["stock"] == 272
        assert submit(*map(reserve, range(32))) == results
        assert submit(*mixed) == expected
        assert submit(top) == [{"status": "applied", "remaining": 10}]
        assert quote()["stock"] == 10
        print(mode, "direct" if direct else "folded", "passed", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    modes = sys.argv[1:] or MODES
    build(modes)
    for mode in modes:
        for direct in [False, True] if mode in ("native", "sqlite") else [False]:
            with tempfile.TemporaryDirectory() as tmp:
                check(mode, tmp, direct)
