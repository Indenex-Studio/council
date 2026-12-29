#!/usr/bin/env python3
"""A stand-in for `codex` on this computer in a lead's seat: fake_codex_lead.py DIR [args].

It does what fake_lead.py does, over `codex app-server`: every message goes to DIR/heard, the answer is
DIR/says or "Waiting for my workers.", and while DIR/tries exists it first asks to run the command in it
and writes the host's answer to DIR/answered. DIR/lead-args has what each session was started with. Like
Codex, it says what it does in a message of its own before its last one.
"""
import json
import pathlib
import sys

root, args = pathlib.Path(sys.argv[1]), sys.argv[2:]
if args[:2] == ["features", "list"]:
    sys.exit(print("apps  stable  true\nshell_tool  stable  true"))
if args[:2] == ["mcp", "list"] or "mcp" in args and "list" in args:
    sys.exit(print(json.dumps([{"name": "mine", "enabled": True}])))
if "features" in args and "list" in args:
    sys.exit(print("apps  stable  true\nshell_tool  stable  true"))


def add(name, value):
    with (root / name).open("a") as f:
        print(json.dumps(value), file=f)


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def said(text, phase):
    send(method="item/completed", params={"item": {"type": "agentMessage", "id": f"m-{turn}-{phase}", "text": text, "phase": phase}})


turn = 0
while True:
    m = read()
    method, mid = m.get("method"), m.get("id")
    if method == "turn/start":
        turn += 1
        text = m["params"]["input"][0]["text"]
        send(id=mid, result={"turn": {"id": f"turn-{turn}"}})
        send(method="turn/started", params={"turn": {"id": f"turn-{turn}"}})
        add("heard", text)
        said("I'll look at it.", "commentary")
        if (root / "tries").exists():
            command = (root / "tries").read_text()
            (root / "tries").unlink()
            send(id=900 + turn, method="item/commandExecution/requestApproval", params={"command": command, "reason": "Needs the network"})
            while (answer := read()).get("id") != 900 + turn:
                pass
            add("answered", answer["result"]["decision"])
        says = (root / "says").read_text() if (root / "says").exists() else "Waiting for my workers."
        said(says, "final_answer")
        send(method="turn/completed", params={"turn": {"id": f"turn-{turn}", "status": "completed", "items": [{"type": "agentMessage", "text": says}], "error": None}})
    elif method in ("thread/start", "thread/resume"):
        add("lead-args", {"method": method, "args": args, **m["params"]})
        send(id=mid, result={"thread": {"id": "codex-lead-session"}})
    elif method == "model/list":
        send(id=mid, result={"data": [{"model": "fixture-model", "id": "fixture-model", "displayName": "Fake", "hidden": False, "isDefault": True, "inputModalities": ["text"], "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]}], "nextCursor": None})
    elif method == "account/rateLimits/read":
        send(id=mid, result={"rateLimits": {"primary": {"usedPercent": 15, "windowDurationMins": 300, "resetsAt": 42}}})
    elif method and mid is not None:
        send(id=mid, result={"userAgent": "fake"} if method == "initialize" else {})
