"""Check the native checkout implementations, then run paired trials on Linux."""

import argparse
import http.client
import json
import os
import subprocess
import tempfile
import time
import urllib.error
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from statistics import median

from run import build
from verify import post

MODES = ["checkout", "checkout-sqlite"]
CURRENT = "target/release/live-inventory"


@contextmanager
def serve(mode, root, binary=CURRENT):
    proc = subprocess.Popen([binary, mode, root, "0"], stdout=subprocess.PIPE, text=True)
    try:
        url = proc.stdout.readline().strip()
        if not url.startswith("http://127.0.0.1:"):
            raise RuntimeError("server failed to start")
        yield url
    finally:
        proc.kill()
        proc.wait()


def line(sku, units=1):
    return {"sku": sku, "units": units, "cents": 100 + sku * 48271 % 10007}


def check(mode, root, first=CURRENT, second=CURRENT):
    def submit(order):
        return post(url, "checkout", order)

    def statement(customer, *skus):
        return post(url, "statement", {"customer": customer, "skus": skus})

    def expect(customer, balance, points, stock):
        skus = list(stock)
        assert statement(customer, *skus) == {
            "balance": balance,
            "points": points,
            "items": [{"sku": k, "cents": line(k)["cents"], "stock": stock[k]} for k in skus],
        }

    order = {"id": "first", "customer": 1, "items": [line(1), line(1), line(2)]}
    cost = sum(i["cents"] for i in order["items"])
    paid = {
        "status": "paid",
        "receipt": {
            "charged": cost,
            "balance": 35000 - cost,
            "earned": cost // 100,
            "points": cost // 100,
        },
    }
    over = {"id": "over", "customer": 1, "items": [line(0), line(1, 3)]}
    declined = {"status": "declined", "error": {"reason": "insufficient_credit"}}
    with serve(mode, root, first) as url:
        for invalid in (
            dict(order, items=[]),
            dict(order, customer=1 << 19),
            dict(order, items=[line(0)] * 257),
            dict(order, id="a" * 65),
            dict(order, items=[line(1), line(1 << 21)]),
        ):
            try:
                submit(invalid)
                raise AssertionError(invalid)
            except urllib.error.HTTPError as exc:
                assert exc.code == 400
        assert submit(order) == paid
        assert submit(over) == declined
        assert submit(dict(order, customer=2)) == {"status": "conflict"}
        bad = dict(order, id="price", items=[line(1), dict(line(2), cents=1), line(3)])
        assert submit(bad) == {"status": "declined", "error": {"reason": "requote", "index": 1}}
        assert submit(dict(bad, items=bad["items"][:2] + [line(4)])) == {"status": "conflict"}
        assert submit(dict(order, id="repeat", items=[line(1, 14), line(1)])) == {
            "status": "declined",
            "error": {"reason": "unavailable", "index": 1},
        }
        expect(1, 35000 - cost, cost // 100, {0: 16, 1: 14, 2: 15})
        # Compete for one balance, without a stock conflict.
        orders = [
            {"id": f"race-{i}", "customer": 2, "items": [line(1 + 10007 * i, 3)]}
            for i in range(1, 33)
        ]
        price = 3 * line(1)["cents"]
        skus = [o["items"][0]["sku"] for o in orders]

        def audit_winner():
            stock = dict.fromkeys(skus, 16)
            stock[skus[winner]] = 13
            expect(2, 35000 - price, price // 100, stock)

        def audit_in_flight():
            data = statement(2, *skus)
            used = sum(16 - i["stock"] for i in data["items"])
            assert (used, data["balance"], data["points"]) in {
                (0, 35000, 0),
                (3, 35000 - price, price // 100),
            }

        with ThreadPoolExecutor(16) as clients:
            calls = [clients.submit(submit, o) for o in orders]
            audit_in_flight()
            replies = [f.result() for f in calls]
        assert replies.count(declined) == 31
        winner = next(i for i, r in enumerate(replies) if r["status"] == "paid")
        assert replies[winner]["receipt"]["charged"] == price
        audit_winner()
        # Many identical requests, then a different order on the same account.
        extra = {"id": "second", "customer": 1, "items": [line(0)]}
        with ThreadPoolExecutor(16) as clients:
            results = list(clients.map(submit, [extra] * 32))
        assert (
            results
            == [
                {
                    "status": "paid",
                    "receipt": {
                        "charged": 100,
                        "balance": 34900 - cost,
                        "earned": 1,
                        "points": cost // 100 + 1,
                    },
                }
            ]
            * 32
        )
        # Check all 32 prefix totals, then replay in a different order on restart.
        rewards = [
            {"id": f"points-{i}", "customer": 4, "items": [line(10007 * (1 + i // 16))]}
            for i in range(32)
        ]
        with ThreadPoolExecutor(32) as clients:
            paid_orders = list(clients.map(submit, rewards))
        assert sorted(r["receipt"]["points"] for r in paid_orders) == list(range(1, 33))
        for r in paid_orders:
            n = r["receipt"]["points"]
            assert r == {
                "status": "paid",
                "receipt": {"charged": 100, "earned": 1, "balance": 35000 - 100 * n, "points": n},
            }
        expect(4, 31800, 32, {10007: 0, 20014: 0})
        # Send without reading a reply. Kill on context exit, then resolve by ID.
        unknown = {"id": "pending", "customer": 3, "items": [line(3), line(4)]}
        charge = sum(i["cents"] for i in unknown["items"])
        conn = http.client.HTTPConnection(url.removeprefix("http://"), timeout=10)
        conn.request(
            "POST", "/api/checkout", json.dumps(unknown), {"Content-Type": "application/json"}
        )
    conn.close()
    with serve(mode, root, second) as url:
        assert [submit(o) for o in reversed(rewards)] == paid_orders[::-1]
        expect(4, 31800, 32, {10007: 0, 20014: 0})
        before = statement(3, 3, 4)
        assert (before["balance"], before["points"], [i["stock"] for i in before["items"]]) in (
            (35000, 0, [16, 16]),
            (35000 - charge, charge // 100, [15, 15]),
        )
        assert submit(unknown) == {
            "status": "paid",
            "receipt": {
                "charged": charge,
                "balance": 35000 - charge,
                "earned": charge // 100,
                "points": charge // 100,
            },
        }
        expect(3, 35000 - charge, charge // 100, {3: 15, 4: 15})
        assert submit(order) == paid and submit(over) == declined
        assert [submit(o) for o in orders] == replies
        assert submit(dict(order, customer=2)) == {"status": "conflict"}
        expect(1, 34900 - cost, cost // 100 + 1, {0: 15, 1: 14, 2: 15})
        audit_winner()


def trial(mode, root, long, binary=CURRENT, burst=False):
    with serve(mode, root, binary) as url:
        warm = {"id": "seed", "customer": 524287, "items": [line(0, 17)]}
        assert post(url, "checkout", warm)["error"]["reason"] == "unavailable"
        if mode == "checkout":
            deadline = time.monotonic() + 60
            while not (Path(root) / "checkout/2.snap").is_file():
                if time.monotonic() > deadline:
                    raise TimeoutError("missing initial snapshot")
                time.sleep(0.05)
        time.sleep(0.25)
        cmd = ["taskset", "-c", os.getenv("CLIENT_CPUS", "24-31"), "./checkout-client", url]
        if burst:
            cmd.append("burst")
        elif long:
            cmd.append("long")
        rows = []
        with subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True) as client:
            for report in client.stdout:
                row = json.loads(report)
                if mode == "checkout":
                    row["snapshots_after_phase"] = sorted(
                        int(p.stem) for p in (Path(root) / "checkout").glob("*.snap")
                    )
                rows.append(row)
            if client.wait() or len(rows) != (1 if burst else 2):
                raise RuntimeError("checkout benchmark failed")
        return rows


def summarize(data):
    rows = [json.loads(line) for line in Path(data).read_text().splitlines()]
    assert len(rows) == 12
    count = rows[0]["orders"]
    assert count in (131072, 262144)
    print("mode shared orders/s p50_us p99_us")
    for mode in MODES:
        for shared in (False, True):
            group = [r for r in rows if r["mode"] == mode and r["shared"] == shared]
            assert sorted(r["trial"] for r in group) == [1, 2, 3]
            for r in group:
                assert r["orders"] == count and r["wins"] == (count // 2 if shared else count)
                assert abs(r["rps"] * r["seconds"] - r["orders"]) < 0.01
            print(
                mode,
                shared,
                *(round(median(r[k] for r in group)) for k in ("rps", "p50_us", "p99_us")),
            )


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bench", action="store_true")
    parser.add_argument("--summary")
    parser.add_argument("--long", action="store_true")
    args = parser.parse_args()
    if args.summary:
        summarize(args.summary)
        raise SystemExit
    build(["native"])
    if args.bench:
        subprocess.run(["go", "build", "-o", "checkout-client", "checkout/bench.go"], check=True)
        for n, modes in enumerate((MODES, MODES[::-1], MODES), 1):
            for mode in modes:
                with tempfile.TemporaryDirectory(dir=".") as root:
                    for row in trial(mode, root, args.long):
                        print(json.dumps(dict(row, mode=mode, trial=n)), flush=True)
    else:
        for mode in MODES:
            with tempfile.TemporaryDirectory(dir=".") as root:
                check(mode, root)
                print(mode, "passed including kill / restart")
