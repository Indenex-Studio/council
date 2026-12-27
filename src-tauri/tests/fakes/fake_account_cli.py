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
          Any other word exits 64. When nothing is stored, `claude` keeps the earlier sign-in. `codex`
          has already cleared it, as 0.180.0 does before the browser opens.
  status  a case name from account_status_cases.json, overriding what the profile holds,
          or `hang` (exit 1 without output after `wait_seconds`)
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
STATE = "fake-account-state"
VAR, DEFAULT, LOGIN, STATUS, OVERRIDES = {
    "claude": ("CLAUDE_CONFIG_DIR", ".claude", ["auth", "login"], ["auth", "status"],
               {"CLAUDE_CODE_USE_BEDROCK": "third_party", "ANTHROPIC_API_KEY": "api_key",
                "CLAUDE_CODE_OAUTH_TOKEN": "oauth_token"}),
    "codex": ("CODEX_HOME", ".codex", ["login"], ["login", "status"],
              {"OPENAI_FEDERATION_RULE_ID": "workload_identity", "CODEX_ACCESS_TOKEN": "access_token"}),
}[KIND]


def word(name, default=""):
    f = HERE / name
    return f.read_text().strip() if f.exists() else default


def show(case, folder):
    c = CASES[KIND][case]
    sys.stdout.write(c["stdout"].replace("{folder}", json.dumps(str(folder))[1:-1]))
    sys.stderr.write(c["stderr"])
    return c["exit"]


def wait():
    time.sleep(float(word("wait_seconds", "600")))


def status(folder):
    forced = word("status")
    if forced == "hang":
        wait()
        return 1
    if forced:
        return show(forced, folder)
    # A credential in the environment wins over a stored sign-in.
    for name, case in OVERRIDES.items():
        if os.environ.get(name):
            return show(case, folder)
    state = folder / STATE
    return show(state.read_text().strip() if state.exists() else "signed_out", folder)


def login(folder):
    does = word("login", "success")
    stores = {"success": "subscription", "second_account": "second_account", "api_key": "api_key"}
    if does not in {*stores, "denied", "not_saved", "claims_success", "wait"}:
        print("fake_account_cli: unknown login word " + does, file=sys.stderr)
        return 64
    if KIND == "codex":
        if os.environ.get("OPENAI_FEDERATION_RULE_ID"):
            print("Synthetic refusal: workload identity controls authentication", file=sys.stderr)
            return 1
        (folder / STATE).unlink(missing_ok=True)
    print("Open this page to sign in: https://signin.example.invalid/synthetic", flush=True)
    if does == "wait":
        wait()
    if does in ("denied", "not_saved", "wait"):
        print("Synthetic sign-in failure: " + does, file=sys.stderr)
        return 1
    if does in stores:
        (folder / STATE).write_text(stores[does])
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
        return show("folder_missing", folder)
    if args in (STATUS, STATUS + ["--json"]):
        return status(folder)
    if args == LOGIN:
        folder.mkdir(parents=True, exist_ok=True)
        return login(folder)
    print("fake_account_cli: unexpected arguments", file=sys.stderr)
    return 64


sys.exit(main())
