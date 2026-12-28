"""Trial: tell Council that a Claude cloud session's turn ended.

Claude Code runs this after every turn. It pushes one commit without files to council-status-<session>.
The commit says how the turn ended and which commit the session is on. The reply is never included,
because this repository is public. It never blocks or fails the turn.
"""
import json
import os
import re
import subprocess
import sys
import time


def git(*args, data=None):
    return subprocess.run(["git", *args], cwd=os.environ.get("CLAUDE_PROJECT_DIR") or None, input=data,
                          text=True, capture_output=True, check=True, timeout=25).stdout.strip()


def report(event):
    session = re.sub(r"^(cse|session)_", "", os.environ.get("CLAUDE_CODE_REMOTE_SESSION_ID", ""))
    if os.environ.get("CLAUDE_CODE_REMOTE") != "true" or not re.fullmatch(r"[A-Za-z0-9]{8,64}", session):
        return
    if event.get("hook_event_name") == "StopFailure":
        kind = str(event.get("error", ""))
        state = "failed " + (kind if re.fullmatch(r"[a-z_]{1,40}", kind) else "unknown")
    else:
        # Helpers or commands still running mean that the session goes on by itself later.
        state = "waiting" if event.get("background_tasks") else "finished"
    dirty = "yes" if git("status", "--porcelain") else "no"
    body = (f"Council-Turn: {session} {state}\n\nHead: {git('rev-parse', 'HEAD')}\n"
            f"Uncommitted: {dirty}\nAt: {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}\n")
    ref = f"refs/heads/council-status-{session}"
    mine = "refs/council/turn-report"
    last = subprocess.run(["git", "rev-parse", "-q", "--verify", mine], text=True, capture_output=True,
                          cwd=os.environ.get("CLAUDE_PROJECT_DIR") or None).stdout.strip()
    tree = git("mktree", data="")
    commit = git("commit-tree", tree, *(["-p", last] if last else []), data=body)
    git("push", "--quiet", "origin", f"{commit}:{ref}")
    git("update-ref", mine, commit)


try:
    report(json.load(sys.stdin))
except Exception as e:  # A report that fails must not cost the session anything.
    print(f"turn report failed: {type(e).__name__}", file=sys.stderr)
