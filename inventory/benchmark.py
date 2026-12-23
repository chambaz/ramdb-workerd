"""Linux. Pin the parent to the server cores. See README for reproduction."""

import json
import os
import subprocess
import tempfile
from run import serve, free_port
from verify import post

modes = ["native", "sqlite", "worker", "worker-sqlite", "stock"]
for batch in (False, True):
    if os.environ.get("BATCH_ONLY") and not batch:
        continue
    cases = [(mode, False) for mode in modes]
    if batch:
        cases += [("native", True), ("sqlite", True)]
    for trial, sequence in enumerate([cases, reversed(cases)], 1):
        for mode, direct in sequence:
            with tempfile.TemporaryDirectory(dir=".") as root:
                with serve(mode, root, free_port(), direct) as (url, _):
                    # Force Durable Object creation and seed before starting the client.
                    post(url, "quote", {"ids": [0], "units": 1})
                    cmd = [
                        "taskset",
                        "-c",
                        os.environ.get("CLIENT_CPUS", "24-31"),
                        "./client",
                        url,
                    ]
                    if batch:
                        cmd.append("batch-only")
                    for line in subprocess.check_output(cmd, text=True).splitlines():
                        print(
                            json.dumps(
                                dict(json.loads(line), trial=trial, mode=mode, fold=not direct)
                            ),
                            flush=True,
                        )
