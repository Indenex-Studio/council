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


VARS = {"claude": "CLAUDE_CONFIG_DIR", "codex": "CODEX_HOME"}
CODEX_OTHER = {"logged in using access token", "logged in using personal access token",
               "logged in using workload identity", "logged in using amazon bedrock api key",
               "logged in using amazon bedrock aws access keys"}


def classify(kind, folder, code, out, err):
    """The status rules the document gives, as a reference for the app's own."""
    if kind == "claude":
        try:
            v = json.loads(out[out.index("{"):])
        except ValueError:
            return "unknown"
        # It must be about the profile that was asked for.
        said = v.get("configDirectory")
        if not isinstance(said, str) or os.path.realpath(said) != os.path.realpath(folder):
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
    if code == 0 and any(l.startswith("api key configured") or l in CODEX_OTHER for l in lines):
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
        folder = env.get(VARS[kind], self.home / f".{kind}")
        return classify(kind, folder, *self.run_cli(kind, *args, **env))

    def login(self, kind, **env):
        return self.run_cli(kind, *(("auth", "login") if kind == "claude" else ("login",)), **env)[0]

    def test_every_status_case_is_classified(self):
        for kind in ("claude", "codex"):
            for name, case in CASES[kind].items():
                with self.subTest(kind=kind, case=name):
                    self.say("status", name)
                    self.assertEqual(self.status(kind), case["expect"])

    def test_success_and_isolated_profiles(self):
        for kind, var in VARS.items():
            with self.subTest(kind=kind):
                other = self.home / f".{kind}-two"
                other.mkdir()
                self.assertEqual(self.login(kind, **{var: str(other)}), 0)
                self.assertEqual(self.status(kind, **{var: str(other)}), "subscription")
                self.assertEqual(self.status(kind), "signed_out")

    def test_exit_code_and_status_are_both_needed(self):
        # Claude's earlier sign-in still reads as signed in after a failed one. Codex has cleared its own.
        for kind, after in (("claude", "subscription"), ("codex", "signed_out")):
            for failure in ("denied", "not_saved"):
                with self.subTest(kind=kind, failure=failure):
                    self.say("login", "success")
                    self.login(kind)
                    self.say("login", failure)
                    self.assertEqual((self.login(kind), self.status(kind)), (1, after))
        # And exit 0 alone proves nothing.
        self.say("login", "claims_success")
        self.assertEqual((self.login("codex"), self.status("codex")), (0, "signed_out"))

    def test_every_sign_in_that_stores_something(self):
        for kind in VARS:
            for word, after in (("success", "subscription"), ("second_account", "subscription"),
                                ("api_key", "other_method")):
                with self.subTest(kind=kind, word=word):
                    self.say("login", word)
                    self.assertEqual((self.login(kind), self.status(kind)), (0, after))

    def test_a_wait_that_runs_out_is_a_failure(self):
        self.say("wait_seconds", "0")
        for kind in VARS:
            with self.subTest(kind=kind):
                self.say("login", "wait")
                self.assertEqual((self.login(kind), self.status(kind)), (1, "signed_out"))
        self.say("status", "hang")
        self.assertEqual([self.status(k) for k in VARS], ["unknown", "unknown"])

    def test_unknown_login_word_is_refused(self):
        self.say("login", "sucess")
        self.assertEqual([self.login(k) for k in VARS], [64, 64])

    def test_workload_identity_owns_codex_sign_in(self):
        self.login("codex")
        wif = {"OPENAI_FEDERATION_RULE_ID": "fixture"}
        self.assertEqual((self.login("codex", **wif), self.status("codex", **wif)), (1, "other_method"))
        self.assertEqual(self.status("codex"), "subscription")

    def test_environment_credentials_hide_the_stored_sign_in(self):
        self.login("claude")
        self.assertEqual(self.status("claude", ANTHROPIC_API_KEY="fixture"), "other_method")
        self.assertEqual(self.status("claude"), "subscription")
        calls = (self.home / "calls").read_text()
        self.assertIn("ANTHROPIC_API_KEY", calls)
        self.assertNotIn("fixture", calls)

    def cancel(self, kind, **env):
        """Start a sign-in, wait until it shows its page, then stop its process group."""
        self.say("login", "wait")
        args = ["auth", "login"] if kind == "claude" else ["login"]
        with subprocess.Popen([self.home / kind, *args], env=self.env(**env), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True, start_new_session=True) as child:
            self.assertIn("https://signin.example.invalid/", child.stdout.readline())
            os.killpg(child.pid, signal.SIGTERM)
            self.assertNotEqual(child.wait(10), 0)
        self.say("login", "success")

    def test_cancel_then_retry(self):
        for kind in VARS:
            with self.subTest(kind=kind):
                self.cancel(kind)
                self.assertEqual(self.status(kind), "signed_out")
                self.assertEqual((self.login(kind), self.status(kind)), (0, "subscription"))

    def test_cancel_with_an_existing_sign_in(self):
        for kind, var in VARS.items():
            with self.subTest(kind=kind):
                self.login(kind)
                # In a profile of its own, a cancelled sign-in can't touch the existing one.
                other = self.home / f".{kind}-two"
                other.mkdir()
                self.cancel(kind, **{var: str(other)})
                self.assertEqual(self.status(kind, **{var: str(other)}), "signed_out")
                self.assertEqual(self.status(kind), "subscription")
                # In the same profile, Codex has already lost it.
                self.cancel(kind)
                self.assertEqual(self.status(kind), "subscription" if kind == "claude" else "signed_out")
                self.assertEqual((self.login(kind), self.status(kind)), (0, "subscription"))


if __name__ == "__main__":
    unittest.main()
