"""Repeat the unmetered control for the single-DO layout."""
from pathlib import Path
import tempfile

from run import lab, trial

if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Use normal Python assertions")
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        root = Path(tmp).resolve()
        with lab(root, direct=True) as (env, meter):
            for block in range(2):
                trial(root, env, meter, "packed", block, 0, 2500)
