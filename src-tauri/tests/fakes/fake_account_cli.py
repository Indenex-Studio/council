#!/usr/bin/env python3
"""A stand-in for `claude` and `codex` sign-in and status. It has no network, browser or credentials.

Symlink it as `claude` or `codex` in a test's own folder (don't copy it: it reads
account_status_cases.json next to the real file). See docs/account-provider-compatibility.md.

Beside the symlink a test may write:
  login   what the next sign-ins do, one word (default success):
            success         profile becomes `subscription`, exit 0
            second_account  profile becomes `second_account`, exit 0
            api_key         the user picked API billing: profile becomes `api_key`, exit 0
            denied          exit 1, nothing stored
            not_saved       exit 1, nothing stored (the browser step worked, storing didn't)
            claims_success  exit 0, nothing stored
            wait            waits to be stopped; after `wait_seconds` (default 600) exit 1, nothing stored
            stored_then_wait
                            profile becomes `second_account`, then it waits like `wait`: the browser
                            finished just before the user cancelled
            browser_failed  no browser opens, and the CLI doesn't say so. It waits until a test writes
                            `opened_by_hand`; then the callback works and the profile becomes `subscription`
            needs_code      the browser shows a code. It waits until a test writes `code_entered` (its content
                            is never read), then the profile becomes `subscription`
            unreachable     the page opens but can't reach the callback: waits like `wait`, whatever is opened
          Any other word exits 64. When nothing is stored, `claude` keeps the earlier sign-in. `codex`
          has already cleared it, as 0.180.0 does before the browser opens.
          `codex login --device-auth` clears it too, but needs no callback port, so `browser_failed`
          and `unreachable` succeed there.
  version what `--version` prints (default 0.0.0-fake)
  status  a case name from account_status_cases.json, overriding what the profile holds,
          or `hang` (exit 1 without output after `wait_seconds`)
  policy_hides
          its presence means a policy excludes the stored `codex` sign-in: status says `Not logged in`,
          and a sign-in still clears what is stored
  callback_busy
          the callback ports, 1455 and 1457, that a program other than Codex holds, separated by spaces
  redirect
          a folder that `claude` uses instead of the one it was given, as when its settings set
          CLAUDE_CONFIG_DIR. Status names it in `configDirectory`, and a sign-in is stored there
  keyring/
          if this folder exists, this computer's default is to store sign-ins in a keyring (the folder
          `keyring-entries`), one per profile path, instead of in the profile. They outlive the profile folder, as in a system keyring. As in 0.180.0,
          an entry belongs to the path with its links resolved, so an alias shares it (assumed for `claude`)

`codex` also reads `fake-store`, the word `file` or `keyring`, for where it stores sign-ins: from .codex/ in
the folder it is started in, if a line of `fake-trusted` in the profile names that folder, else from the
profile, else the computer's default. A profile never reads another profile's.

The folder that holds the symlink stands for one computer. As in 0.180.0, `codex` takes port 1455 and ends
another `codex` sign-in that waits there. If another program holds it, `codex` takes 1457, but only if that
is free: it ends nobody there and exits 1. (The real one tries each port for about two seconds.)

`claude` also reads a store that all its profiles share: `fake-active-profile` in ANTHROPIC_CONFIG_DIR, else
in .config/anthropic under HOME. `oidc_federation` in it ranks above a stored subscription and `user_oauth`
below. How the real status shows either isn't known; here it is an unknown method.

A profile's own files can set variables too, over the ones it was given: `env` in settings.json (`claude`)
and .env (`codex`). `apiKeyHelper` in settings.json decides the status. Each stored `claude` sign-in has a
later `loginExpiresAt` than the one before (its format is assumed). A sign-in file is written in place, so
one that two profiles share changes for both.

With CLAUDE_CODE_SIMPLE `claude` can't see a stored subscription, and a sign-in gives a Console account: it goes
to the shared store as `user_oauth`, and the profile's subscription is removed. With CLAUDE_SECURESTORAGE_CONFIG_DIR
sign-ins are stored in that folder instead of the profile's. (That variable isn't documented: this is an assumption.)

It appends each call to `calls` as JSON: arguments, profile folder, whether the folder variable was
set, the shared Anthropic folder (`claude`) or SQLite folder (`codex`), and names (never values) of the credential variables.

The profile's state is one word in `fake-account-state` in its folder: CLAUDE_CONFIG_DIR or
CODEX_HOME, else the default folder under HOME, which the first sign-in creates. Tests must set
HOME to a temporary folder. Any listed credential variable that is set hides a stored subscription,
so a forgotten one shows. Arguments the real sign-in and status don't need exit 64 and change nothing.
"""
import hashlib
import json
import os
import sys
import time
from pathlib import Path

