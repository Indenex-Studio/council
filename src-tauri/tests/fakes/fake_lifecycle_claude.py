#!/usr/bin/env python3
"""A stand-in for `claude -p --input-format stream-json` that plays both lifecycle roles.

Usage: fake_lifecycle_claude.py CONTROL_DIR [claude args...]

* Implementer turns commit to the worktree (the current directory) and end.
* A correction request ("An independent review of your commit") commits a fix and ends.
* A reviewer turn ("Independently review") writes CONTROL_DIR/ready.PID with its task text and
  waits for CONTROL_DIR/release.PID, so the test can record the verdict while the turn runs.
  CONTROL_DIR/crash.PID instead makes the reviewer process die mid-turn.

Failure modes, chosen by a marker in the implementer's first prompt (its task):

* `[crash-once]`: the first turn writes partial work and the process dies before its result.
  Later turns finish normally.
* `[crash-always]`: every turn in this worktree writes partial work and dies, including resumes.
* `[dirty]`: the first turn leaves its work uncommitted. Asked to commit, it commits.
* `[approve]`: the turn asks Council's permission (`can_use_tool`, Bash) and waits for the
  answer. It writes the answer to CONTROL_DIR/approval.PID and commits only when allowed.
* `[limit]`: the first turn in this worktree writes partial work and hits the account's weekly
  usage limit, which resets at the unix time in CONTROL_DIR/reset. Later turns finish normally.
* CONTROL_DIR/offline exists: every turn, a reviewer's too, writes partial work and ends on a lost
  connection, and the process lives on, as the real CLI does. Told to continue, it does that turn.
* `[hang]`: the turn makes no progress until CONTROL_DIR/unhang exists (a stalled worker).

A worker that owns a deliverable (its instructions say "Checkpoints are not reviewed") ends each
turn with `COUNCIL_READY: <its commit>`, unless its task has one of these markers:

* `[checkpoint]`: the first turn only commits a checkpoint. Asked whether it is finished, it
  commits the rest and hands that in.
* `[question]`: it never hands anything in.
* `[steady]`: a correction commits nothing new, nor does being asked to hand the work in.

A worker's task can name files as `writes:a,b`; each turn then adds a line to every one of them.
CONTROL_DIR/pace holds the seconds that the work on one file takes.

Every process appends "PID CWD" to CONTROL_DIR/launches.log when it starts.
"""
import json
import os
import re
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


with open(os.path.join(control, "launches.log"), "a") as f:
    f.write(f"{os.getpid()} {os.getcwd()}\n")


def send(**fields):
    print(json.dumps(fields), flush=True)


def commit(message, areas=1):
    files = re.search(r"writes:(\S+)", task or "")
    files = files.group(1).split(",") if files else ["work.txt"]
    for name in files:
        os.makedirs(os.path.dirname(name) or ".", exist_ok=True)
        with open(name, "a") as f:
            f.write(message + "\n")
    pace = os.path.join(control, "pace")
    if os.path.exists(pace):
        with open(pace) as f:
            time.sleep(float(f.read()) * areas)
    git = ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]
    subprocess.run(git + ["add", *files], check=True, capture_output=True)
    subprocess.run(git + ["commit", "-qm", message], check=True, capture_output=True)


def ask_permission(command):
    """Ask the host to allow a Bash command and wait for its control_response."""
    request_id = f"perm-{os.getpid()}"
    send(type="control_request", request_id=request_id, request={
        "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command},
        "description": command})
    while True:
        line = sys.stdin.readline()
        if not line:
            sys.exit(1)
        try:
            msg = json.loads(line)
        except ValueError:
            continue
        resp = msg.get("response") or {}
        if msg.get("type") == "control_response" and resp.get("request_id") == request_id:
            behavior = resp.get("response", {}).get("behavior")
            with open(os.path.join(control, f"approval.{os.getpid()}"), "w") as f:
                f.write(json.dumps({"command": command, "behavior": behavior}))
            return behavior == "allow"


def lose_connection():
    send(type="result", subtype="success", is_error=True, permission_denials=[],
         result="API Error: No internet route \u2014 check your connection or VPN (EHOSTUNREACH)")


