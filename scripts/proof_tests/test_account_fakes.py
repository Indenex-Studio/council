"""The synthetic sign-in CLI and its status cases (docs/account-provider-compatibility.md).

`classify`, `clashes`, `shares_anthropic`, `preflight`, `child_env` and `holds` are the document's rules in code, as a reference for the
app's own.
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


def shares_anthropic(profile, shared):
    """Whether a named Claude profile's own ANTHROPIC_CONFIG_DIR leads into another store. Checked before every use.

    `shared` holds ~/.config/anthropic, an inherited ANTHROPIC_CONFIG_DIR and every other profile's own folder.
    Only names and links are looked at, never contents."""
    own = Path(profile) / "anthropic"
    if not os.path.lexists(own):
        return False
    if own.is_symlink() or not own.is_dir():
        return True
    inside = [own / "active_config", own / "configs", own / "credentials"]
    inside += [f for d in inside[1:] if d.is_dir() and not d.is_symlink() for f in d.iterdir()]
    return any(f.is_symlink() for f in inside) or clashes(own, shared)


def preflight(kind, folder, fresh, code, out, err):
    """What to do before a sign-in: "stop", "ask" for an explicit Replace, or "start".

    `fresh` means that Council has just made the folder for this, under a new name, and found it empty *before* it ran
    status there. It is needed, and so is a clean `signed_out`: a new folder can have a sign-in already (a keyring
    keeps it under the path), and in a used one a policy can hide it."""
    if kind == "claude" and not same_profile(claude_status(out), folder):
        return "stop"  # The sign-in would be stored in that other profile.
    return "start" if fresh and classify(kind, folder, code, out, err) == "signed_out" else "ask"


def child_env(kind, folder, inherited):
    """The environment for sign-in, status and launches alike. `folder` is None for the default account."""
    env = {k: v for k, v in inherited.items()
           if k not in {*CASES["credential_variables"][kind], VARS[kind]} and (kind, k) != ("claude", "ANTHROPIC_CONFIG_DIR")}
    if folder is not None:
        # One spelling everywhere: a keyring entry belongs to the resolved path.
        folder = os.path.realpath(folder)
        env[VARS[kind]] = folder
        if kind == "claude":
            env["ANTHROPIC_CONFIG_DIR"] = os.path.join(folder, "anthropic")
        else:
            env.pop("CODEX_SQLITE_HOME", None)
    return env


def claude_status(out):
    try:
        v = json.loads(out[out.index("{"):])
    except ValueError:
        return {}
    return v if isinstance(v, dict) else {}


def same_profile(v, folder):
    """Whether Claude's status is about the profile that was asked for."""
    said = v.get("configDirectory")
    return isinstance(said, str) and os.path.isabs(said) and same_folder(said, folder)


