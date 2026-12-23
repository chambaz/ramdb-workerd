"""New records, second update, then a live peer takeover or explicit cold restore."""

import contextlib, json, os, shutil, signal, subprocess as sp, sys, tempfile, time
import urllib.error
from http.client import RemoteDisconnected
import urllib.request as http
from pathlib import Path
from run import admin, child, lab, launch, pin, resources, send, trial


def kill(proc, mode):
    if mode == "ramdb":
        children = (
            Path(f"/proc/{proc.pid}/task/{proc.pid}/children").read_text().split()
        )
        paths = [
            arg.split("=", 1)[1][5:]
            for pid in children
            for arg in Path(f"/proc/{pid}/cmdline").read_bytes().decode().split("\0")
            if arg.startswith("front=unix:/tmp/ramdb-run-")
        ]
        assert len(paths) == 1 and Path(paths[0]).name == "http"
        scratch = Path(paths[0]).parent
        assert scratch.parent == Path("/tmp") and scratch.name.startswith("ramdb-run-")
    os.killpg(proc.pid, signal.SIGKILL)
    proc.wait()
    if mode == "ramdb":
        shutil.rmtree(scratch)


def first(addr):
    with http.urlopen("http://" + addr + "/set-0", timeout=40) as response:
        assert json.load(response) == {"count": 2}


def compare(root, base, meter, mode, block, delay, k, audit_only=False):
    prefix = f"{mode}-{block}-{delay}"
    env = dict(
        base,
        WORKERD_CLUSTER_BUCKET="s3://objects/" + prefix,
        RAMDB_BUCKET="objects",
        RAMDB_PREFIX=prefix,
    )
    fields = dict(mode=mode, block=block, delay=delay, keys=k)
    meter()
    if mode == "ramdb":
        assert admin(env, "init", "empty") == "0:0"
    with contextlib.ExitStack() as stack:
        addr, app = stack.enter_context(launch(mode, root / prefix, env, "0:0"))
        for step in (1, 2):
            with child("24-31", {}, "./bench", addr, "set", 32, k, -step) as client:
                assert client.stdout.readline().strip() == "seeded"
                meter(delay)
                before = resources(app)
                print("go", file=client.stdin, flush=True)
                row = json.loads(client.stdout.readline())
                assert client.wait() == 0
                cost = meter(delay)
                after = resources(app)
                assert row.pop("totals") == [step] * k
                send(
                    dict(
                        **fields,
                        case="pass" + str(step),
                        **row,
                        s3=cost,
                        rss=after[1],
                        files=after[2],
                        cores=(after[0] - before[0]) / row["seconds"],
                    )
                )
        meter(delay)
        if audit_only:
            sp.run(
                pin("24-31", "./bench", addr, "set", 32, k, 0),
                input=json.dumps([2] * k),
                text=True,
                check=True,
                timeout=60,
            )
            return
        if mode != "ramdb":
            target, peer = stack.enter_context(
                launch(mode, root / (prefix + "-new"), env)
            )
            first(target)  # Prove forwarding to the live instance before the failure.
        else:
            position = admin(env, "status")
            assert position.startswith("1:") and int(position.split(":")[1]) > 0
        meter(delay)
        t = time.monotonic()
        kill(app, mode)
        if mode == "ramdb":
            target, peer = stack.enter_context(
                launch(mode, root / (prefix + "-new"), env, position)
            )
        launched = time.monotonic() - t
        errors = {}
        while True:
            try:
                first(target)
                break
            except (urllib.error.HTTPError, RemoteDisconnected) as e:
                if mode == "ramdb" or time.monotonic() - t > 45:
                    raise
                status = (
                    "disconnect" if isinstance(e, RemoteDisconnected) else str(e.code)
                )
                errors[status] = errors.get(status, 0) + 1
                if status != "disconnect":
                    e.close()
                time.sleep(0.1)
        one = time.monotonic() - t
        initial = meter(delay)
        sp.run(
            pin("24-31", "./bench", target, "set", 32, k, 0),
            input=json.dumps([2] * k),
            text=True,
            check=True,
            timeout=120,
        )
        full = time.monotonic() - t
        verify = meter()
        with http.urlopen(
            http.Request("http://" + target + "/set-0", method="POST"), timeout=10
        ) as response:
            assert json.load(response) == {"count": 3}
        send(
            dict(
                **fields,
                case="recovery",
                launch_s=launched,
                first_s=one,
                full_s=full,
                transient=errors,
                first_s3=initial,
                verify_s3=verify,
                verified=k,
                next=3,
            )
        )


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        root = Path(tmp).resolve()
        with lab(root) as (env, meter):
            for block in range(int(sys.argv[2])):
                layout = sys.argv[3] if sys.argv[3] in ("packed", "peer") else None
                for delay in map(int, sys.argv[4:] if layout else sys.argv[3:]):
                    if layout == "peer":
                        compare(root, env, meter, "packed", block, delay, int(sys.argv[1]))
                        continue
                    if layout == "packed":
                        trial(root, env, meter, "packed", block, delay, 2500)
                        compare(
                            root,
                            env,
                            meter,
                            "packed",
                            f"fixed{block}",
                            delay,
                            int(sys.argv[1]),
                            audit_only=True,
                        )
                        continue
                    for mode in (
                        ["stock", "ramdb"] if block % 2 == 0 else ["ramdb", "stock"]
                    ):
                        compare(root, env, meter, mode, block, delay, int(sys.argv[1]))
