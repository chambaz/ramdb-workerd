"""Control for the first automatic snapshot. Use the same client as stores.py."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from run import free_port, serve
from verify import post


for trial in (1, 2, 3):
    with tempfile.TemporaryDirectory(dir=".") as root:
        with serve("worker-default", root, free_port()) as (url, _):
            # Save one rejection without changing any price or stock. This
            # triggers the post-seed snapshot before the read-only warmup.
            order = dict(id="seed-control", sku=0, op="reserve", units=17, cents=100)
            if post(url, "changes", [order]) != [{"status": "unavailable"}]:
                raise ValueError("expected a rejected reservation")
            deadline = time.monotonic() + 30
            while not (Path(root) / "default/offers/2.snap").is_file():
                if time.monotonic() > deadline:
                    raise TimeoutError("seed snapshot not visible")
                time.sleep(0.02)
            cmd = ["taskset", "-c", os.getenv("CLIENT_CPUS", "24-31"), "./client", url]
            for line in subprocess.check_output(cmd, text=True).splitlines():
                print(json.dumps(dict(json.loads(line), trial=trial, mode="worker-default")),
                      flush=True)
