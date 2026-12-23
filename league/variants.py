"""Build Matchday controls and optional slow-commit probes outside the source tree."""

import argparse
import shutil
import subprocess
import tempfile
from pathlib import Path


def replace(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise RuntimeError(f"expected one {old!r} in {path}")
    path.write_text(text.replace(old, new))


def profile(ops):
    replace(ops / "local.rs", "..Config::default()", "collect_sync_stats: true, ..Config::default()")
    feed = ops / "feed.rs"
    replace(feed, "let mut drafts = Drafts::<T>::new();", """
    let started = std::time::Instant::now();
    let mut drafts = Drafts::<T>::new();""")
    commit = "commit(store, drafts, changed);"
    replace(feed, commit, commit + """
    let elapsed = started.elapsed().as_micros();
    if changed && elapsed >= 5000 {
        let stats = store.db.last_sync_stats().unwrap();
        eprintln!("{}", serde_json::json!({
            "lsn": stats.lsn, "calls": responses.len(), "group_us": elapsed,
            "sync_us": stats.total.as_micros(), "write_us": stats.write.as_micros(),
            "fdatasync_us": stats.fdatasync.as_micros(),
            "snapshot_at_return": store.db.stats().snapshot_in_progress,
        }));
    }""")


def build(tmp, trace):
    for path in ["ops/Cargo.toml", "league/Cargo.toml", "league/Cargo.lock", "league/index.html"]:
        target = tmp / path
        target.parent.mkdir(exist_ok=True)
        shutil.copyfile(Path("..") / path, target)
    for crate in ("ops", "league"):
        shutil.copytree(Path("..") / crate / "src", tmp / crate / "src")

    ops = tmp / "ops/src"
    if trace:
        profile(ops)
    for variant in (["profile-auto", "profile-control"] if trace else ["live-league", "control"]):
        if variant.endswith("control"):
            replace(ops / "local.rs", "self.db.snapshot_recommended()", "false")
        subprocess.run(["cargo", "build", "--release", "--locked", "--target-dir", tmp / "build"],
                       check=True, cwd=tmp / "league")
        dest = Path("target/release")
        dest.mkdir(parents=True, exist_ok=True)
        shutil.copy(tmp / "build/release/live-league", dest / variant)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        build(Path(directory), args.profile)
