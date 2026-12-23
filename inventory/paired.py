"""Compare local release builds. Pass the baseline inventory directory."""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import run
from verify import post


def check_restart(before, after, mode):
    with tempfile.TemporaryDirectory(dir=".") as root:

        def reserve(i):
            return {"id": f"buy-{i}", "sku": 0, "op": "reserve", "units": 16, "cents": 100}

        with before.serve(mode, root, run.free_port()) as (url, _):
            first = post(url, "changes", [reserve(1), reserve(2)])
            assert first == [{"status": "applied", "remaining": 0}, {"status": "unavailable"}]
        with after.serve(mode, root, run.free_port()) as (url, _):
            add = {"id": "receive", "sku": 0, "op": "restock", "units": 16}
            assert post(url, "changes", [add, reserve(1), reserve(2)]) == [
                {"status": "applied", "remaining": 16},
                *first,
            ]
        with before.serve(mode, root, run.free_port()) as (url, _):
            assert post(url, "changes", [add]) == [{"status": "applied", "remaining": 16}]
            assert post(url, "quote", {"ids": [0], "units": 1})["stock"] == 16


def trial(server, mode, batch):
    with (
        tempfile.TemporaryDirectory(dir=".") as root,
        server.serve(mode, root, run.free_port()) as (url, _),
    ):
        post(url, "quote", {"ids": [0], "units": 1})
        cmd = ["taskset", "-c", os.environ.get("CLIENT_CPUS", "24-31"), "./client", url]
        if batch:
            cmd.append("batch-only")
        return [
            json.loads(line) for line in subprocess.check_output(cmd, text=True).splitlines()
        ]


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    spec = importlib.util.spec_from_file_location("baseline", Path(sys.argv[1]) / "run.py")
    base = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(base)
    assert base.HERE != run.HERE
    assert (base.HERE / "bench.go").read_bytes() == (run.HERE / "bench.go").read_bytes()
    for mode in ("native", "sqlite"):
        check_restart(base, run, mode)
    for repeat in (1, 2):
        variants = [("original", base), ("typed", run)]
        if repeat == 2:
            variants.reverse()
        for mode in ("native", "sqlite", "worker"):
            for batch in (False, True):
                for label, server in variants:
                    for row in trial(server, mode, batch):
                        print(
                            json.dumps(dict(row, trial=repeat, mode=mode, variant=label)),
                            flush=True,
                        )
