"""Validate trial counts and summarize the files named in README.md."""

import csv
import json
from pathlib import Path
from statistics import median

data = Path(__file__).with_name("data")
n = 2**21


def rows(name):
    with (data / name).open() as f:
        return list(map(json.loads, f))


def web(name, size):
    trial = rows(name)
    assert len(trial) == 10
    for engine in ["stock", "ramdb"]:
        stages = [r for r in trial if r["mode"] == engine]
        assert all(r["keys"] == n and r["size"] == size for r in stages)
        assert [r["phase"] for r in stages] == ["prepare", "read", "matched", "mixed", "verified"]
        assert stages[2]["read"]["ops"] == 25600 and stages[2]["write"]["ops"] == 6400
        assert stages[3]["seconds"] >= 90
        for r in stages[1:-1]:
            assert r["ops"] == r["read"]["ops"] + r.get("write", {}).get("ops", 0)
            s3 = r["s3"]
            upload = s3.get("upload", 0)
            writes = r.get("write", {}).get("ops", 0)
            print(size, engine, r["phase"], "rps / read p99 / write p99 / bytes / bytes per write",
                  round(r["rps"]), r["read"]["p99"], r.get("write", {}).get("p99"),
                  upload, round(upload / writes) if writes else "-")
            if s3.get("snapshot_puts"):
                print("snapshot PUTs / share / HEAD PUTs", s3["snapshot_puts"],
                      f'{s3["snapshot_bytes"] / upload:.3%}', s3["head_puts"])


def offers():
    trial = rows("offers.jsonl")
    assert len(trial) == 12
    for width in [1, 128, 1024]:
        for engine in ["sqlite", "ramdb"]:
            batch = [r for r in trial if r["width"] == width and r["engine"] == engine]
            assert len(batch) == 2 and all(r["seconds"] >= 10 for r in batch)
            print("offers", width, engine, "rps / p99 us",
                  round(median(r["rps"] for r in batch)), median(r["p99_us"] for r in batch))


def native(size, width):
    path = data / f"test-{size}-{width}.csv"
    with path.open() as f:
        trial = list(csv.reader(f))
    assert len(trial) == 25
    assert path.with_suffix(".txt").read_text().count(f"verified {n} records after reopen") == 3
    for engine in ["sqlite", "deferred", "ramdb"]:
        rates = {}
        for mode, phase, threads, batch, ops, seconds, rate in trial:
            if mode != engine:
                continue
            assert int(ops) == (n if phase in ("read", "mixed") else 262144)
            assert phase == "read" or int(batch) == width
            key = f"{phase}-{threads}x{batch}" if phase == "read" else phase
            rates.setdefault(key, []).append(int(rate))
        assert [len(rates[k]) for k in ("mixed", "hot", "fold")] == [1, 2, 2]
        print(size, width, engine, {k: round(median(v)) for k, v in rates.items()})


def controls():
    transfers = rows("put.jsonl")
    assert [r["direct"] for r in transfers] == [True, False, False, True]
    for r in transfers:
        if not r["direct"]:
            assert r["s3"]["snapshot_bytes"] == r["size"]
        print("direct" if r["direct"] else "meter", "MB/s", round(r["size"]/1e6/r["seconds"]))
    with (data / "warm.csv").open() as f:
        warm = list(csv.reader(f))
    for engine in ("ramdb", "sqlite"):
        rates = [int(r[6]) for r in warm if r[0] == engine]
        assert len(rates) == 3
        print(engine, "warm 8x128", min(rates), median(rates), max(rates))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal assertions")
    offers()
    controls()
    for size, name in [(256, "small.jsonl"), (1024, "large.jsonl")]:
        web(name, size)
        for width in [256, 4096]:
            native(size, width)
