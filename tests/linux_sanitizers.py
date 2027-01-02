"""Regression checks for the optional Linux sanitizer runner."""
from contextlib import redirect_stdout
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
import linux_sanitizers as runner


class LinuxSanitizers(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.work = self.root / "work"
        self.work.mkdir()
        for name in runner.FILES:
            path = self.root / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(b"fixture")
        self.files = dict.fromkeys(runner.FILES, hashlib.sha256(b"fixture").hexdigest())

    def environment(self, version):
        with patch.object(runner, "FILES", self.files), redirect_stdout(io.StringIO()), \
                patch.object(sp, "check_output", return_value=version):
            return runner.node_environment(self.root, self.work)

    def test_select_node_and_headers_together(self):
        old = os.environ.copy()
        env = self.environment(b"v22.24.0 127\n")
        self.assertEqual(os.environ, old)
        self.assertEqual(Path(env["NODE_INCLUDE_DIR"]), self.root / "include/node")
        self.assertEqual((self.work / "node").resolve(), self.root / "bin/node")
        self.assertEqual(shutil.which("bun", path=env["PATH"]), shutil.which("bun"))

    def test_wrong_binary_or_header_rejected_before_execution(self):
        for name in self.files:
            with self.subTest(name=name):
                path = self.root / name
                path.write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, name):
                    self.environment(b"v22.24.0 127")
                path.write_bytes(b"fixture")

    def test_wrong_abi(self):
        with self.assertRaisesRegex(ValueError, "ABI"):
            self.environment(b"v22.24.0 137")

    def test_shutdown_failure_after_success(self):
        markers = ["Node OK"]
        self.assertTrue(runner.passed(0, "Node OK\n", markers))
        self.assertFalse(runner.passed(1, "Node OK\n", markers))
        self.assertFalse(runner.passed(0, "Node OK\nERROR: LeakSanitizer: leak", markers))
        self.assertFalse(runner.passed(0, "Node OK\nWARNING: ThreadSanitizer: race", markers))

    def test_worker_failure_despite_clean_addon(self):
        startup = sp.CompletedProcess([], 0, "startup OK\n")
        worker = sp.CompletedProcess([], 0, "worker OK\n")
        race = sp.CompletedProcess([], 66, "worker OK\n")
        with patch.object(sp, "check_output", return_value=str(Path(__file__).resolve())), \
                patch.object(sp, "run", side_effect=[startup, worker, startup, race]) as start, \
                patch.object(sp, "Popen") as run, redirect_stdout(io.StringIO()):
            suite = run.return_value.__enter__.return_value
            suite.returncode = 0
            suite.stdout = io.StringIO("Node OK\nthread Python ABI passed including traps\n"
                                      "thread Bun ABI passed including traps\n"
                                      "thread Node ABI passed including traps\n"
                                      "thread apps/onebrc.sd passed\n")
            self.assertFalse(runner.check("thread", "deep", {}, [("work.cjs", "worker OK")]))
            self.assertEqual(start.call_args_list[1].args[0], ["node", "work.cjs"])
            self.assertEqual(start.call_args_list[3].args[0], ["bun", "work.cjs"])
            run.assert_called_once()

    def test_failed_startup_does_not_hide_other_host_or_suite(self):
        lines = ["Node OK", "thread Python ABI passed including traps",
                 "thread Bun ABI passed including traps", "thread Node ABI passed including traps",
                 "thread apps/onebrc.sd passed"]
        success = sp.CompletedProcess([], 0, "startup OK\n")
        failure = sp.CompletedProcess([], 66, "startup OK\n")
        with patch.object(sp, "check_output", return_value=str(Path(__file__).resolve())), \
                patch.object(sp, "run") as start, patch.object(sp, "Popen") as run, \
                redirect_stdout(io.StringIO()):
            proc = run.return_value.__enter__.return_value
            proc.returncode = 0
            for hosts, output, expected in [
                ([success, success], lines, True),
                ([failure, success], lines, False),
                ([success, sp.TimeoutExpired("bun", 45)], lines, False),
                ([success, success], lines[:-1], False),
                ([success, success], [line for line in lines if "Bun" not in line], False),
                ([success, success], [*lines, "Node sanitizer skipped"], False),
            ]:
                start.side_effect = hosts
                proc.stdout = io.StringIO("\n".join(output))
                self.assertEqual(runner.check("thread", "deep", {}), expected)
                self.assertEqual([call.args[0][0] for call in start.call_args_list], ["node", "bun"])
                run.assert_called_once()
                self.assertNotIn("--ffi-only", run.call_args.args[0])
                start.reset_mock()
                run.reset_mock()


if __name__ == "__main__":
    unittest.main()