offline = os.path.join(control, "offline")
cut_off = None
turn = 0
model = args[args.index("--model") + 1] if "--model" in args else "fake"
owner = any("Checkpoints are not reviewed" in a for a in args)
task = None
while True:
    line = sys.stdin.readline()
    if not line:
        break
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
    task = task or text
    if cut_off and "A lost connection cut off your last turn" in text:
        text = cut_off
    cut_off = None
    send(type="system", subtype="init", session_id=f"lifecycle-{os.getpid()}", model=model)
    crashed = os.path.join(control, "crashed." + os.getcwd().replace(os.sep, "_"))
    # Kept for a later process of the same worker, which doesn't see the task again.
    steady = os.path.join(control, "steady." + os.getcwd().replace(os.sep, "_"))
    if "[steady]" in task and "Independently review" not in task:
        open(steady, "w").close()
    crashy = os.path.join(control, "crashy." + os.getcwd().replace(os.sep, "_"))
    if os.path.exists(offline):
        cut_off = text
        if "Independently review" not in text:
            with open("work.txt", "a") as f:
                f.write("partial\n")
        lose_connection()
        continue
    if "Independently review" in text:
        # Written whole, then renamed: the test must never read half a task.
        partial = os.path.join(control, f"partial.{os.getpid()}")
        with open(partial, "w") as f:
            f.write(text)
        os.replace(partial, os.path.join(control, f"ready.{os.getpid()}"))
        release = os.path.join(control, f"release.{os.getpid()}")
        crash = os.path.join(control, f"crash.{os.getpid()}")
        while not os.path.exists(release):
            if os.path.exists(crash):
                os._exit(3)
            if os.path.exists(offline):
                cut_off = text
                os.remove(os.path.join(control, f"ready.{os.getpid()}"))
                break
            time.sleep(0.02)
        if cut_off:
            lose_connection()
            continue
        result = "Verdict recorded."
    elif "[crash-always]" in text or os.path.exists(crashy):
        open(crashy, "w").close()
        with open("work.txt", "a") as f:
            f.write(f"partial (turn {turn})\n")
        os._exit(3)
    elif "without handing the work in" in text and "[question]" in task:
        result = "Which colour should it be?"
    elif "without handing the work in" in text and os.path.exists(steady):
        result = "Finished."
    elif "without handing the work in" in text:
        commit(f"the rest (turn {turn})")
        result = "Finished."
    elif "Part of your deliverable is ready" in text:
        sha = re.search(r"commit ([0-9a-f]{40})", text).group(1)
        subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "merge", "-q", "--no-edit", sha], check=True, capture_output=True)
        result = "Took the part in."
    elif "An independent review of your commit" in text and os.path.exists(steady):
        result = "I see nothing to change."
    elif "An independent review of your commit" in text:
        commit(f"fix after review (turn {turn})")
        result = "Fixed the findings and committed."
    elif "uncommitted changes" in text:
        commit(f"commit the finished work (turn {turn})")
        result = "Committed."
    elif "haven't recorded a verdict" in text:
        result = "Done."
    elif "[crash-once]" in text and not os.path.exists(crashed):
        open(crashed, "w").close()
        with open("work.txt", "a") as f:
            f.write("partial\n")
        send(type="assistant", parent_tool_use_id=None, message={"content": [{"type": "text", "text": "Halfway..."}]})
        os._exit(3)
    elif "[limit]" in text and not os.path.exists(crashed + ".limit"):
        open(crashed + ".limit", "w").close()
        with open("work.txt", "a") as f:
            f.write("partial\n")
        with open(os.path.join(control, "reset")) as f:
            reset = int(f.read())
        send(type="rate_limit_event", rate_limit_info={
            "status": "rejected", "rateLimitType": "seven_day", "resetsAt": reset,
            "unifiedWindows": {"seven_day": {"utilization": 1.0, "resetsAt": reset}}})
        send(type="result", subtype="success", is_error=True, result="You've hit your weekly limit",
             api_error_status=429, permission_denials=[])
        continue
    elif "[dirty]" in text:
        with open("work.txt", "a") as f:
            f.write(f"uncommitted (turn {turn})\n")
        result = "Implemented; not committed yet."
    elif "[approve]" in text:
        if ask_permission("cargo test --lib"):
            commit(f"implement after an allowed command (turn {turn})")
            result = "Implemented and committed."
        else:
            result = "The command was denied."
    elif "[hang]" in text:
        while not os.path.exists(os.path.join(control, "unhang")):
            time.sleep(0.05)
        commit(f"implement after a long stall (turn {turn})")
        result = "Implemented and committed."
    else:
        commit(f"implement (turn {turn})", len((re.search(r"writes:(\S+)", task) or [0, "one"])[1].split(",")))
        result = "Implemented and committed."
    if owner and "[question]" not in task and not ("[checkpoint]" in task and turn == 1):
        head = subprocess.run(["git", "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
        result += f"\nCOUNCIL_READY: {head}"
    send(type="assistant", parent_tool_use_id=None, message={"content": [{"type": "text", "text": result}]})
    send(type="result", subtype="success", is_error=False, result=result, permission_denials=[])
