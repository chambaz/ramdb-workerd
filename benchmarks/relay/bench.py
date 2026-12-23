"""Run from a disposable directory containing the release, load and MinIO."""

import itertools, json, os, pathlib, secrets, socket, subprocess as sp, sys, tempfile, time, urllib.request as http
from contextlib import contextmanager

P = pathlib.Path
release = P("ramdb-linux-x64").resolve()


def free():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def on(cpus, *args):
    return ["taskset", "-c", cpus, *map(str, args)]


@contextmanager
def child(args, env):
    p = sp.Popen(args, env=env, stdout=sp.PIPE, text=True)
    try:
        yield p
    finally:
        p.terminate()
        try:
            p.wait(10)
        except sp.TimeoutExpired:
            p.kill()
            p.wait()
            raise


def cpu(pid):
    f = P("/proc", str(pid), "stat").read_text().split()
    return (int(f[13]) + int(f[14])) / os.sysconf("SC_CLK_TCK")


@contextmanager
def ingress(addr):
    if "--plain" in sys.argv:
        yield addr
        return
    with child(on("16-23", "./load", "proxy", addr), {}) as proxy:
        front = proxy.stdout.readline().strip()
        assert front.startswith("127.0.0.1:")
        yield front


def trial(root, env, mode, k, duration):
    target = root / ("case%d" % k)
    target.mkdir()
    env = dict(
        env, RAMDB_PREFIX="benchmark/" + str(k), RAMDB_STATE_DIR=str(target / "state")
    )
    exe = release / "run"
    if mode == "direct":
        env["RAMDB_HTTP_DIR"] = str(target / "in")
        addr = str(target / "in/http.sock")
    elif mode == "relay-unix":
        exe = release / "relay-unix"
        addr = str(target / "relay.sock")
        env["BENCH_SOCKET"] = addr
    else:
        env["PORT"] = str(free())
        addr = "127.0.0.1:" + env["PORT"]

    def run(*args):
        return sp.check_output(
            [exe, *args],
            env=dict(env, AWS_POOL_MAX_IDLE_PER_HOST="0"),
            text=True,
            timeout=30,
        ).strip()

    assert run("init", "empty") == "0:0"
    with child(on("8-15", exe, "start", "0:0"), env) as server:
        line = server.stdout.readline().strip()
        assert line.startswith("Listening on"), line
        with ingress(addr) as front:
            assert (
                sp.check_output(
                    on(
                        "24-31",
                        "curl",
                        "-fsS",
                        "--max-time",
                        "5",
                        "-X",
                        "POST",
                        *(
                            ["--unix-socket", front, "http://localhost/kudos/seed"]
                            if front.startswith("/")
                            else ["http://" + front + "/kudos/seed"]
                        ),
                    )
                )
                == b'{"count":1}'
            )
            for kind, clients in [
                ("http", 1),
                ("http", 32),
                ("sqlite", 16),
                ("read", 32),
                ("write", 32),
            ]:
                before = cpu(server.pid)
                row = json.loads(
                    sp.check_output(
                        on("24-31", "./load", "client", front, kind, clients, duration),
                        timeout=30,
                    )
                )
                row.update(
                    mode=mode,
                    trial=k,
                    block=k // 3,
                    launcher_cpu_s=cpu(server.pid) - before,
                )
                print(json.dumps(row), flush=True)
            assert server.poll() is None
    assert not (target / "in").exists()
    assert run("status").startswith("1:")


def main():
    if not __debug__:
        sys.exit("Run with assertions enabled.")
    duration = sys.argv[1] if len(sys.argv) > 1 else "2s"
    blocks = int(sys.argv[2]) if len(sys.argv) > 2 else 6
    with tempfile.TemporaryDirectory(dir="/var/tmp", prefix="relay-") as tmp:
        root = P(tmp)
        (root / "store/benchstore").mkdir(parents=True)
        port = free()
        env = dict(
            AWS_REGION="us-west-2",
            AWS_ACCESS_KEY_ID="localtest",
            AWS_SECRET_ACCESS_KEY=secrets.token_hex(20),
            AWS_ALLOW_HTTP="true",
            AWS_ENDPOINT=f"http://127.0.0.1:{port}",
            RAMDB_BUCKET="benchstore",
        )
        server = dict(
            MINIO_ROOT_USER=env["AWS_ACCESS_KEY_ID"],
            MINIO_ROOT_PASSWORD=env["AWS_SECRET_ACCESS_KEY"],
            MINIO_BROWSER="off",
            HOME=tmp,
        )
        with child(
            on(
                "0-7",
                "./minio",
                "server",
                "--address",
                f"127.0.0.1:{port}",
                root / "store",
            ),
            server,
        ) as store:
            for i in range(120):
                assert store.poll() is None
                try:
                    with http.urlopen(
                        env["AWS_ENDPOINT"] + "/minio/health/ready", timeout=1
                    ):
                        break
                except OSError:
                    time.sleep(0.1)
            else:
                raise RuntimeError("bucket unavailable")
            for block, order in enumerate(
                itertools.permutations(["tcp", "direct", "relay-unix"])
            ):
                if block >= blocks:
                    break
                for j, mode in enumerate(order):
                    trial(root, env.copy(), mode, block * 3 + j, duration)


if __name__ == "__main__":
    main()
