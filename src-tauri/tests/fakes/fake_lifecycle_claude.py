#!/usr/bin/env python3
"""A stand-in for `claude -p --input-format stream-json` that plays both lifecycle roles.

Usage: fake_lifecycle_claude.py CONTROL_DIR [claude args...]

* Implementer turns commit to the worktree (the current directory) and end.
* A correction request ("An independent review of your commit") commits a fix and ends.
* A reviewer turn ("Independently review") writes CONTROL_DIR/ready.PID with its task text and
  waits for CONTROL_DIR/release.PID, so the test can record the verdict while the turn runs.
"""
import json
import os
import subprocess
import sys
import time

control = sys.argv[1]
args = sys.argv[2:]
if args[:1] in (["--version"], ["-v"]):
    print("2.0.0 (Claude Code)")
    sys.exit(0)
if args[:2] in (["mcp", "list"],):
    sys.exit(0)


def send(**fields):
    print(json.dumps(fields), flush=True)


def commit(message):
    with open("work.txt", "a") as f:
        f.write(message + "\n")
    git = ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]
    subprocess.run(git + ["add", "work.txt"], check=True, capture_output=True)
    subprocess.run(git + ["commit", "-qm", message], check=True, capture_output=True)


turn = 0
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    if msg.get("type") != "user":
        continue
    content = msg["message"]["content"]
    text = content if isinstance(content, str) else " ".join(
        c.get("text", "") for c in content if isinstance(c, dict))
    turn += 1
    send(type="system", subtype="init", session_id=f"lifecycle-{os.getpid()}", model="fake")
    if "Independently review" in text:
        with open(os.path.join(control, f"ready.{os.getpid()}"), "w") as f:
            f.write(text)
        release = os.path.join(control, f"release.{os.getpid()}")
        while not os.path.exists(release):
            time.sleep(0.02)
        result = "Verdict recorded."
    elif "An independent review of your commit" in text:
        commit(f"fix after review (turn {turn})")
        result = "Fixed the findings and committed."
    elif "haven't recorded a verdict" in text or "uncommitted changes" in text:
        result = "Done."
    else:
        commit(f"implement (turn {turn})")
        result = "Implemented and committed."
    send(type="assistant", parent_tool_use_id=None, message={"content": [{"type": "text", "text": result}]})
    send(type="result", subtype="success", is_error=False, result=result, permission_denials=[])
