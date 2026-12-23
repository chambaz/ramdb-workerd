"""Runs over SSH as root on a dedicated Ubuntu VM. Never execute app code as root."""
import fcntl
import json
import os
from pathlib import Path
import platform
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tarfile
import tempfile
import time

ROOT = Path("/opt/ramdb-worker")
APP = "ramdb-app.service"
WEB = "ramdb-https.service"
CA = Path("/var/lib/ramdb-https/caddy/pki/authorities/local/root.crt")
ENV = ROOT / "bucket.env"
CURRENT = ROOT / "current"
CONFIG = ROOT / "ramdb.json"
ALLOWED = {"AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN",
           "AWS_ENDPOINT", "AWS_ALLOW_HTTP", "AWS_POOL_MAX_IDLE_PER_HOST"}


def run(*args, capture=False):
    result = subprocess.run(args, check=True, text=True, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE if capture else None)
    if capture:
        return result.stdout.strip()


def setup(*args):
    result = subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    if result.returncode:
        sys.exit(result.stdout[-1500:])


def check(condition, message):
    if not condition:
        sys.exit(message)


def parse(cfg, settings):
    check(not set(cfg) - {"domain", "tls", "bucket", "prefix", "region"},
          "Unknown ramdb.json field")
    check(cfg.get("tls", "public") in ("internal", "public"), "Invalid tls mode")
    for field, pattern in {
        "domain": r"(?:[a-z0-9][a-z0-9-]{0,62}\.)+[a-z][a-z0-9-]{1,62}",
        "region": r"[a-z0-9-]+",
        "bucket": r"[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]",
        "prefix": r"[A-Za-z0-9_-]+(?:/[A-Za-z0-9_-]+)*",
    }.items():
        check(isinstance(cfg.get(field), str) and re.fullmatch(pattern, cfg[field]), f"Invalid ramdb.json {field}")
    env = {"RAMDB_BUCKET": cfg["bucket"], "RAMDB_PREFIX": cfg["prefix"],
           "AWS_REGION": cfg["region"]}
    for line in (settings or "").splitlines():
        if not line or line.startswith("#"):
            continue
        key, _, value = line.partition("=")
        check(key in ALLOWED and key not in env and re.fullmatch(r"[A-Za-z0-9._~:/?%+=-]+", value),
              "Invalid, duplicate or unsupported --env-file setting")
        env[key] = value
    return "".join(f"{k}={v}\n" for k, v in env.items())


def stage(size):
    # Limit extraction to the exact files emitted by build.mjs.
    with tempfile.TemporaryFile(dir=ROOT) as stream:
        shutil.copyfileobj(sys.stdin.buffer, stream)
        check(stream.tell() == size, "Incomplete upload")
        stream.seek(0)
        directory = Path(tempfile.mkdtemp(dir=ROOT, prefix="release-"))
        try:
            with tarfile.open(fileobj=stream, mode="r:gz") as tar:
                for name in ("run", "workerd", "objectd", "app.bin"):
                    item = tar.getmember("ramdb-linux-x64/" + name)
                    check(item.isfile(), "Bad archive member")
                    with (directory / name).open("xb") as dest:
                        shutil.copyfileobj(tar.extractfile(item), dest)
                    (directory / name).chmod(0o644 if name == "app.bin" else 0o755)
            directory.chmod(0o755)
            return directory
        except BaseException:
            shutil.rmtree(directory)
            raise


def provision(cfg, env):
    if not CONFIG.exists():
        check(not shutil.which("caddy") and not Path("/etc/caddy").exists(),
              "Use a dedicated fresh VM without an existing Caddy installation")
        for port in (80, 443, 8787):
            with socket.socket() as probe:
                probe.bind(("", port))
        subprocess.run(["systemd-sysusers", "-"], check=True, text=True,
                       input='u ramdb-app - "RamDB Worker" /var/lib/ramdb-app\n')
        # Publish the settings marker last. An interrupted first setup can
        # replace the uncommitted env file before any bucket operation.
        for path, content in ((ENV, env), (CONFIG, json.dumps(cfg))):
            with tempfile.NamedTemporaryFile(mode="w", dir=ROOT, delete=False) as f:
                f.write(content)
            os.replace(f.name, path)
    # Prevent the package from starting its example site on port 80.
    if not shutil.which("caddy"):
        print("Installing Caddy on the VM...", flush=True)
        setup("systemctl", "mask", "caddy.service")
        setup("apt-get", "-qq", "update")
        setup("env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "-qq", "-y",
            "--no-install-recommends", "install", "caddy")
    tls = "tls internal" if cfg.get("tls") == "internal" else ""
    path = ROOT / "Caddyfile"
    path.write_text("""{
    admin off
    skip_install_trust
    grace_period 15s
}
https://%s {
    %s
    reverse_proxy 127.0.0.1:8787
}
""" % (cfg["domain"], tls))
    setup("runuser", "-u", "caddy", "--", "caddy", "validate", "--config", path)


