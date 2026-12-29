"""Tell Council that a turn of its Claude web session ended.

Claude Code runs this when a message arrives and after every turn (see .claude/settings.json). A
session that Council didn't start has no finish line in its messages, so nothing is pushed for it.
For the others it adds one commit without files to `council-status-<hash>-turns`, which says which
message the turn answered and how it ended. Everyone who can see the repository can read that, so the
reply is never included, and the thread only as a hash: a reviewer signs its verdict with the thread's id.
Whatever goes wrong here, the turn goes on.

Council reads this in src-tauri/src/projects/web_watch.rs. docs/keeping-work-moving.md explains it.
"""
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

# Council's finish line for one message: the thread and, after the launch, the message's number.
LINE = re.compile(r"`Council-Done: ([A-Za-z0-9-]{8,64})(?: (\d{1,9}))?`")
ENV = {**os.environ, "GIT_TERMINAL_PROMPT": "0", **{f"GIT_{who}_{k}": v for who in ("AUTHOR", "COMMITTER")
       for k, v in (("NAME", "Council"), ("EMAIL", "council@localhost"))}}


def git(*args, check=True):
    return subprocess.run(["git", *args], cwd=os.environ.get("CLAUDE_PROJECT_DIR") or None, env=ENV, input="",
                          text=True, capture_output=True, check=check, timeout=12).stdout.strip()


def note(prompt, saved):
    """Remember which message the session just got. Its first one starts with its own finish line."""
    found = LINE.findall(prompt)
    if not found:
        return
    if saved.exists():
        known = saved.read_text().split()[0]
    elif "Council requires " in prompt[:200]:
        known = found[0][0]
    else:  # Someone's own session that only quotes a finish line.
        return
    turns = [int(n or 0) for thread, n in found if thread == known]
    if turns:
        saved.write_text(f"{known} {max(turns)}")


def report(event, saved):
    if not saved.exists():
        return
    thread, turn = saved.read_text().split()
    if event["hook_event_name"] == "StopFailure":
        kind = str(event.get("error", ""))
        state = "failed " + (kind if re.fullmatch(r"[a-z_]{1,40}", kind) else "unknown")
    else:
        # Whatever still runs, or is scheduled, wakes the session again.
        state = "background" if event.get("background_tasks") or event.get("session_crons") else "finished"
    left = git("status", "--porcelain")
    if state == "finished" and not event.get("stop_hook_active"):
        # Claude's cloud sends a session back to work once for this, so the turn isn't over yet.
        if left or git("rev-list", "-n", "1", "HEAD", "--not", "--remotes", check=False):
            return
    thread = hashlib.sha256(thread.encode()).hexdigest()
    message = f"Council-Turn: {thread} {turn} {state}"
    if left:
        message += "\n\nUncommitted: yes"
    branch = f"council-status-{thread[:12]}-turns"
    tree = git("mktree")
    for last_try in (False, True):
        # Another session of the same worker may have reported here before.
        tip = git("ls-remote", "origin", f"refs/heads/{branch}").split()
        if tip:
            git("fetch", "-q", "origin", tip[0])
        commit = git("commit-tree", tree, *(["-p", tip[0]] if tip else []), "-m", message)
        try:
            git("push", "-q", "origin", f"{commit}:refs/heads/{branch}")
            return
        except subprocess.SubprocessError:
            if last_try:
                raise


def main():
    if os.environ.get("CLAUDE_CODE_REMOTE") != "true":
        return
    event = json.load(sys.stdin)
    saved = Path(git("rev-parse", "--absolute-git-dir")) / "council-turn"
    if event["hook_event_name"] == "UserPromptSubmit":
        note(event.get("prompt", ""), saved)
    else:
        report(event, saved)


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        print(f"turn report failed: {type(e).__name__}", file=sys.stderr)
