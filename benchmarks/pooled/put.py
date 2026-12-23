"""Compare single PUTs through the meter and directly to temporary MinIO."""
from pathlib import Path
import os
import subprocess as sp
import tempfile
import time

from run import lab, pin, send

with tempfile.TemporaryDirectory(dir=".") as tmp:
    base = Path(tmp).resolve()
    body = base / "fixture"
    size = 706659072
    with body.open("wb") as f:
        while f.tell() < size:
            f.write(os.urandom(min(1024**2, size - f.tell())))
    for i, direct in enumerate((True, False, False, True)):
        root = base / str(i)
        with lab(root, direct=direct) as (env, meter):
            auth = 'user = "{}:{}"'.format(env["AWS_ACCESS_KEY_ID"], env["AWS_SECRET_ACCESS_KEY"])
            url = env["AWS_ENDPOINT"] + "/objects/test.snap"
            start = time.monotonic()
            sp.run(pin("8-15", "curl", "-q", "-fsS", "--aws-sigv4", "aws:amz:us-west-2:s3",
                       "--config", "-", "-T", body, "-o", "/dev/null", url),
                   input=auth + "\n", text=True, check=True, env={})
            elapsed = time.monotonic() - start
            send(dict(direct=direct, size=size, seconds=elapsed, s3=meter()))
