"""The synthetic sign-in CLI and its status cases (docs/account-provider-compatibility.md).

`classify`, `clashes`, `needs_consent` and `holds` are the document's rules in code, as a reference for the app's own.
"""
import json
import os
import re
import signal
import subprocess
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
FAKES = ROOT / "src-tauri/tests/fakes"
CASES = json.loads((FAKES / "account_status_cases.json").read_text())
VARS = {"claude": "CLAUDE_CONFIG_DIR", "codex": "CODEX_HOME"}
LOGIN = {"claude": ["auth", "login"], "codex": ["login"]}
STATUS = {"claude": ["auth", "status", "--json"], "codex": ["login", "status"]}
CODEX_OTHER = {"logged in using access token", "logged in using personal access token",
               "logged in using workload identity", "logged in using amazon bedrock api key",
               "logged in using amazon bedrock aws access keys"}


def same_folder(a, b):
    """The same folder on disk, through symlinks and mounts. One that doesn't exist yet is compared by path."""
    try:
        return os.path.samefile(a, b)
    except OSError:
        return os.path.realpath(a) == os.path.realpath(b)


def clashes(folder, taken):
    """Whether a profile folder is, contains or lies in one that is taken. `taken` includes the default folder.

    Every folder on the way up is compared by identity, in both directions, so a mount can't hide one."""
    def within(inner, outer):
        inner = Path(os.path.realpath(inner))
        return any(same_folder(p, outer) for p in (inner, *inner.parents))
    return any(within(folder, t) or within(t, folder) for t in taken)


def needs_consent(folder, just_made):
    """Whether signing in there may replace something. Decide before running the CLI there.

    Only a folder Council has just made for this, under a new name, can't hold a sign-in. A status, `signed_out`
    included, is no evidence, because a policy can hide what is stored. Neither is an empty or missing folder:
    a keyring keeps its entry under the folder's path."""
    return not just_made or any(Path(folder).iterdir())


def classify(kind, folder, code, out, err):
    if kind == "claude":
        try:
            v = json.loads(out[out.index("{"):])
        except ValueError:
            return "unknown"
        # It must be about the profile that was asked for.
        said = v.get("configDirectory")
        if not isinstance(said, str) or not os.path.isabs(said) or not same_folder(said, folder):
            return "unknown"
        method = v.get("authMethod")
        if v.get("loggedIn") is False and method == "none" and code in (0, 1):
            return "signed_out"
        if v.get("loggedIn") is not True or code != 0:
            return "unknown"
        if method == "claude.ai":
            return "subscription"
        return "other_method" if method in ("api_key", "api_key_helper", "oauth_token", "third_party") else "unknown"
    # Exactly one line may speak about the sign-in.
    lines = [l.strip().lower() for l in (out + "\n" + err).splitlines()]
    says = [l for l in lines if l.startswith(("logged in", "not logged in", "api key configured"))]
    if len(says) != 1:
        return "unknown"
    if says == ["not logged in"]:
        return "signed_out" if code == 1 else "unknown"
    if code != 0:
        return "unknown"
    if says == ["logged in using chatgpt"]:
        return "subscription"
    return "other_method" if says[0] in CODEX_OTHER or says[0].startswith("api key configured") else "unknown"


def holds(before, after):
    """What a profile holds after a sign-in ended in any way. Each is (result, email or None)."""
    if after[0] != "subscription":
        return after[0]
    if not after[1]:
        return "account_not_known"
    if before[0] in ("signed_out", "other_method"):
        return "new_sign_in"
    if before[0] == "subscription" and before[1]:
        return "same_email" if before[1].lower() == after[1].lower() else "account_changed"
    return "account_not_known"


