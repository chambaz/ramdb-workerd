import json, subprocess as sp, sys, tempfile, time
from pathlib import Path

from run import child, lab, launch, pin, release, resources, send


def trial(mode, n, size, seconds):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        root = Path(tmp).resolve()
        with lab(root) as (base, meter):
            env = dict(base, WORKERD_CLUSTER_BUCKET="s3://objects/test",
                       RAMDB_BUCKET="objects", RAMDB_PREFIX="test")
            info = dict(mode=mode, keys=n, size=size)
            t = time.monotonic()
            if mode == "ramdb":
                sp.run(pin("8-15", "./target/release/seed", n, size, root), check=True)
                pos = sp.check_output(pin("8-15", release / "objectd", "--init", "objects",
                                      "test", root / "copy", root / "local"), env=env, text=True)
                assert pos.strip() == "0:1"
            with launch(mode, root / "app", env, "0:1") as (addr, app):
                if mode == "stock":
                    sp.run(pin("24-31", "./load", addr, n, size, 0), check=True)
                send(dict(**info, phase="prepare", seconds=time.monotonic()-t, s3=meter()))
                with child("24-31", {}, "./load", addr, n, size, seconds) as client:
                    for phase in ("read", "matched", "mixed"):
                        before = resources(app)
                        meter()
                        print("go", file=client.stdin, flush=True)
                        row = json.loads(client.stdout.readline())
                        cost = meter()
                        after = resources(app)
                        assert phase == row["phase"]
                        send(dict(**info, **row, s3=cost, rss=after[1],
                                  cores=(after[0]-before[0])/row["seconds"]))
                    print("audit", file=client.stdin, flush=True)
                    assert client.stdout.readline().strip() == "verified"
                    assert client.wait() == 0
                    send(dict(**info, phase="verified"))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions")
    for mode in sys.argv[4:]:
        trial(mode, *map(int, sys.argv[1:4]))
