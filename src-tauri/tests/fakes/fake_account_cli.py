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
          Any other word exits 64. When nothing is stored, `claude` keeps the earlier sign-in. `codex`
          has already cleared it, as 0.180.0 does before the browser opens.
  status  a case name from account_status_cases.json, overriding what the profile holds,
          or `hang` (exit 1 without output after `wait_seconds`)
  callback_busy
          its presence means a program that isn't Codex holds Codex's callback port: `codex` sign-in exits 1

The folder that holds the symlink stands for one computer, with one Codex callback port. A second
`codex` sign-in there ends the one that is waiting, whatever its profile, as 0.180.0 can.

It appends each call to `calls` as JSON: arguments, profile folder, whether the folder variable was
set, and names (never values) of the credential variables it was given.

The profile's state is one word in `fake-account-state` in its folder: CLAUDE_CONFIG_DIR or
CODEX_HOME, else the default folder under HOME, which the first sign-in creates. Tests must set
HOME to a temporary folder. Arguments the real sign-in and status don't need exit 64 and change nothing.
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
    "codex": ("CODEX_HOME", ".codex", (["login"],), (["login", "status"],)),
}
# The first of these that is set decides the status, ahead of a stored sign-in. The other credential
# variables are only recorded in `calls`: how status shows them isn't known.
OVERRIDES = {
    "claude": {"CLAUDE_CODE_USE_BEDROCK": "third_party", "CLAUDE_CODE_USE_VERTEX": "third_party",
               "CLAUDE_CODE_USE_FOUNDRY": "third_party", "ANTHROPIC_AUTH_TOKEN": "unknown_method",
               "ANTHROPIC_API_KEY": "api_key", "CLAUDE_CODE_OAUTH_TOKEN": "oauth_token",
               "ANTHROPIC_PROFILE": "unknown_method", "ANTHROPIC_FEDERATION_RULE_ID": "unknown_method"},
    "codex": {"OPENAI_FEDERATION_RULE_ID": "workload_identity", "CODEX_ACCESS_TOKEN": "access_token"},
}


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
    state = folder / STATE
    return show(state.read_text().strip() if state.exists() else "signed_out", folder)


def login(folder):
    does = word("login", "success")
    stores = {"success": "subscription", "second_account": "second_account", "api_key": "api_key",
              "stored_then_wait": "second_account"}
    if does not in {*stores, "denied", "not_saved", "claims_success", "wait"}:
        return fail("fake_account_cli: unknown login word " + does, 64)
    replaced = lambda: False  # noqa: E731
    if KIND == "codex":
        if os.environ.get("OPENAI_FEDERATION_RULE_ID"):
            return fail("Synthetic refusal: workload identity controls authentication")
        (folder / STATE).unlink(missing_ok=True)
        if (HERE / "callback_busy").exists():
            return fail("Synthetic failure: the callback port is already in use")
        me, port = str(os.getpid()), HERE / "callback-port"
        # Replace in one step, so a waiting sign-in never reads half a line.
        mine = HERE / f"callback-port.{me}"
        mine.write_text(me)
        mine.replace(port)
        replaced = lambda: port.read_text() != me  # noqa: E731
    folder.mkdir(parents=True, exist_ok=True)
    if does == "stored_then_wait":
        (folder / STATE).write_text(stores[does])
    print("Open this page to sign in: https://signin.example.invalid/synthetic", flush=True)
    if does in ("wait", "stored_then_wait") and wait(replaced):
        return fail("Synthetic failure: another sign-in took the callback port")
    if does in ("denied", "not_saved", "wait", "stored_then_wait"):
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
    return login(folder) if args in logins else status(folder)


sys.exit(main())
