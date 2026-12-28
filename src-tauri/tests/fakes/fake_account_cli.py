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
            browser_failed  the CLI can't open a browser and says so; the page is opened by hand and
                            the callback works, so the profile becomes `subscription`, exit 0
            unreachable     the page opens but can't reach the callback: waits like `wait`
          Any other word exits 64. When nothing is stored, `claude` keeps the earlier sign-in. `codex`
          has already cleared it, as 0.180.0 does before the browser opens.
          `codex login --device-auth` clears it too, but needs no callback port, so `browser_failed`
          and `unreachable` succeed there.
  status  a case name from account_status_cases.json, overriding what the profile holds,
          or `hang` (exit 1 without output after `wait_seconds`)
  policy_hides
          its presence means a policy excludes the stored `codex` sign-in: status says `Not logged in`,
          and a sign-in still clears what is stored
  callback_busy
          the callback ports, 1455 and 1457, that a program other than Codex holds, separated by spaces.
          `codex` takes 1455, else 1457, else exits 1

The folder that holds the symlink stands for one computer. A second `codex` sign-in there ends the one
that waits on the port it takes, whatever its profile, as 0.180.0 can (assumed for 1457).

It appends each call to `calls` as JSON: arguments, profile folder, whether the folder variable was
set, and names (never values) of the credential variables it was given.

The profile's state is one word in `fake-account-state` in its folder: CLAUDE_CONFIG_DIR or
CODEX_HOME, else the default folder under HOME, which the first sign-in creates. Tests must set
HOME to a temporary folder. Any listed credential variable that is set hides a stored subscription,
so a forgotten one shows. Arguments the real sign-in and status don't need exit 64 and change nothing.
"""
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


def show(case, folder):
    c = DATA[KIND][case]
    sys.stdout.write(c["stdout"].replace("{folder}", json.dumps(str(folder))[1:-1]))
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
    if any(os.environ.get(n) for n in DATA["credential_variables"][KIND]):
        return show(FORGOTTEN[KIND], folder)
    if KIND == "codex" and (HERE / "policy_hides").exists():
        return show("signed_out", folder)
    state = folder / STATE
    return show(state.read_text().strip() if state.exists() else "signed_out", folder)


def take_port():
    """Take Codex's callback port and return it with a check for having lost it, or (None, None)."""
    busy = word("callback_busy").split()
    number = next((p for p in ("1455", "1457") if p not in busy), None)
    if number is None:
        return None, None
    me, port = str(os.getpid()), HERE / f"callback-{number}"
    # Replace in one step, so a waiting sign-in never reads half a line.
    mine = HERE / f"callback-{number}.{me}"
    mine.write_text(me)
    mine.replace(port)
    return number, lambda: port.read_text() != me


def login(folder, device):
    does = word("login", "success")
    stores = {"success": "subscription", "second_account": "second_account", "api_key": "api_key",
              "stored_then_wait": "second_account", "browser_failed": "subscription"}
    if does not in {*stores, "denied", "not_saved", "claims_success", "wait", "unreachable"}:
        return fail("fake_account_cli: unknown login word " + does, 64)
    if device and does in ("browser_failed", "unreachable"):
        does = "success"
    lost = lambda: False  # noqa: E731
    if KIND == "codex":
        if os.environ.get("OPENAI_FEDERATION_RULE_ID"):
            return fail("Synthetic refusal: workload identity controls authentication")
        (folder / STATE).unlink(missing_ok=True)
        if not device:
            number, lost = take_port()
            if number is None:
                return fail("Synthetic failure: Port 1457 is already in use")
            print(f"Starting local login server on http://localhost:{number}", flush=True)
    folder.mkdir(parents=True, exist_ok=True)
    if does == "stored_then_wait":
        (folder / STATE).write_text(stores[does])
    print("Open this page to sign in: https://signin.example.invalid/synthetic", flush=True)
    if device:
        print("Synthetic one-time code: EXAMPLE", flush=True)
    if does == "browser_failed":
        fail("Browser launch failed; open the URL above manually.")
    waits = ("wait", "stored_then_wait", "unreachable")
    if does in waits and wait(lost):
        return fail("Synthetic failure: another sign-in took the callback port")
    if does in ("denied", "not_saved", *waits):
        return fail("Synthetic sign-in failure: " + does)
    if does in stores:
        (folder / STATE).write_text(stores[does])
    print("Synthetic sign-in finished")
    return 0


def main():
    if KIND not in KINDS:
        return fail("fake_account_cli: symlink it as claude or codex", 64)
    args = sys.argv[1:]
    var, default, logins, statuses = KINDS[KIND]
    chosen = os.environ.get(var)
    folder = Path(chosen or Path(os.environ["HOME"]) / default)
    with (HERE / "calls").open("a") as log:
        log.write(json.dumps({"args": args, "folder": str(folder), "explicit": var in os.environ,
                              "credential_vars": [n for n in DATA["credential_variables"][KIND] if n in os.environ]}) + "\n")
    if args == ["--version"]:
        print("0.0.0-fake")
        return 0
    if args not in logins + statuses:
        return fail("fake_account_cli: unsupported arguments", 64)
    # Only a folder that was asked for by name has to exist already.
    if KIND == "codex" and chosen and not folder.is_dir():
        return show("folder_missing", folder)
    return login(folder, "--device-auth" in args) if args in logins else status(folder)


sys.exit(main())
