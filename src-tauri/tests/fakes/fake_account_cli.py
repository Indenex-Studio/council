#!/usr/bin/env python3
"""A stand-in for `claude` and `codex` sign-in and status. It has no network, browser or credentials.

Symlink it as `claude` or `codex` in a test's own folder (don't copy it: it reads
account_status_cases.json next to the real file). See docs/account-provider-compatibility.md.

Beside the symlink a test may write:
  login   what the next sign-ins do, one word (default success):
            success         profile becomes `subscription`, exit 0
            second_account  profile becomes `second_account`, exit 0
            api_key         the user picked API billing: profile becomes `api_key`, exit 0
            denied          exit 1, profile unchanged
            not_saved       exit 1, profile unchanged (the browser step worked, storing didn't)
            claims_success  exit 0, profile unchanged
            wait            waits until it is stopped, profile unchanged
  status  a case name from account_status_cases.json, overriding what the profile holds,
          or `hang`
It appends each call to `calls` as JSON: arguments, profile folder and names (never values) of
credential variables it was given.

The profile's state is one word in `fake-account-state` in its folder: CLAUDE_CONFIG_DIR or
CODEX_HOME, else the default folder under HOME. Tests must set HOME to a temporary folder.
"""
import json
import os
import sys
import time
from pathlib import Path

CASES = json.loads((Path(__file__).resolve().parent / "account_status_cases.json").read_text())
HERE = Path(sys.argv[0]).absolute().parent
KIND = Path(sys.argv[0]).name
VAR, DEFAULT, LOGIN, STATUS, OVERRIDES = {
    "claude": ("CLAUDE_CONFIG_DIR", ".claude", ["auth", "login"], ["auth", "status"],
               {"CLAUDE_CODE_USE_BEDROCK": "third_party", "ANTHROPIC_API_KEY": "api_key",
                "CLAUDE_CODE_OAUTH_TOKEN": "oauth_token"}),
    "codex": ("CODEX_HOME", ".codex", ["login"], ["login", "status"],
              {"CODEX_ACCESS_TOKEN": "access_token"}),
}[KIND]


def word(name, default=""):
    f = HERE / name
    return f.read_text().strip() if f.exists() else default


def show(case):
    c = CASES[KIND][case]
    sys.stdout.write(c["stdout"])
    sys.stderr.write(c["stderr"])
    return c["exit"]


def status(state):
    forced = word("status")
    if forced == "hang":
        time.sleep(600)
    if forced:
        return show(forced)
    # A credential in the environment wins over a stored sign-in.
    for name, case in OVERRIDES.items():
        if os.environ.get(name):
            return show(case)
    return show(state.read_text().strip() if state.exists() else "signed_out")


def login(state):
    does = word("login", "success")
    print("Open this page to sign in: https://signin.example.invalid/synthetic", flush=True)
    if does == "wait":
        time.sleep(600)
    if does in ("denied", "not_saved"):
        print("Synthetic sign-in failure: " + does, file=sys.stderr)
        return 1
    if does != "claims_success":
        state.write_text({"success": "subscription"}.get(does, does))
    print("Synthetic sign-in finished")
    return 0


def main():
    args = sys.argv[1:]
    folder = Path(os.environ.get(VAR) or Path(os.environ["HOME"]) / DEFAULT)
    with (HERE / "calls").open("a") as log:
        log.write(json.dumps({"args": args, "folder": str(folder), "explicit": VAR in os.environ,
                              "credential_vars": sorted(n for n in OVERRIDES if n in os.environ)}) + "\n")
    if args == ["--version"]:
        print("0.0.0-fake")
        return 0
    if KIND == "codex" and not folder.is_dir():
        return show("folder_missing")
    state = folder / "fake-account-state"
    if args in (STATUS, STATUS + ["--json"]):
        return status(state)
    if args == LOGIN:
        folder.mkdir(parents=True, exist_ok=True)
        return login(state)
    print("fake_account_cli: unexpected arguments", file=sys.stderr)
    return 64


sys.exit(main())
