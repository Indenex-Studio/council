"""The synthetic sign-in CLI and its status cases (docs/account-provider-compatibility.md)."""
import json
import os
import signal
import subprocess
import tempfile
import unittest
from pathlib import Path

FAKES = Path(__file__).resolve().parents[2] / "src-tauri/tests/fakes"
CASES = json.loads((FAKES / "account_status_cases.json").read_text())


def classify(kind, code, out, err):
    """The status rules the document gives, as a reference for the app's own."""
    if kind == "claude":
        try:
            v = json.loads(out[out.index("{"):])
        except ValueError:
            return "unknown"
        if v.get("loggedIn") is False:
            return "signed_out"
        if v.get("loggedIn") is not True:
            return "unknown"
        method = v.get("authMethod")
        if method == "claude.ai":
            return "subscription"
        return "other_method" if method in ("api_key", "api_key_helper", "oauth_token", "third_party") else "unknown"
    lines = [l.strip().lower() for l in (out + "\n" + err).splitlines()]
    if code == 0 and "logged in using chatgpt" in lines:
        return "subscription"
    if code == 0 and any(l.startswith("logged in using an api key") for l in lines):
        return "other_method"
    return "signed_out" if code != 0 and "not logged in" in lines else "unknown"


class AccountFakes(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.home = Path(t.name)
        for kind in ("claude", "codex"):
            (self.home / f".{kind}").mkdir()
            (self.home / kind).symlink_to(FAKES / "fake_account_cli.py")

    def env(self, **more):
        return {"PATH": os.environ["PATH"], "HOME": str(self.home), **more}

    def say(self, name, value):
        (self.home / name).write_text(value)

    def run_cli(self, kind, *args, **env):
        r = subprocess.run([self.home / kind, *args], env=self.env(**env), stdin=subprocess.DEVNULL,
                           capture_output=True, text=True, timeout=20)
        return r.returncode, r.stdout, r.stderr

    def status(self, kind, **env):
        args = ("auth", "status", "--json") if kind == "claude" else ("login", "status")
        return classify(kind, *self.run_cli(kind, *args, **env))

    def login(self, kind, **env):
        return self.run_cli(kind, *(("auth", "login") if kind == "claude" else ("login",)), **env)[0]

    def test_every_status_case_is_classified(self):
        for kind in ("claude", "codex"):
            for name, case in CASES[kind].items():
                with self.subTest(kind=kind, case=name):
                    self.say("status", name)
                    self.assertEqual(self.status(kind), case["expect"])

    def test_success_and_isolated_profiles(self):
        for kind, var in (("claude", "CLAUDE_CONFIG_DIR"), ("codex", "CODEX_HOME")):
            with self.subTest(kind=kind):
                other = self.home / f".{kind}-two"
                other.mkdir()
                self.assertEqual(self.login(kind, **{var: str(other)}), 0)
                self.assertEqual(self.status(kind, **{var: str(other)}), "subscription")
                self.assertEqual(self.status(kind), "signed_out")

    def test_exit_code_and_status_are_both_needed(self):
        self.login("claude")
        # An earlier sign-in still reads as signed in after a failed one.
        self.say("login", "denied")
        self.assertEqual((self.login("claude"), self.status("claude")), (1, "subscription"))
        # And exit 0 alone proves nothing.
        self.say("login", "claims_success")
        self.assertEqual((self.login("codex"), self.status("codex")), (0, "signed_out"))
        self.say("login", "api_key")
        self.assertEqual((self.login("codex"), self.status("codex")), (0, "other_method"))

    def test_environment_credentials_hide_the_stored_sign_in(self):
        self.login("claude")
        self.assertEqual(self.status("claude", ANTHROPIC_API_KEY="fixture"), "other_method")
        self.assertEqual(self.status("claude"), "subscription")
        calls = (self.home / "calls").read_text()
        self.assertIn("ANTHROPIC_API_KEY", calls)
        self.assertNotIn("fixture", calls)

    def test_cancel_then_retry(self):
        for kind in ("claude", "codex"):
            with self.subTest(kind=kind):
                self.say("login", "wait")
                args = ["auth", "login"] if kind == "claude" else ["login"]
                with subprocess.Popen([self.home / kind, *args], env=self.env(), stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, text=True, start_new_session=True) as child:
                    self.assertIn("https://signin.example.invalid/", child.stdout.readline())
                    os.killpg(child.pid, signal.SIGTERM)
                    self.assertNotEqual(child.wait(10), 0)
                self.assertEqual(self.status(kind), "signed_out")
                self.say("login", "success")
                self.assertEqual((self.login(kind), self.status(kind)), (0, "subscription"))


if __name__ == "__main__":
    unittest.main()