DATA = json.loads((Path(__file__).resolve().parent / "account_status_cases.json").read_text())
HERE = Path(sys.argv[0]).absolute().parent
KIND = Path(sys.argv[0]).name
STATE = "fake-account-state"
KINDS = {
    "claude": ("CLAUDE_CONFIG_DIR", ".claude", (["auth", "login"],),
               (["auth", "status"], ["auth", "status", "--json"])),
    "codex": ("CODEX_HOME", ".codex", (["login"], ["login", "--device-auth"]), (["login", "status"],)),
}
# The first of these that is set decides the status, ahead of a stored sign-in. For any other listed
# credential variable the real answer isn't known: it shows as FORGOTTEN, never as a subscription.
OVERRIDES = {
    "claude": {**dict.fromkeys(("CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY",
                                "CLAUDE_CODE_USE_MANTLE", "CLAUDE_CODE_USE_ANTHROPIC_AWS",
                                "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD"), "third_party"),
               "ANTHROPIC_API_KEY": "api_key", "CLAUDE_CODE_OAUTH_TOKEN": "oauth_token"},
    "codex": {"OPENAI_FEDERATION_RULE_ID": "workload_identity", "CODEX_ACCESS_TOKEN": "access_token"},
}
FORGOTTEN = {"claude": "unknown_method", "codex": "new_wording"}


def word(name, default=""):
    f = HERE / name
    return f.read_text().strip() if f.exists() else default


def fail(text, code=1):
    print(text, file=sys.stderr)
    return code


def codex_store(folder, default):
    here, trusted = Path.cwd(), folder / "fake-trusted"
    layers = [folder / "fake-store"]
    if trusted.exists() and str(here) in trusted.read_text().splitlines():
        layers.insert(0, here / ".codex/fake-store")
    return next((f.read_text().strip() for f in layers if f.exists()), default)


def state_file(folder):
    if KIND == "claude" and os.environ.get("CLAUDE_SECURESTORAGE_CONFIG_DIR"):
        folder = Path(os.environ["CLAUDE_SECURESTORAGE_CONFIG_DIR"])
    default = "keyring" if (HERE / "keyring").is_dir() else "file"
    if (codex_store(folder, default) if KIND == "codex" else default) == "keyring":
        (HERE / "keyring-entries").mkdir(exist_ok=True)
        return HERE / "keyring-entries" / hashlib.sha256(os.path.realpath(folder).encode()).hexdigest()
    return folder / STATE


def settings(folder):
    f = folder / "settings.json"
    return json.loads(f.read_text()) if KIND == "claude" and f.exists() else {}


def load_own_variables(folder):
    """What the profile's own files set. They win over what the CLI was given."""
    os.environ.update(settings(folder).get("env", {}))
    if KIND == "codex" and (folder / ".env").exists():
        os.environ.update(line.split("=", 1) for line in (folder / ".env").read_text().splitlines() if "=" in line)


def simple():
    return KIND == "claude" and bool(os.environ.get("CLAUDE_CODE_SIMPLE"))


def anthropic_folder():
    return Path(os.environ.get("ANTHROPIC_CONFIG_DIR") or Path(os.environ["HOME"]) / ".config/anthropic")


def show(case, folder, ends=None):
    c = DATA[KIND][case]
    out = c["stdout"].replace("{folder}", json.dumps(str(folder))[1:-1])
    if ends and KIND == "claude":
        out = json.dumps({**json.loads(out), "loginExpiresAt": ends}, separators=(",", ":")) + "\n"
    sys.stdout.write(out)
    sys.stderr.write(c["stderr"])
    return c["exit"]


def wait(done=lambda: False):
    """Sleep until the time is up (False) or `done` (True)."""
    end = time.monotonic() + float(word("wait_seconds", "600"))
    while time.monotonic() < end:
        if done():
            return True
        time.sleep(0.02)
    return False


def status(folder):
    forced = word("status")
    if forced == "hang":
        wait()
        return 1
    if forced:
        return show(forced, folder)
    for name, case in OVERRIDES[KIND].items():
        if os.environ.get(name):
            return show(case, folder)
    if simple():
        return show("signed_out", folder)
    if KIND == "claude" and "apiKeyHelper" in settings(folder):
        return show("api_key_helper", folder)
    modelled = "CLAUDE_SECURESTORAGE_CONFIG_DIR"
    if any(os.environ.get(n) for n in DATA["credential_variables"][KIND] if n != modelled):
        return show(FORGOTTEN[KIND], folder)
    if KIND == "codex" and (HERE / "policy_hides").exists():
        return show("signed_out", folder)
    state = state_file(folder)
    stored, *ends = state.read_text().split() if state.exists() else ["signed_out"]
    active = anthropic_folder() / "fake-active-profile"
    if KIND == "claude" and active.exists() and stored != "api_key":
        if active.read_text().strip() == "oidc_federation" or stored == "signed_out":
            return show("unknown_method", folder)
    return show(stored, folder, *ends)


