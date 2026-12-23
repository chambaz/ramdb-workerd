"""Exercise the SSH helper without modifying the host or invoking sudo."""
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch, Mock

spec = importlib.util.spec_from_file_location("deploy", Path(__file__).parents[1] / "npm/vm.py")
vm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vm)
CFG = dict(domain="counter.test", region="us-west-2", bucket="demo", prefix="app", tls="internal")


class Deploy(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.enterContext(patch.multiple(vm, ROOT=root, CONFIG=root/"ramdb.json",
                                         CURRENT=root/"current", ENV=root/"bucket.env"))
        self.enterContext(patch.object(vm.platform, "freedesktop_os_release",
                                       return_value={"VERSION_ID": "24.04", "ID": "ubuntu"}))
        self.enterContext(patch.object(vm.platform, "machine", return_value="x86_64"))

    def test_settings(self):
        for env in ("PORT=4000", "AWS_ENDPOINT=x\nAWS_ENDPOINT=y",
                    "AWS_REGION=us", "AWS_ACCESS_KEY_ID='broken'"):
            with self.assertRaises(SystemExit):
                vm.parse(CFG, env)
        with self.assertRaises(SystemExit):
            vm.parse(dict(CFG, domain="a.test\nother"), "")

    def test_provision(self):
        with (patch.object(vm.socket, "socket"), patch.object(vm.subprocess, "run"),
              patch.object(vm, "setup"), patch.object(vm.shutil, "which", return_value=None),
              patch.object(Path, "exists", return_value=False)):
            vm.provision(CFG, vm.parse(CFG, "AWS_ACCESS_KEY_ID=fake"))
        self.assertEqual(vm.ENV.stat().st_mode & 0o777, 0o600)
        self.assertNotIn("fake", vm.CONFIG.read_text())
        self.assertNotIn("fake", (vm.ROOT / "Caddyfile").read_text())

    def test_short_upload(self):
        with patch.object(vm.sys, "stdin", Mock(buffer=io.BytesIO(b"partial"))):
            with self.assertRaisesRegex(SystemExit, "Incomplete"):
                vm.stage(42)

    def test_bad_worker_keeps_live_release(self):
        vm.CONFIG.write_text(json.dumps(CFG))
        vm.CURRENT.symlink_to("previous")
        candidate = vm.ROOT/"candidate"
        candidate.mkdir()
        def reject(*args):
            self.assertEqual(args[-2:], (candidate/"run", "check"))
            raise vm.subprocess.CalledProcessError(1, "check")
        with (patch.object(vm, "stage", return_value=candidate),
              patch.object(vm, "running", return_value="active"),
              patch.object(vm, "run", side_effect=reject),
              patch.object(vm, "provision") as provision,
              patch.object(vm, "owner", return_value="1:4"),
              patch.object(vm, "stop") as stop, patch.object(vm, "start") as start):
            with self.assertRaises(vm.subprocess.CalledProcessError):
                vm.main(dict(command="deploy", config=CFG, at="1:4", size=1))
            provision.assert_not_called()
            stop.assert_not_called()
            start.assert_not_called()
            self.assertFalse(candidate.exists())
            self.assertEqual(vm.CURRENT.readlink(), Path("previous"))

    def test_upgrade(self):
        vm.CONFIG.write_text(json.dumps(CFG))
        with (patch.object(vm, "stage", side_effect=lambda _: Path(tempfile.mkdtemp(dir=vm.ROOT))),
              patch.object(vm, "running", return_value="active"),
              patch.object(vm, "provision"), patch.object(vm, "run"), patch.object(vm, "owner", return_value="1:4"),
              patch.object(vm, "stop") as stop, patch.object(vm, "start") as start):
            for at in (None, "1:2"):
                with self.assertRaises(SystemExit):
                    vm.main(dict(command="deploy", config=CFG, at=at, size=1))
            stop.assert_not_called()
            start.assert_not_called()
            start.side_effect = OSError("lost reply")
            with self.assertRaises(OSError):
                vm.main(dict(command="deploy", config=CFG, at="1:4", size=1))
            stop.assert_called_once()
            start.assert_called_once_with(vm.CURRENT.resolve(), "1:4", CFG)


if __name__ == "__main__":
    unittest.main()
