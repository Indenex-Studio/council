#!/usr/bin/env python3
"""Only answers the exact wire requests in the offline integration test."""
import json
import sys

args = sys.argv[1:]
if args[:2] in (["features", "list"], ["mcp", "list"]):
    print("[]")
    sys.exit(0)


def send(**fields):
    print(json.dumps(fields), flush=True)


if args[0] == "exec":
    assert args[args.index("-m") + 1] == "fixture-codex"
    assert 'model_reasoning_effort="high"' in args
    assert sys.stdin.read().strip() == "exec probe"
    send(type="thread.started", thread_id="exec-session")
    send(type="turn.completed", usage={"input_tokens": 13, "output_tokens": 3})
elif args[0] == "app-server":
    for line in sys.stdin:
        request = json.loads(line)
        method, params = request["method"], request["params"]
        if method == "initialized":
            continue
        if method == "initialize":
            send(id=request["id"], result={})
        elif method in ("thread/start", "thread/resume"):
            assert params["model"] == "fixture-codex"
            assert params["config"]["model_reasoning_effort"] == "high"
            if method == "thread/resume":
                assert params["threadId"] == "codex-session"
            send(id=request["id"], result={"thread": {"id": "codex-session"},
                 "model": params["model"], "reasoningEffort": params["config"]["model_reasoning_effort"]})
        elif method == "turn/start":
            assert params["threadId"] == "codex-session"
            send(id=request["id"], result={"turn": {"id": "turn"}})
            send(method="turn/completed", params={"turn": {"status": "completed", "items": []}})
        else:
            raise AssertionError(method)
else:
    assert args[args.index("--model") + 1] == "fixture-claude"
    assert args[args.index("--effort") + 1] == "medium"
    assert "--resume" not in args
    for line in sys.stdin:
        text = json.loads(line)["message"]["content"]
        assert all(section in text for section in ("Task", "Decisions", "Files", "Tests", "Issues", "wire objective"))
        send(type="system", subtype="init", session_id="claude-session", model="fixture-claude")
        send(type="result", subtype="success", result="handoff accepted", usage={"input_tokens": 17})