class AccountFakes(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.home = Path(t.name)
        for kind in VARS:
            (self.home / kind).symlink_to(FAKES / "fake_account_cli.py")

    def env(self, **more):
        return {"PATH": os.environ["PATH"], "HOME": str(self.home), **{k: str(v) for k, v in more.items()}}

    def say(self, name, value):
        (self.home / name).write_text(value)

    def profile(self, name):
        (self.home / name).mkdir()
        return self.home / name

    def run_cli(self, kind, *args, **env):
        r = subprocess.run([self.home / kind, *args], env=self.env(**env), stdin=subprocess.DEVNULL,
                           capture_output=True, text=True, timeout=20)
        return r.returncode, r.stdout, r.stderr

    def snapshot(self, kind, **env):
        code, out, err = self.run_cli(kind, *STATUS[kind], **env)
        result = classify(kind, env.get(VARS[kind], self.home / f".{kind}"), code, out, err)
        email = re.search(r'"email":"([^"]+)"', out)
        return result, email and email[1]

    def status(self, kind, **env):
        return self.snapshot(kind, **env)[0]

    def login(self, kind, word=None, *more, **env):
        if word:
            self.say("login", word)
        return self.run_cli(kind, *LOGIN[kind], *more, **env)[0]

    @contextmanager
    def waiting(self, kind, word="wait", **env):
        """A sign-in that has shown its page and waits for the browser."""
        self.say("login", word)
        with subprocess.Popen([self.home / kind, *LOGIN[kind]], env=self.env(**env), stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True) as child:
            try:
                child.shown = ""
                while "https://signin.example.invalid/" not in child.shown:
                    line = child.stdout.readline()
                    self.assertTrue(line, "it ended without showing its page")
                    child.shown += line
                self.say("login", "success")
                yield child
            finally:
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGKILL)

    def cancel(self, kind, word="wait", **env):
        with self.waiting(kind, word, **env) as child:
            os.killpg(child.pid, signal.SIGTERM)
            self.assertNotEqual(child.wait(10), 0)

    # ---- status

    def test_every_status_case_is_classified(self):
        for kind in VARS:
            for name, case in CASES[kind].items():
                with self.subTest(kind=kind, case=name):
                    self.say("status", name)
                    self.assertEqual(self.status(kind), case["expect"])

    def test_first_use_of_the_default_profile(self):
        for kind in VARS:
            with self.subTest(kind=kind):
                default = self.home / f".{kind}"
                self.assertEqual(self.status(kind), "signed_out")
                self.assertFalse(default.exists())
                self.assertEqual((self.login(kind), self.status(kind)), (0, "subscription"))
                self.assertTrue(default.is_dir())

    def test_a_named_codex_folder_must_exist(self):
        missing = self.home / "missing"
        self.assertEqual((self.login("codex", CODEX_HOME=missing), self.status("codex", CODEX_HOME=missing)), (1, "unknown"))
        self.assertFalse(missing.exists())

    def test_unsupported_arguments_change_nothing(self):
        wrong = {"claude": (["login"], ["auth"], ["auth", "login", "--console"], ["auth", "status", "--text"], ["setup-token"], []),
                 "codex": (["login", "status", "--json"], ["login", "--with-api-key"], ["auth", "login"], ["logout"], [])}
        for kind, all_args in wrong.items():
            for args in all_args:
                with self.subTest(kind=kind, args=args):
                    # Refused as such even where the folder would be a problem of its own.
                    for env in ({}, {VARS[kind]: self.home / "missing"}):
                        self.assertEqual(self.run_cli(kind, *args, **env)[0], 64)
            self.assertFalse((self.home / f".{kind}").exists())
        self.login("codex")
        self.run_cli("codex", "login", "--with-api-key")
        self.assertEqual(self.status("codex"), "subscription")

    # ---- profiles

    def test_success_and_isolated_profiles(self):
        for kind, var in VARS.items():
            with self.subTest(kind=kind):
                other = {var: self.profile(f".{kind}-two")}
                self.assertEqual(self.login(kind, **other), 0)
                self.assertEqual(self.status(kind, **other), "subscription")
                self.assertEqual(self.status(kind), "signed_out")

    def test_status_through_an_alias_is_the_same_profile(self):
        real = self.profile("real")
        alias = self.home / "alias"
        alias.symlink_to(real)
        self.login("claude", CLAUDE_CONFIG_DIR=alias)
        code, out, err = self.run_cli("claude", *STATUS["claude"], CLAUDE_CONFIG_DIR=alias)
        self.assertEqual(classify("claude", real, code, out, err), "subscription")
        # The link now leads somewhere else, so the same answer is about another profile.
        alias.unlink()
        alias.symlink_to(self.profile("moved"))
        self.assertEqual(classify("claude", real, code, out, err), "unknown")

    def test_aliased_and_nested_folders_clash(self):
        default, work = self.profile(".codex"), self.profile("work")
        (self.home / "to-default").symlink_to(default)
        (self.home / "home-again").symlink_to(self.home)
        taken = [default, work]
        for folder in (work, f"{work}/", self.home / "to-default", self.home / "home-again/work", work / "inner", self.home):
            with self.subTest(folder=str(folder)):
                self.assertTrue(clashes(folder, taken))
        self.assertFalse(clashes(self.profile("work-two"), taken))
        # A folder that doesn't exist yet can clash too.
        self.assertTrue(clashes(self.home / "home-again/work/new", taken))
        # Why it matters: signing in through the alias takes away the default profile's sign-in.
        self.login("codex")
        self.cancel("codex", CODEX_HOME=self.home / "to-default")
        self.assertEqual(self.status("codex"), "signed_out")

    def test_nested_folders_clash_across_a_bind_mount(self):
        # `mounted` stands for a bind mount of `work`: another path, no link, the same folder on disk.
        work, mounted, other = self.profile("work"), self.profile("mounted"), self.profile("other")
        for parent in (work, mounted):
            (parent / "inner").mkdir()
        samefile = os.path.samefile

        def through_mount(a, b):
            a, b = (work / Path(p).relative_to(mounted) if Path(p).is_relative_to(mounted) else p for p in (a, b))
            return samefile(a, b)

        with mock.patch("os.path.samefile", through_mount):
            for folder, taken in ((mounted, work), (mounted / "inner", work), (work, mounted / "inner"),
                                  (work / "inner", mounted), (mounted, work / "inner")):
                with self.subTest(folder=folder.name, taken=taken.name):
                    self.assertTrue(clashes(folder, [other, taken]))
            self.assertFalse(clashes(mounted, [other]))

    def test_signed_out_does_not_mean_empty(self):
        used, fresh = self.profile("used"), self.profile("fresh")
        self.assertFalse(needs_consent(fresh, just_made=True))
        self.assertTrue(needs_consent(fresh, just_made=False))
        self.login("codex", CODEX_HOME=used)
        self.say("policy_hides", "")
        # Status can't see the stored sign-in, so it must not be what decides.
        self.assertEqual(self.status("codex", CODEX_HOME=used), "signed_out")
        self.assertTrue(needs_consent(used, just_made=False))
        self.assertTrue(needs_consent(used, just_made=True))
        # A cancelled sign-in in a fresh profile leaves it alone.
        self.cancel("codex", CODEX_HOME=fresh)
        (self.home / "policy_hides").unlink()
        self.assertEqual(self.status("codex", CODEX_HOME=used), "subscription")
        # In the same profile it is lost, with the policy gone as well.
        self.say("policy_hides", "")
        self.cancel("codex", CODEX_HOME=used)
        (self.home / "policy_hides").unlink()
        self.assertEqual(self.status("codex", CODEX_HOME=used), "signed_out")

    # ---- how a sign-in ends

    def test_exit_code_and_status_are_both_needed(self):
        # Claude's earlier sign-in still reads as signed in after a failed one. Codex has cleared its own.
        for kind, after in (("claude", "subscription"), ("codex", "signed_out")):
            for failure in ("denied", "not_saved"):
                with self.subTest(kind=kind, failure=failure):
                    self.login(kind, "success")
                    self.assertEqual((self.login(kind, failure), self.status(kind)), (1, after))
        # And exit 0 alone proves nothing.
        self.assertEqual((self.login("codex", "claims_success"), self.status("codex")), (0, "signed_out"))

    def test_every_sign_in_that_stores_something(self):
        for kind in VARS:
            for word, after in (("success", "subscription"), ("second_account", "subscription"), ("api_key", "other_method")):
                with self.subTest(kind=kind, word=word):
                    self.assertEqual((self.login(kind, word), self.status(kind)), (0, after))

    def test_a_wait_that_runs_out_is_a_failure(self):
        self.say("wait_seconds", "0")
        for kind in VARS:
            with self.subTest(kind=kind):
                self.assertEqual((self.login(kind, "wait"), self.status(kind)), (1, "signed_out"))
        self.say("status", "hang")
        self.assertEqual([self.status(k) for k in VARS], ["unknown", "unknown"])

    def test_unknown_login_word_is_refused(self):
        self.assertEqual([self.login(k, "sucess") for k in VARS], [64, 64])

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
                other = {var: self.profile(f".{kind}-two")}
                self.cancel(kind, **other)
                self.assertEqual(self.status(kind, **other), "signed_out")
                self.assertEqual(self.status(kind), "subscription")
                # In the same profile, Codex has already lost it.
                before = self.snapshot(kind)
                self.cancel(kind)
                self.assertEqual(holds(before, self.snapshot(kind)), "same_email" if kind == "claude" else "signed_out")
                self.assertEqual((self.login(kind), self.status(kind)), (0, "subscription"))

    def test_cancel_after_the_account_changed(self):
        # The browser finished first: the profile is signed in, but not as the account it had.
        for kind, expect in (("claude", "account_changed"), ("codex", "account_not_known")):
            with self.subTest(kind=kind):
                before = self.snapshot(kind)
                self.login(kind)
                # Codex's text never says who signed in, so the first sign-in needs confirming as well.
                self.assertEqual(holds(before, self.snapshot(kind)), "new_sign_in" if kind == "claude" else expect)
                before = self.snapshot(kind)
                self.cancel(kind, "stored_then_wait")
                self.assertEqual(holds(before, self.snapshot(kind)), expect)

    def test_what_a_profile_holds(self):
        first, second = ("subscription", "first@example.com"), ("subscription", "second@example.com")
        for before, after, expect in (
                (first, first, "same_email"), (first, ("subscription", "First@Example.com"), "same_email"),
                (first, second, "account_changed"), (first, ("subscription", None), "account_not_known"),
                (("signed_out", None), ("subscription", None), "account_not_known"),
                (("other_method", None), ("subscription", None), "account_not_known"),
                (("unknown", None), first, "account_not_known"), (("signed_out", None), first, "new_sign_in"),
                (("other_method", None), first, "new_sign_in"), (first, ("signed_out", None), "signed_out"),
                (first, ("other_method", None), "other_method"), (first, ("unknown", None), "unknown")):
            with self.subTest(before=before, after=after):
                self.assertEqual(holds(before, after), expect)

    # ---- Codex callback ports, shared by the whole computer

    def test_a_second_codex_sign_in_ends_the_first(self):
        one, two = ({"CODEX_HOME": self.profile(n)} for n in ("one", "two"))
        self.login("codex", **one)
        with self.waiting("codex", **one) as first:
            self.assertEqual(self.login("codex", **two), 0)
            self.assertEqual(first.wait(10), 1)
        # Nobody pressed Cancel, and the first profile has lost its earlier sign-in too.
        self.assertEqual((self.status("codex", **one), self.status("codex", **two)), ("signed_out", "subscription"))
        self.assertEqual((self.login("codex", **one), self.status("codex", **one)), (0, "subscription"))

    def test_claude_and_codex_sign_ins_do_not_compete(self):
        with self.waiting("claude") as claude:
            self.assertEqual(self.login("codex"), 0)
            self.assertIsNone(claude.poll())

    def test_codex_falls_back_to_its_second_port(self):
        self.say("callback_busy", "1455")
        with self.waiting("codex") as child:
            self.assertIn("http://localhost:1457", child.shown)
        self.assertEqual((self.login("codex"), self.status("codex")), (0, "subscription"))
        (self.home / "callback_busy").unlink()
        with self.waiting("codex") as child:
            self.assertIn("http://localhost:1455", child.shown)

    def test_both_callback_ports_busy_costs_the_sign_in(self):
        self.login("codex")
        self.say("callback_busy", "1455 1457")
        self.assertEqual((self.login("codex"), self.status("codex")), (1, "signed_out"))
        # A device code needs no port, and Claude doesn't use these.
        self.assertEqual((self.login("codex", None, "--device-auth"), self.status("codex")), (0, "subscription"))
        self.assertEqual(self.login("claude"), 0)

    def test_no_browser_is_not_an_unreachable_callback(self):
        # Without a browser the page can be opened by hand, and the callback still works.
        self.say("login", "browser_failed")
        code, _, err = self.run_cli("codex", *LOGIN["codex"])
        self.assertIn("Browser launch failed", err)
        self.assertEqual((code, self.status("codex")), (0, "subscription"))
        # With an unreachable callback nothing is said, waiting doesn't help, and only a device code does.
        self.say("wait_seconds", "0")
        self.say("login", "unreachable")
        code, _, err = self.run_cli("codex", *LOGIN["codex"])
        self.assertNotIn("Browser launch failed", err)
        self.assertEqual((code, self.status("codex")), (1, "signed_out"))
        self.assertEqual((self.login("codex", "unreachable", "--device-auth"), self.status("codex")), (0, "subscription"))

    def test_a_device_code_gives_up_the_old_sign_in_too(self):
        self.login("codex")
        self.assertEqual((self.login("codex", "denied", "--device-auth"), self.status("codex")), (1, "signed_out"))

    # ---- credentials in the environment

    def test_every_credential_variable_is_recorded_by_name(self):
        for kind, names in CASES["credential_variables"].items():
            for args in (STATUS[kind], LOGIN[kind], ["unsupported"]):
                with self.subTest(kind=kind, args=args):
                    self.run_cli(kind, *args, **dict.fromkeys(names, "fixture-value"), UNRELATED="x")
                    last = (self.home / "calls").read_text().splitlines()[-1]
                    self.assertEqual(json.loads(last)["credential_vars"], names)
                    self.assertNotIn("fixture-value", last)
            self.run_cli(kind, *STATUS[kind])
            self.assertEqual(json.loads((self.home / "calls").read_text().splitlines()[-1])["credential_vars"], [])

    def test_the_document_lists_the_same_variables(self):
        text = (ROOT / "docs/account-provider-compatibility.md").read_text()
        block = re.search(r"```text\nClaude: (.*?)\nCodex:  (.*?)```", text, re.S)
        self.assertEqual({"claude": block[1].split(), "codex": block[2].split()}, CASES["credential_variables"])

    def test_environment_credentials_hide_the_stored_sign_in(self):
        for kind in VARS:
            self.login(kind)
        for kind, names in CASES["credential_variables"].items():
            for name in names:
                with self.subTest(name=name):
                    self.assertIn(self.status(kind, **{name: "fixture"}), ("other_method", "unknown"))
        for name in ("MANTLE", "ANTHROPIC_AWS", "ANTHROPIC_GOOGLE_CLOUD"):
            self.assertEqual(self.status("claude", **{f"CLAUDE_CODE_USE_{name}": "1"}), "other_method")
        self.assertEqual([self.status(k) for k in VARS], ["subscription", "subscription"])

    def test_workload_identity_owns_codex_sign_in(self):
        self.login("codex")
        wif = {"OPENAI_FEDERATION_RULE_ID": "fixture"}
        self.assertEqual((self.login("codex", **wif), self.status("codex", **wif)), (1, "other_method"))
        self.assertEqual(self.status("codex"), "subscription")


if __name__ == "__main__":
    unittest.main()
