"""Run in a disposable directory holding minio, bench and ramdb-linux-x64/."""

import contextlib, json, os, secrets, socket, subprocess as sp, sys, tempfile, time
import signal
import urllib.request as http
from pathlib import Path

release = Path("ramdb-linux-x64").resolve()
runner = release / "run"
cases = [
    ("single", 1, 1),
    ("hot", 32, 1),
    ("many", 32, 32),
    ("read", 32, 32),
    ("mixed", 32, 32),
    ("wide", 32, 512),
]


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return "127.0.0.1:" + str(s.getsockname()[1])


def pin(cpus, *args):
    return ["taskset", "-c", cpus, *map(str, args)]


@contextlib.contextmanager
def child(cpus, env, *args):
    p = sp.Popen(
        pin(cpus, *args),
        start_new_session=True,
        env=env,
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    )
    try:
        yield p
    finally:
        if p.poll() is None:
            if args[0] == runner:
                p.terminate()
            else:
                os.killpg(p.pid, signal.SIGKILL)
        p.wait()


def ready(proc, url):
    for _ in range(500):
        if proc.poll() is not None:
            raise RuntimeError("process exited before " + url)
        try:
            with http.urlopen("http://" + url, timeout=1):
                return
        except OSError:
            time.sleep(0.02)
    raise RuntimeError("timeout " + url)


@contextlib.contextmanager
def lab(root, direct=False):
    (root / "store/objects").mkdir(parents=True)
    addr = port()
    key = secrets.token_hex(24)
    opts = dict(
        MINIO_ROOT_USER="benchuser",
        MINIO_ROOT_PASSWORD=key,
        MINIO_BROWSER="off",
        HOME=str(root),
    )
    with child(
        "0-7", opts, "./minio", "server", "--address", addr, root / "store"
    ) as store, child("16-23", {}, "./bench", "proxy", addr) as proxy:
        ready(store, addr + "/minio/health/ready")
        meter_addr = proxy.stdout.readline().strip()
        endpoint = "http://" + (addr if direct else meter_addr)

        def meter(ms=0):
            if direct:
                assert ms == 0
                return None
            print(ms, file=proxy.stdin, flush=True)
            return json.loads(proxy.stdout.readline())

        yield dict(
            AWS_ACCESS_KEY_ID="benchuser",
            AWS_SECRET_ACCESS_KEY=key,
            AWS_REGION="us-west-2",
            AWS_ENDPOINT=endpoint,
            AWS_ENDPOINT_URL_S3=endpoint,
            AWS_ALLOW_HTTP="true",
            WORKERD_CLUSTER_KEY=secrets.token_hex(32),
        ), meter


def admin(env, *args):
    return sp.check_output(
        [runner, *args],
        env=dict(env, AWS_POOL_MAX_IDLE_PER_HOST="0"),
        text=True,
        timeout=60,
    ).strip()


@contextlib.contextmanager
def launch(mode, path, env, position=None):
    path.mkdir()
    addr = port()
    if mode == "ramdb":
        with child(
            "8-15",
            dict(env, PORT=addr.split(":")[1], RAMDB_STATE_DIR=str(path)),
            runner,
            "start",
            position,
        ) as proc:
            if not proc.stdout.readline().startswith("Listening on"):
                raise RuntimeError("start failed")
            yield addr, proc
    else:
        cluster = port()
        with child(
            "8-15",
            env,
            release / "workerd",
            "serve",
            "--experimental",
            release / (mode + ".capnp"),
            "-s",
            "front=" + addr,
            "-d",
            "do-storage=" + str(path),
            "--cluster-addr",
            cluster,
        ) as proc:
            ready(proc, cluster + "/ready")
            yield addr, proc


def resources(proc):
    usage = [0, 0]
    files = 0
    for pid in [proc.pid] + [
        int(p)
        for p in Path(f"/proc/{proc.pid}/task/{proc.pid}/children").read_text().split()
    ]:
        info = Path(f"/proc/{pid}/stat").read_text().split()
        files += len(os.listdir(f"/proc/{pid}/fd"))
        usage[0] += int(info[13]) + int(info[14])
        usage[1] += int(info[23])
    return (
        usage[0] / os.sysconf("SC_CLK_TCK"),
        usage[1] * os.sysconf("SC_PAGE_SIZE") / 1048576,
        files,
    )


def send(row):
    print(json.dumps(row), flush=True)


def trial(root, base, meter, mode, block, delay, duration, phases=cases):
    prefix = f"{mode}-{block}-{delay}"
    env = dict(
        base,
        WORKERD_CLUSTER_BUCKET="s3://objects/" + prefix,
        RAMDB_BUCKET="objects",
        RAMDB_PREFIX=prefix,
    )
    fields = dict(mode=mode, block=block, delay=delay)
    meter()
    if mode == "ramdb":
        assert admin(env, "init", "empty") == "0:0"
    oracle = {}
    with launch(mode, root / prefix, env, "0:0") as (addr, app):
        for name, n, k in phases:
            meter(delay)
            with child("24-31", {}, "./bench", addr, name, n, k, duration) as client:
                assert client.stdout.readline().strip() == "seeded", (mode, name)
                cpu, _, _ = resources(app)
                seed = meter(delay)
                print("go", file=client.stdin, flush=True)
                row = json.loads(client.stdout.readline())
                assert client.wait() == 0
                cost = meter()
                after, rss, files = resources(app)
                oracle[name] = row.pop("totals")
                send(
                    dict(
                        **fields,
                        case=name,
                        clients=n,
                        keys=k,
                        **row,
                        s3=cost,
                        seed=seed,
                        cores=(after - cpu) / row["seconds"],
                        rss=rss,
                        files=files,
                    )
                )
            sp.run(
                pin("24-31", "./bench", addr, name, n, k, 0),
                input=json.dumps(oracle[name]),
                text=True,
                check=True,
                timeout=60,
            )
            assert app.poll() is None


def main():
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    duration, blocks = map(int, sys.argv[1:3])
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        root = Path(tmp).resolve()
        with lab(root, direct=sys.argv[3:] == ["direct"]) as (env, meter):
            for block in range(blocks):
                for delay in (
                    [0] if sys.argv[3:] == ["direct"] else map(int, sys.argv[3:])
                ):
                    for mode in (
                        ["stock", "ramdb"] if block % 2 == 0 else ["ramdb", "stock"]
                    ):
                        trial(root, env, meter, mode, block, delay, duration)


if __name__ == "__main__":
    main()
