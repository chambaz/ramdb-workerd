"""Local launcher. Run from inventory/. All sockets stay on loopback."""

import argparse
import contextlib
import os
from pathlib import Path
import platform
import socket
import subprocess as sp
import time
import urllib.request

HERE = Path(__file__).resolve().parent
MODES = ["worker", "native", "sqlite", "worker-sqlite", "stock"]


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@contextlib.contextmanager
def serve(mode, root, port, direct=False):
    engine = {
        "worker": "ramdb",
        "native": "ramdb",
        "worker-sqlite": "sqlite",
        "sqlite": "sqlite",
        "stock": "stock",
    }[mode]
    data = Path(root).resolve() / engine
    data.mkdir(parents=True, exist_ok=True)
    addr = f"127.0.0.1:{port}"
    children = []
    try:
        if mode != "stock":
            owner = sp.Popen(
                [
                    HERE / "target/release/live-inventory",
                    engine,
                    data,
                    str(port if mode in ("native", "sqlite") else 0),
                    *(["direct"] if direct else []),
                ],
                stdout=sp.PIPE,
                text=True,
            )
            children.append(owner)
            backend = owner.stdout.readline().strip()
            if not backend.startswith("http://127.0.0.1:"):
                raise RuntimeError("owner failed to start")
        if mode in ("stock", "worker", "worker-sqlite"):
            # With --ignore-scripts, .bin/workerd is a Node shim. Supervise
            # the native process itself so a stop or kill reaches the owner.
            arch = {"x86_64": "64", "arm64": "arm64", "aarch64": "arm64"}[platform.machine()]
            package = f"workerd-{platform.system().lower()}-{arch}"
            modules = Path(os.environ.get("NODE_MODULES", HERE.parent / "node_modules"))
            binary = modules / "@cloudflare" / package / "bin/workerd"
            config = (
                ["stock.capnp", "-d", f"storage={data}"]
                if mode == "stock"
                else ["binding.capnp", "--external-addr", "inventory=" + backend[7:]]
            )
            children.append(
                sp.Popen(
                    [binary, "serve", "--experimental", *config, "-s", "front=" + addr],
                    cwd=HERE,
                )
            )
        url = "http://" + addr
        for _ in range(300):
            if any(p.poll() is not None for p in children):
                raise RuntimeError("server exited")
            try:
                with urllib.request.urlopen(url, timeout=2):
                    break
            except OSError:
                time.sleep(0.02)
        else:
            raise RuntimeError("server not ready")
        yield url, children
    finally:
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
            child.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=MODES, default="worker", nargs="?")
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--data", default=HERE / ".state")
    parser.add_argument(
        "--direct", action="store_true", help="save every edit inside the same commit"
    )
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error("port must be between 1 and 65535")
    if args.mode != "stock":
        sp.run(["cargo", "build", "--release", "--locked"], cwd=HERE, check=True)
    elif args.direct:
        parser.error("stock only supports folded batches")
    try:
        with serve(args.mode, args.data, args.port, args.direct) as (url, children):
            print(f"{args.mode} listening at {url}", flush=True)
            while all(p.poll() is None for p in children):
                time.sleep(0.2)
            raise SystemExit("a server exited")
    except KeyboardInterrupt:
        pass
