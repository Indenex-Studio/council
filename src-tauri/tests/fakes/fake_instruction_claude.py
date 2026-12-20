#!/usr/bin/env python3
"""A stand-in for `claude -p --input-format stream-json --replay-user-messages`, for tests.

Each user message is echoed back (as the real CLI does with --replay-user-messages) and
answered with one short turn. A message containing "die-before-reading" makes the first
process that gets it exit without reading it, as if it crashed or Council closed. The
marker file in the working folder makes later processes read it normally. Every message
read is appended to `.fake-read` in the working folder."""
import json
import os
import sys


def out(v):
    sys.stdout.write(json.dumps(v) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    if msg.get("type") != "user":
        continue
    content = msg["message"]["content"]
    text = content if isinstance(content, str) else " ".join(p.get("text", "") for p in content)
    if "die-before-reading" in text and not os.path.exists(".fake-died"):
        open(".fake-died", "w").close()
        sys.exit(1)
    with open(".fake-read", "a") as f:
        f.write(text.replace("\n", " ") + "\n")
    out({"type": "system", "subtype": "init", "session_id": "sess-fake", "model": "fake"})
    out({"type": "user", "message": {"role": "user", "content": text}})
    out({"type": "assistant", "parent_tool_use_id": None, "message": {"content": [{"type": "text", "text": "OK."}]}})
    out({"type": "result", "subtype": "success", "is_error": False, "result": "OK.", "permission_denials": []})