def running(unit):
    return run("systemctl", "show", "-p", "ActiveState", "--value", unit, capture=True)


def owner(*args):
    return run("systemd-run", "--quiet", "--pipe", "--wait", "--collect",
               "--uid=ramdb-app", "-p", "EnvironmentFile=" + str(ENV),
               CURRENT / "run", *args, capture=True)


def stop():
    for unit in (WEB, APP):
        if running(unit) not in ("inactive", "failed"):
            run("systemctl", "stop", unit)


def start(release, position, cfg):
    # Transient units disappear on reboot. Only the caller can authorize a claim.
    run("systemd-run", "--quiet", "--unit=" + APP, "--collect", "--service-type=notify",
        "--uid=ramdb-app", "-p", "EnvironmentFile=" + str(ENV),
        "-p", "StateDirectory=ramdb-app", "-p", "StateDirectoryMode=0700",
        "-p", "TimeoutStartSec=5min", "-p", "PrivateTmp=yes",
        "-E", "RAMDB_STATE_DIR=/var/lib/ramdb-app",
        release / "run", "start", position)
    run("systemd-run", "--quiet", "--unit=" + WEB, "--collect", "--service-type=exec",
        "-p", "BindsTo=" + APP, "-p", "After=" + APP,
        "--uid=caddy", "-p", "StateDirectory=ramdb-https",
        "-E", "XDG_DATA_HOME=/var/lib/ramdb-https", "-p", "PrivateTmp=yes",
        "-p", "AmbientCapabilities=CAP_NET_BIND_SERVICE",
        "/usr/bin/caddy", "run", "--config", ROOT / "Caddyfile")
    # Verify TLS locally without executing a possibly mutating Worker handler.
    domain = cfg["domain"]
    ca = CA if cfg.get("tls") == "internal" else None
    deadline = time.monotonic() + 90
    while True:
        check(running(APP) == running(WEB) == "active", "Service exited during startup")
        try:
            ctx = ssl.create_default_context(cafile=ca)
            with socket.create_connection(("127.0.0.1", 443), 3) as raw:
                with ctx.wrap_socket(raw, server_hostname=domain):
                    break
        except OSError:
            if time.monotonic() > deadline:
                sys.exit("HTTPS not verified. Inspect ramdb-https logs and DNS.")
            time.sleep(1)
    print(f"Ready at https://{domain} ({release.name})")


def main(request):
    os_info = platform.freedesktop_os_release()
    check(os_info.get("ID") == "ubuntu" and os_info.get("VERSION_ID") == "24.04"
          and platform.machine() == "x86_64", "Use Ubuntu 24.04 x64")
    ROOT.mkdir(mode=0o755, exist_ok=True)
    with (ROOT / "deploy.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            sys.exit("Another deployment is running")
        cmd = request["command"]
        if cmd == "ca":
            check(json.loads(CONFIG.read_text()).get("tls") == "internal", "Public TLS")
            print(CA.read_text(), end="")
            return
        if cmd in ("stop", "status"):
            check(CURRENT.exists(), "No release installed")
            if cmd == "stop":
                stop()
            cfg = json.loads(CONFIG.read_text())
            print(cfg["domain"], cfg["bucket"] + "/" + cfg["prefix"])
            print("Local processes: app", running(APP), "https", running(WEB))
            print("Process status does not establish ownership.")
            print("Bucket position", owner("status"))
            return
        check(cmd == "deploy", "Unknown command")
        cfg, at = request["config"], request["at"]
        env = parse(cfg, request.get("settings"))
        if CONFIG.exists():
            check(json.loads(CONFIG.read_text()) == cfg, "Host belongs to another configuration")
            if request.get("settings") is not None:
                check(ENV.read_text() == env, "Host settings differ. Stop and edit /opt/ramdb-worker/bucket.env on the VM.")
        active = any(running(unit) != "inactive" for unit in (APP, WEB))
        check(at is not None or not active, "Cannot initialize over a running service")
        release = stage(request["size"])
        try:
            print("Checking Worker startup...", flush=True)
            run("systemd-run", "--quiet", "--wait", "--pipe", "--collect",
                "-p", "DynamicUser=yes", "-p", "RuntimeMaxSec=30s", release / "run", "check")
            provision(cfg, env)
            if active:
                # Avoid disrupting a running app for an already stale upgrade.
                # Only objectd can decide ownership at the actual claim.
                check(owner("status") == at, "Position changed. Drain writes and check status.")
                stop()
            temp = ROOT / ("link-" + release.name)
            temp.symlink_to(release)
            temp.replace(CURRENT)
        except BaseException:
            shutil.rmtree(release)
            raise
        if at is None:
            check(owner("init", "empty") == "0:0", "Unexpected initial position")
            at = "0:0"
        start(release, at, cfg)


if __name__ == "__main__":
    try:
        main(json.loads(sys.stdin.buffer.readline()))
    except (OSError, subprocess.CalledProcessError, tarfile.TarError) as exc:
        sys.exit(f"VM operation failed: {exc}")
