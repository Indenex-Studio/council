"""Tell Council that a turn of its Claude web session ended.

Claude Code runs this when a message arrives and after every turn (see .claude/settings.json). A
session that Council didn't start has no finish line in its messages, so nothing is pushed for it.
For the others it adds one commit without files to `council-status-<id>-turns`, which says which
message the turn answered and how it ended. The reply is never included, because everyone who can
see the repository can read the commit. Whatever goes wrong here, the turn goes on.

Council reads this in src-tauri/src/projects/web_watch.rs. docs/keeping-work-moving.md explains it.
"""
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
    known = saved.read_text().split()[0] if saved.exists() else found[0][0]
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
    message = f"Council-Turn: {thread} {turn} {state}"
    if git("status", "--porcelain"):
        message += "\n\nUncommitted: yes"
    branch = "council-status-" + re.sub("[^A-Za-z0-9]", "", thread)[:12] + "-turns"
    tree = git("mktree")
    for last_try in (False, True):
        # Another session of the same worker may have reported here before.
        tip = git("ls-remote", "origin", f"refs/heads/{branch}").split()
        if tip:
            git("fetch", "-q", "--depth", "1", "origin", tip[0])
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
