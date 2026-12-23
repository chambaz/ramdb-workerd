from pathlib import Path
import subprocess as sp
import tempfile
import sys

for engine in sys.argv[1:]:
    with tempfile.TemporaryDirectory() as path:
        server = sp.Popen(["taskset", "-c", "40-47", Path("target/release/offers").resolve(),
                           engine], cwd=path, text=True, stdout=sp.PIPE)
        try:
            addr = server.stdout.readline().strip()
            if not addr:
                raise RuntimeError("offer server did not start")
            sp.run(["taskset", "-c", "48-55", "./offers-client", addr, engine], check=True)
        finally:
            server.terminate()
            server.wait()