def classify(kind, folder, code, out, err):
    if kind == "claude":
        v = claude_status(out)
        if not same_profile(v, folder):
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

    def run_cli(self, kind, *args, cwd="/", **env):
        r = subprocess.run([self.home / kind, *args], cwd=cwd, env=self.env(**env), stdin=subprocess.DEVNULL,
                           capture_output=True, text=True, timeout=20)
        return r.returncode, r.stdout, r.stderr

    def snapshot(self, kind, **env):
        code, out, err = self.run_cli(kind, *STATUS[kind], **env)
        result = classify(kind, env.get(VARS[kind], self.home / f".{kind}"), code, out, err)
        email = re.search(r'"email":"([^"]+)"', out)
        return result, email and email[1]

    def preflight(self, kind, fresh, **env):
        return preflight(kind, env.get(VARS[kind], self.home / f".{kind}"), fresh, *self.run_cli(kind, *STATUS[kind], **env))

    def status(self, kind, **env):
        return self.snapshot(kind, **env)[0]

    def last_call(self):
        return json.loads((self.home / "calls").read_text().splitlines()[-1])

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
        self.assertEqual(self.preflight("codex", True, CODEX_HOME=fresh), "start")
        self.assertEqual(self.preflight("codex", False, CODEX_HOME=fresh), "ask")
        self.login("codex", CODEX_HOME=used)
        self.say("policy_hides", "")
        # Status can't see the stored sign-in, so it must not be what decides.
        self.assertEqual(self.status("codex", CODEX_HOME=used), "signed_out")
        self.assertEqual(self.preflight("codex", False, CODEX_HOME=used), "ask")
        # A cancelled sign-in in a fresh profile leaves it alone.
        self.cancel("codex", CODEX_HOME=fresh)
        (self.home / "policy_hides").unlink()
        self.assertEqual(self.status("codex", CODEX_HOME=used), "subscription")
        # In the same profile it is lost, with the policy gone as well.
        self.say("policy_hides", "")
        self.cancel("codex", CODEX_HOME=used)
        (self.home / "policy_hides").unlink()
        self.assertEqual(self.status("codex", CODEX_HOME=used), "signed_out")

    def test_a_new_folder_can_have_a_sign_in_already(self):
        (self.home / "keyring").mkdir()
        for kind, var in VARS.items():
            with self.subTest(kind=kind):
                folder = self.profile(f"{kind}-again")
                self.login(kind, **{var: folder})
                # The folder goes, its keyring entry stays, and the same name is made anew.
                folder.rmdir()
                folder.mkdir()
                self.assertEqual(list(folder.iterdir()), [])
                self.assertEqual(self.status(kind, **{var: folder}), "subscription")
                self.assertEqual(self.preflight(kind, True, **{var: folder}), "ask")
                self.assertEqual(self.preflight(kind, True, **{var: self.profile(f"{kind}-new")}), "start")

    def test_preflight_for_every_status_case(self):
        elsewhere = {"other_folder", "no_folder", "relative_folder", "signed_out_elsewhere"}
        for kind in VARS:
            folder = self.home / f".{kind}"
            for name, case in CASES[kind].items():
                with self.subTest(kind=kind, case=name):
                    self.say("status", name)
                    used, fresh = self.preflight(kind, False), self.preflight(kind, True)
                    _, out, _ = self.run_cli(kind, *STATUS[kind])
                    if kind == "claude" and not same_profile(claude_status(out), folder):
                        self.assertEqual((used, fresh), ("stop", "stop"))
                    else:
                        self.assertNotIn(name, elsewhere)
                        self.assertEqual((used, fresh), ("ask", "start" if case["expect"] == "signed_out" else "ask"))

    def test_a_mismatched_claude_profile_stops_before_sign_in(self):
        mine, victim = self.profile("mine"), self.profile("victim")
        self.login("claude", CLAUDE_CONFIG_DIR=victim)
        self.say("redirect", str(victim))
        for fresh in (True, False):
            self.assertEqual(self.preflight("claude", fresh, CLAUDE_CONFIG_DIR=mine), "stop")
        # Signed out over there is no reason to go on either.
        self.say("redirect", str(self.profile("empty")))
        self.assertEqual(self.preflight("claude", True, CLAUDE_CONFIG_DIR=mine), "stop")
        # Why: the check after a sign-in would notice too late. The other profile's account is replaced by then.
        self.say("redirect", str(victim))
        self.assertEqual(self.login("claude", "second_account", CLAUDE_CONFIG_DIR=mine), 0)
        self.assertEqual(self.status("claude", CLAUDE_CONFIG_DIR=mine), "unknown")
        (self.home / "redirect").unlink()
        self.assertEqual(self.snapshot("claude", CLAUDE_CONFIG_DIR=victim)[1], "second@example.com")
        self.assertEqual(self.status("claude", CLAUDE_CONFIG_DIR=mine), "signed_out")

    def test_a_keyring_entry_follows_the_resolved_path(self):
        (self.home / "keyring").mkdir()
        for kind, var in VARS.items():
            with self.subTest(kind=kind):
                real, moved = self.profile(f"{kind}-real"), self.profile(f"{kind}-moved")
                alias, parent = self.home / f"{kind}-alias", self.home / f"{kind}-parent"
                alias.symlink_to(real)
                parent.symlink_to(self.home)
                spellings = [real, alias, f"{real}/", f"{real}/../{real.name}", parent / real.name]
                self.login(kind, **{var: alias})
                self.assertEqual([self.status(kind, **{var: f}) for f in spellings], ["subscription"] * 5)
                # An alias looks like a new, empty folder. Status and `clashes` both show that it isn't one.
                self.assertEqual(self.preflight(kind, True, **{var: alias}), "ask")
                self.assertTrue(all(clashes(f, [real]) for f in spellings))
                self.assertEqual({child_env(kind, f, {})[var] for f in spellings}, {os.path.realpath(real)})
                # Through any of them the one sign-in is replaced, or for Codex lost.
                self.cancel(kind, **{var: parent / real.name})
                self.assertEqual(self.status(kind, **{var: real}), "subscription" if kind == "claude" else "signed_out")
                self.login(kind, **{var: real})
                # Pointed elsewhere, the alias names another entry, and the first one stays.
                alias.unlink()
                alias.symlink_to(moved)
                self.assertEqual(self.status(kind, **{var: alias}), "signed_out")
                self.assertEqual(self.status(kind, **{var: real}), "subscription")

    # ---- what a new Codex profile still inherits

    def test_a_new_codex_profile_does_not_copy_the_users_store(self):
        default, named = self.profile(".codex"), self.profile("named")
        (default / "fake-store").write_text("keyring")
        self.login("codex", CODEX_HOME=named)
        self.assertTrue((named / "fake-account-state").exists())
        self.login("codex")
        self.assertFalse((default / "fake-account-state").exists())
        self.assertEqual([self.status("codex"), self.status("codex", CODEX_HOME=named)], ["subscription"] * 2)

    def test_the_folder_codex_starts_in_can_move_the_sign_in(self):
        default, named = self.profile(".codex"), self.profile("named")
        (default / "fake-store").write_text("keyring")
        env = {"CODEX_HOME": named}
        # In a trusted home folder the default profile's config is a project config for every other profile.
        (named / "fake-trusted").write_text(f"{self.home}\n")
        self.assertEqual(self.run_cli("codex", "login", cwd=self.home, **env)[0], 0)
        self.assertEqual(self.status("codex", **env), "signed_out")
        self.assertEqual(self.status("codex", cwd=self.home, **env), "subscription")
        # Started from one neutral folder, sign-in and status agree.
        self.login("codex", **env)
        self.assertEqual(self.status("codex", **env), "subscription")
        # Untrusted, as in any new profile, it isn't read at all.
        (named / "fake-trusted").unlink()
        self.assertEqual(self.status("codex", cwd=self.home, **env), "subscription")

    def test_named_codex_profiles_do_not_share_inherited_state(self):
        one, two, shared = (self.profile(n) for n in ("one", "two", "shared"))
        dirty = {"CODEX_SQLITE_HOME": str(shared), "CODEX_REFRESH_TOKEN_URL_OVERRIDE": "https://example.invalid"}
        for folder in (one, two):
            self.run_cli("codex", *STATUS["codex"], **{**dirty, "CODEX_HOME": folder})
            self.assertEqual(self.last_call()["sqlite_folder"], str(shared))
            self.run_cli("codex", *STATUS["codex"], **child_env("codex", folder, dirty))
            self.assertEqual((self.last_call()["sqlite_folder"], self.last_call()["credential_vars"]), (os.path.realpath(folder), []))
        # The default account keeps it: its chats are there.
        self.assertEqual(child_env("codex", None, dirty), {"CODEX_SQLITE_HOME": str(shared)})

    # ---- Claude's second place for sign-ins

    def test_a_profiles_own_anthropic_folder_must_not_lead_elsewhere(self):
        default, one, two = self.home / ".config/anthropic", self.profile("one"), self.profile("two")
        default.mkdir(parents=True)
        (default / "fake-active-profile").write_text("oidc_federation")
        own, shared = one / "anthropic", [default, two / "anthropic"]
        self.assertFalse(shares_anthropic(one, shared))
        own.mkdir()
        self.assertFalse(shares_anthropic(one, shared))
        (two / "anthropic").mkdir()
        for target in (default, two / "anthropic", self.home / "gone"):
            with self.subTest(target=target.name):
                own.rmdir() if not own.is_symlink() else own.unlink()
                own.symlink_to(target)
                self.assertTrue(shares_anthropic(one, shared))
                # The two profile folders themselves don't clash, so that check alone misses it.
                self.assertFalse(clashes(one, [two, self.home / ".claude"]))
        # Why it matters: the variable is set, and the shared profile still wins over the sign-in.
        own.unlink()
        own.symlink_to(default)
        env = child_env("claude", one, {})
        self.login("claude", **env)
        self.assertEqual(self.status("claude", **env), "unknown")
        own.unlink()
        own.mkdir()
        self.assertEqual(self.status("claude", **env), "subscription")
        # A link further in is enough, and so is a mount.
        for name in ("active_config", "configs", "credentials", "credentials/default.json"):
            with self.subTest(name=name):
                (own / name).parent.mkdir(exist_ok=True)
                (own / name).symlink_to(default / name)
                self.assertTrue(shares_anthropic(one, shared))
                (own / name).unlink()
        samefile = os.path.samefile
        with mock.patch("os.path.samefile", lambda a, b: samefile(*(default if Path(p) == own else p for p in (a, b)))):
            self.assertTrue(shares_anthropic(one, shared))
        self.assertFalse(shares_anthropic(one, shared))

    def test_inherited_secure_storage_joins_profiles(self):
        one, two, store = (self.profile(n) for n in ("one", "two", "store"))
        dirty = {"CLAUDE_SECURESTORAGE_CONFIG_DIR": str(store)}
        self.login("claude", **{**dirty, "CLAUDE_CONFIG_DIR": one})
        # The other profile reads as signed in, and `configDirectory` matches: only the environment shows it.
        self.assertEqual(self.status("claude", **{**dirty, "CLAUDE_CONFIG_DIR": two}), "subscription")
        self.assertEqual(self.status("claude", **child_env("claude", two, dirty)), "signed_out")

    # ---- CLAUDE_CODE_SIMPLE

    def test_simple_mode_hides_and_then_removes_the_subscription(self):
        named = self.profile("named")
        clean = child_env("claude", named, {"CLAUDE_CODE_SIMPLE": "1"})
        self.assertNotIn("CLAUDE_CODE_SIMPLE", clean)
        simple = {**clean, "CLAUDE_CODE_SIMPLE": "1"}
        self.login("claude", **clean)
        before = self.snapshot("claude", **clean)
        # "Signed out" here doesn't mean that nothing is stored.
        self.assertEqual((self.status("claude", **simple), self.status("claude", **clean)), ("signed_out", "subscription"))
        # Cancelled before anything was stored, the fake keeps it. That is no promise about the real CLI.
        self.cancel("claude", **simple)
        self.assertEqual(self.snapshot("claude", **clean), before)
        # Finished, it exits 0 with a Console account, and the subscription is gone.
        self.assertEqual(self.login("claude", **simple), 0)
        self.assertEqual(holds(before, self.snapshot("claude", **clean)), "unknown")
        # Removing the variable afterwards doesn't bring it back.
        self.assertFalse((named / "fake-account-state").exists())
        # Without an own Anthropic folder, that one sign-in would reach every other profile too.
        (named / "anthropic/fake-active-profile").unlink()
        self.login("claude", CLAUDE_CONFIG_DIR=named, CLAUDE_CODE_SIMPLE="1")
        self.assertEqual(self.status("claude"), "unknown")

    def test_simple_mode_cancelled_too_late(self):
        self.login("claude")
        before = self.snapshot("claude")
        self.cancel("claude", "stored_then_wait", CLAUDE_CODE_SIMPLE="1")
        self.assertEqual(holds(before, self.snapshot("claude")), "unknown")

    # ---- Claude's shared Anthropic profiles

    def test_a_shared_anthropic_profile_reaches_every_claude_profile(self):
        named, inherited = self.profile("named"), self.profile("inherited")
        default = self.home / ".config/anthropic"
        default.mkdir(parents=True)
        for store, extra in ((default, {}), (inherited, {"ANTHROPIC_CONFIG_DIR": inherited})):
            for mode, before, after in (("oidc_federation", "unknown", "unknown"), ("user_oauth", "unknown", "subscription")):
                with self.subTest(store=store.name, mode=mode):
                    (store / "fake-active-profile").write_text(mode)
                    env = {"CLAUDE_CONFIG_DIR": named, **extra}
                    # Seen even by a profile that has never been signed in, and federation outranks the sign-in.
                    self.assertEqual((self.status("claude", **env), self.preflight("claude", True, **env)), (before, "ask"))
                    self.login("claude", **env)
                    self.assertEqual(self.status("claude", **env), after)
                    # A folder of its own shuts the shared store out, inherited or not.
                    own = child_env("claude", named, env)
                    self.assertEqual(self.status("claude", **own), "subscription")
                    (named / "fake-account-state").unlink()
                    self.assertEqual((self.status("claude", **own), self.preflight("claude", True, **own)), ("signed_out", "start"))
                    (store / "fake-active-profile").unlink()

    def test_a_saved_api_key_outranks_a_shared_active_profile(self):
        store = self.profile("store")
        (store / "fake-active-profile").write_text("oidc_federation")
        self.login("claude", "api_key")
        self.assertEqual(self.status("claude", ANTHROPIC_CONFIG_DIR=store), "other_method")

    def test_the_child_environment(self):
        for kind, names in CASES["credential_variables"].items():
            dirty = {**dict.fromkeys(names, "fixture"), VARS[kind]: "/example/inherited", "DISPLAY": ":0"}
            if kind == "claude":
                dirty["ANTHROPIC_CONFIG_DIR"] = "/example/shared"
            with self.subTest(kind=kind):
                self.assertEqual(child_env(kind, None, dirty), {"DISPLAY": ":0"})
                named, home = child_env(kind, self.home / "named", dirty), Path(os.path.realpath(self.home))
                self.assertEqual(named.pop(VARS[kind]), str(home / "named"))
                if kind == "claude":
                    self.run_cli("claude", *STATUS["claude"], **child_env(kind, self.home / "named", dirty))
                    last = self.last_call()
                    self.assertEqual((last["anthropic_folder"], last["credential_vars"]), (str(home / "named/anthropic"), []))
                    self.assertEqual(named.pop("ANTHROPIC_CONFIG_DIR"), str(home / "named/anthropic"))
                self.assertEqual(named, {"DISPLAY": ":0"})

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

    def test_the_second_port_ends_nobody(self):
        one, two = ({"CODEX_HOME": self.profile(n)} for n in ("one", "two"))
        self.login("codex", **two)
        self.say("callback_busy", "1455")
        with self.waiting("codex", **one) as first:
            self.assertIn("http://localhost:1457", first.shown)
            code, _, err = self.run_cli("codex", *LOGIN["codex"], **two)
            self.assertEqual((code, err.strip()), (1, "Port 127.0.0.1:1457 is already in use"))
            self.assertIsNone(first.poll())
        # The one that failed has still lost its earlier sign-in.
        self.assertEqual(self.status("codex", **two), "signed_out")
        # The port is free again once the first has gone.
        self.assertEqual(self.login("codex", **two), 0)

    def test_both_callback_ports_busy_costs_the_sign_in(self):
        self.login("codex")
        self.say("callback_busy", "1455 1457")
        self.assertEqual((self.login("codex"), self.status("codex")), (1, "signed_out"))
        # A device code needs no port, and Claude doesn't use these.
        self.assertEqual((self.login("codex", None, "--device-auth"), self.status("codex")), (0, "subscription"))
        self.assertEqual(self.login("claude"), 0)

    def test_the_output_cannot_tell_why_the_browser_step_fails(self):
        self.say("wait_seconds", "0")
        seen = set()
        for does in ("wait", "browser_failed", "unreachable"):
            self.say("login", does)
            seen.add(self.run_cli("codex", *LOGIN["codex"]))
        self.assertEqual(len(seen), 1)
        self.assertNotIn("launch failed", str(seen).lower())
        # A sign-in that works says the same line about the browser.
        self.say("login", "success")
        self.assertIn("If your browser did not open", self.run_cli("codex", *LOGIN["codex"])[1])

    def test_no_browser_is_not_an_unreachable_callback(self):
        # Without a browser the page can be opened by hand, and the callback still works.
        with self.waiting("codex", "browser_failed") as child:
            self.say("login", "browser_failed")
            self.assertIsNone(child.poll())
            self.say("opened_by_hand", "")
            self.assertEqual(child.wait(10), 0)
        self.assertEqual(self.status("codex"), "subscription")
        # With an unreachable callback opening it again doesn't help. Only a device code does.
        self.say("wait_seconds", "0.2")
        self.assertEqual((self.login("codex", "unreachable"), self.status("codex")), (1, "signed_out"))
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
                    # These two hide it by looking elsewhere, or not at all.
                    elsewhere = name in ("CLAUDE_CODE_SIMPLE", "CLAUDE_SECURESTORAGE_CONFIG_DIR")
                    self.assertIn(self.status(kind, **{name: "/example/fixture"}),
                                  ("signed_out",) if elsewhere else ("other_method", "unknown"))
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
