"""Compare the previous checkout executable with typed checkout and direct SQLite."""

import argparse
import filecmp
import json
import subprocess
import tempfile
from pathlib import Path
from statistics import median

from checkouts import CURRENT, build, check, trial

MODES = ["original", "typed", "sqlite"]
PHASES = ["single", "pair", "burst"]


def summarize(path):
    data = [json.loads(row) for row in Path(path).read_text().splitlines()]
    assert len(data) == 27
    print("phase mode orders/s p50_us p99_us min_max_us max_max_us")
    for phase in PHASES:
        for mode in MODES:
            rows = [r for r in data if r["phase"] == phase and r["mode"] == mode]
            assert sorted(r["trial"] for r in rows) == [1, 2, 3]
            for r in rows:
                assert r["orders"] == (131072 if phase == "burst" else 262144)
                assert r["wins"] == (262144 if phase == "single" else 131072)
                assert r["shared"] == (phase != "single")
                assert abs(r["rps"] * r["seconds"] - r["orders"]) < 0.01
            maxima = [r["max_us"] for r in rows]
            print(
                phase,
                mode,
                *(round(median(r[k] for r in rows)) for k in ("rps", "p50_us", "p99_us")),
                min(maxima),
                max(maxima),
            )


def compare(previous):
    if previous == Path(CURRENT).resolve():
        raise ValueError("keep the previous executable outside the current build path")
    build(["native"])
    if filecmp.cmp(previous, CURRENT, shallow=False):
        raise ValueError("the previous and current executables are identical")
    subprocess.run(["go", "build", "-o", "checkout-client", "checkout/bench.go"], check=True)
    for first, second in [(previous, CURRENT), (CURRENT, previous)]:
        with tempfile.TemporaryDirectory(dir=".") as root:
            check("checkout", root, first, second)
    for n in range(3):
        for mode in MODES[n:] + MODES[:n]:
            engine = "checkout-sqlite" if mode == "sqlite" else "checkout"
            binary = previous if mode == "original" else CURRENT
            for burst in [False, True]:
                with tempfile.TemporaryDirectory(dir=".") as root:
                    for row in trial(engine, root, True, binary, burst):
                        phase = "burst" if burst else ("pair" if row["shared"] else "single")
                        print(
                            json.dumps(dict(row, trial=n + 1, mode=mode, phase=phase)), flush=True
                        )


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--previous", type=Path)
    group.add_argument("--summary", type=Path)
    args = parser.parse_args()
    if args.summary:
        summarize(args.summary)
    else:
        compare(args.previous.resolve(strict=True))
