#!/usr/bin/env python3
"""A stand-in for `claude -p --input-format stream-json` in a lead's seat: fake_lead.py DIR [args].

Every message it gets is written to DIR/heard (one JSON string per line) and echoed, as the real CLI
does. It answers with DIR/says, or "Waiting for my workers.". While DIR/tries exists, it first asks
to run the command in it, and writes the host's answer to DIR/answered. DIR/lead-args has its
arguments, one JSON list per start. While DIR/busy exists its turn goes on.
"""
import json
import pathlib
import sys
import time

root, args = pathlib.Path(sys.argv[1]), sys.argv[2:]


def add(name, value):
    with (root / name).open("a") as f:
        print(json.dumps(value), file=f)


def send(**fields):
    print(json.dumps(fields), flush=True)


add("lead-args", args)
n = 0
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") != "user":
        continue
    n += 1
    content = msg["message"]["content"]
    text = content if isinstance(content, str) else " ".join(c.get("text", "") for c in content)
    add("heard", text)
    send(type="system", subtype="init", session_id="lead-session", model="fake")
    send(type="user", message={"content": text})
    if (root / "tries").exists():
        command = (root / "tries").read_text()
        (root / "tries").unlink()
        send(type="control_request", request_id=f"req-{n}", request={
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command}, "description": command})
        for reply in sys.stdin:
            reply = json.loads(reply)
            if reply.get("type") == "control_response":
                add("answered", reply["response"]["response"]["behavior"])
                break
    while (root / "busy").exists():
        time.sleep(0.02)
    says = (root / "says").read_text() if (root / "says").exists() else "Waiting for my workers."
    send(type="assistant", parent_tool_use_id=None, message={"content": [{"type": "text", "text": says}]})
    send(type="result", subtype="success", is_error=False, result=says, permission_denials=[])
