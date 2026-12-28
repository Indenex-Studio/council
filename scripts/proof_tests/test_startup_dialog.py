"""Run the real entry point with just two synthetic tools on PATH, no display or bus."""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock


SCRIPT = Path(__file__).resolve().parents[1] / "council-startup-dialog.py"
spec = importlib.util.spec_from_file_location("startup_dialog", SCRIPT)
dialog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(dialog)

TOOL = """
import json, os, sys, time
from pathlib import Path
home = Path(os.environ["HOME"])
with (home / "calls").open("a") as out:
    print(json.dumps([Path(sys.argv[0]).name, *sys.argv[1:]]), file=out)
steps = home / "answers"
answer, *rest = steps.read_text().splitlines()
steps.write_text("".join(s + "\\n" for s in rest))
if answer == "hang":
    time.sleep(30)
if answer.startswith("shown"):
    print("winId: 2097163", flush=True)
sys.exit(int(answer[-1]))
"""


class StartupDialog(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.env = {"HOME": str(self.home), "PATH": str(self.home), "LANG": "C.UTF-8"}
        self.log = self.home / ".local/state/council/startup/startup-20261227T092345-123456-23.log"
        self.log.parent.mkdir(mode=0o700, parents=True)
        for program in ("kdialog", "notify-send"):
            tool = self.home / program
            tool.write_text(f"#!{sys.executable}\n" + TOOL)
            tool.chmod(0o700)

    def report(self, *entries):
        self.log.write_text("".join(json.dumps(entry) + "\n" for entry in entries))
        self.log.chmod(0o600)

    def invoke(self, reason, *answers, expected=0):
        (self.home / "answers").write_text("\n".join(answers))
        result = subprocess.run([sys.executable, "-B", str(SCRIPT), "--diagnostics", str(self.log), "--reason", reason],
                                env=self.env, capture_output=True, timeout=5)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (expected, b"", b""))
        self.assertEqual((self.home / "answers").read_text(), "")
        calls = [json.loads(line) for line in (self.home / "calls").read_text().splitlines()]
        self.assertNotIn(str(self.home), str(calls))
        return calls

    def test_retry_only_after_visible_button(self):
        calls = self.invoke("container_start_failed", "shown0", expected=10)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][0], "kdialog")
        self.assertIn("--print-winid", calls[0])
        self.assertIn("Retry", calls[0])
        self.assertIn("Close", calls[0])

    def test_diagnostics_and_back_keep_outer_actions(self):
        reason = "storage_mount_failure"
        self.report(dict(stage="begin", attempt=1, elapsed_ms=0),
                    dict(stage="start_failed", reason=reason, exit_code=125),
                    dict(stage="result", attempt=1, elapsed_ms=700, reason=reason, result="failed"))
        first, details, back = self.invoke(reason, "shown1", "shown1", "shown2")
        self.assertEqual(first, back)
        self.assertIn("temporary file", first[-1])
        self.assertIn("Exit code 125", details[-1])
        self.assertIn("ENOENT", details[-1])
        for view in (first, details):
            self.assertEqual(view[view.index("--yes-label") + 1], "Retry")
            self.assertEqual(view[view.index("--cancel-label") + 1], "Close")
            self.assertIn("Startup Diagnostics", view[view.index("--no-label") + 1])
            self.assertEqual(view[-1].count("<tr>"), 5)

    def test_only_current_attempt_and_no_raw_text(self):
        reason = "container_init_timeout"
        hidden = '<img src="file:///secret"> $(touch injected) \x1b[2J'
        self.report(dict(stage="begin", elapsed_ms=0, attempt=1),
                    dict(stage="container", state="running"),
                    dict(stage="result", result="failed", reason=reason, elapsed_ms=120000, attempt=1),
                    dict(stage="begin", elapsed_ms=125000, attempt=2),
                    dict(stage="container", state=hidden),
                    dict(stage="result", result="failed", reason=reason, elapsed_ms=126500, attempt=2, log=hidden))
        first, details = self.invoke(reason, "shown1", "shown0", expected=10)
        self.assertIn("Startup timed out", first[-1])
        self.assertIn("1.5 seconds", details[-1])
        self.assertNotIn("Running", details[-1])
        self.assertNotIn("secret", str(details))
        self.assertNotIn("injected", str(details))

    def test_missing_report_does_not_block_close(self):
        first, details = self.invoke("unrecognized_case", "shown1", "shown2")
        self.assertNotIn("unrecognized_case", str(first))
        self.assertIn("Startup Diagnostics unavailable", details[-1])

    def test_invalid_arguments_never_call_a_program(self):
        args = ["--diagnostics", str(self.log), "--reason", "podman_error"]
        with mock.patch.object(dialog, "ask") as ask:
            for bad in ([], args + ["extra"], args[:2] * 2, args[:3] + ["--help"],
                        args[:3] + ["echo\nsecret"], args[:3] + ["unsafe;name"],
                        args[:3] + ["<b>text</b>"], ["--diagnostics", "relative"] + args[2:]):
                self.assertEqual(dialog.main(bad), 2)
            ask.assert_not_called()

    def test_missing_kdialog_uses_fixed_notification(self):
        (self.home / "kdialog").unlink()
        (notice,) = self.invoke("container_init_timeout", "0")
        self.assertEqual(notice[0], "notify-send")
        self.assertIn("application menu", notice[-1])
        self.assertIn("critical", notice)

    def test_no_show_event_means_no_retry_or_endless_toggle(self):
        (self.home / "notify-send").unlink()
        (call,) = self.invoke("podman_error", "1", expected=1)
        self.assertEqual(call[0], "kdialog")

    def test_false_success_and_failed_notification_defer_to_launcher(self):
        calls = self.invoke("podman_error", "0", "1", expected=1)
        self.assertEqual([c[0] for c in calls], ["kdialog", "notify-send"])

    def test_stuck_helper_before_show_cannot_hold_up_recovery(self):
        (self.home / "answers").write_text("hang\n0")
        with mock.patch.dict(os.environ, self.env, clear=True), mock.patch.object(dialog, "SHOW_TIMEOUT", 0.3):
            self.assertEqual(dialog.main(["--reason", "podman_missing", "--diagnostics", str(self.log)]), 0)
        self.assertIn("notify-send", (self.home / "calls").read_text())