def alive(port):
    """Whether the `codex` sign-in that took this port still runs."""
    try:
        os.kill(int(port.read_text()), 0)
        return True
    except (FileNotFoundError, ProcessLookupError, ValueError):
        return False


def take_port():
    """Take a callback port. Return its number, a check for having lost it and a way to free it, or None."""
    busy = word("callback_busy").split()
    me = str(os.getpid())
    number = "1455" if "1455" not in busy else "1457"
    port = HERE / f"callback-{number}"
    if number == "1457" and ("1457" in busy or alive(port)):
        return None
    # Replace in one step, so a waiting sign-in never reads half a line.
    mine = HERE / f"callback-{number}.{me}"
    mine.write_text(me)
    mine.replace(port)

    def lost():
        return not port.exists() or port.read_text() != me

    return number, lost, lambda: lost() or port.unlink()


def login(folder, device):
    if KIND == "codex":
        if os.environ.get("OPENAI_FEDERATION_RULE_ID"):
            return fail("Synthetic refusal: workload identity controls authentication")
        if word("login", "success") in WORDS:
            state_file(folder).unlink(missing_ok=True)
        if not device:
            port = take_port()
            if port is None:
                return fail("Port 127.0.0.1:1457 is already in use")
            number, lost, free = port
            print(f"Starting local login server on http://localhost:{number}", flush=True)
            try:
                return finish_login(folder, device, lost)
            finally:
                free()
    return finish_login(folder, device, lambda: False)


STORES = {"success": "subscription", "second_account": "second_account", "api_key": "api_key",
          "stored_then_wait": "second_account", "browser_failed": "subscription", "needs_code": "subscription"}
WORDS = {*STORES, "denied", "not_saved", "claims_success", "wait", "unreachable"}


def finish_login(folder, device, lost):
    does = word("login", "success")
    if does not in WORDS:
        return fail("fake_account_cli: unknown login word " + does, 64)
    if device and does in ("browser_failed", "unreachable"):
        does = "success"
    folder.mkdir(parents=True, exist_ok=True)

    def store():
        if simple():
            state_file(folder).unlink(missing_ok=True)
            anthropic_folder().mkdir(parents=True, exist_ok=True)
            (anthropic_folder() / "fake-active-profile").write_text("user_oauth")
        else:
            count = int(word("sign-ins", "0")) + 1
            (HERE / "sign-ins").write_text(str(count))
            state_file(folder).write_text(f"{STORES[does]} {2030 + count}-01-01T00:00:00Z")

    if does == "stored_then_wait":
        store()
    # Said every time: the CLI doesn't know whether a browser opened.
    print("If your browser did not open, navigate to this URL to authenticate: "
          "https://signin.example.invalid/synthetic", flush=True)
    if device:
        print("Synthetic one-time code: EXAMPLE", flush=True)
    waits = ("wait", "stored_then_wait", "unreachable")
    by_user = {"browser_failed": "opened_by_hand", "needs_code": "code_entered"}
    if does in (*waits, *by_user):
        ended = wait(lambda: lost() or (does in by_user and (HERE / by_user[does]).exists()))
        if ended and lost():
            return fail("Synthetic failure: another sign-in took the callback port")
        if not ended:
            return fail("Synthetic sign-in failure: nobody finished it in the browser")
    if does in ("denied", "not_saved"):
        return fail("Synthetic sign-in failure: " + does)
    if does in STORES:
        store()
    print("Synthetic sign-in finished")
    return 0


def main():
    if KIND not in KINDS:
        return fail("fake_account_cli: symlink it as claude or codex", 64)
    args = sys.argv[1:]
    var, default, logins, statuses = KINDS[KIND]
    chosen = os.environ.get(var)
    folder = Path(chosen or Path(os.environ["HOME"]) / default)
    shared = ({"anthropic_folder": str(anthropic_folder())} if KIND == "claude" else
              {"sqlite_folder": os.environ.get("CODEX_SQLITE_HOME") or str(folder)})
    with (HERE / "calls").open("a") as log:
        log.write(json.dumps({"args": args, "folder": str(folder), "explicit": var in os.environ, **shared,
                              "credential_vars": [n for n in DATA["credential_variables"][KIND] if n in os.environ]}) + "\n")
    if args == ["--version"]:
        print(word("version", "0.0.0-fake"))
        return 0
    if args not in logins + statuses:
        return fail("fake_account_cli: unsupported arguments", 64)
    load_own_variables(folder)
    folder = Path(os.environ.get(var) or folder)
    if KIND == "claude" and word("redirect"):
        folder = Path(word("redirect"))
    # Only a folder that was asked for by name has to exist already.
    if KIND == "codex" and chosen and not folder.is_dir():
        return show("folder_missing", folder)
    return login(folder, "--device-auth" in args) if args in logins else status(folder)


sys.exit(main())
