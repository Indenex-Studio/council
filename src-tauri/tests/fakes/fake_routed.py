#!/usr/bin/env python3
"""Only answers the exact wire requests in the offline integration test."""
import json
import sys

args = sys.argv[1:]
if args in (["exec", "--help"], ["exec", "resume", "--help"]):
    print("--cloud --json")
    sys.exit(0)
if args[:2] == ["features", "list"]:
    print("apps stable true")
    sys.exit(0)
if args[:2] == ["mcp", "list"]:
    print("[]")
    sys.exit(0)


def send(**fields):
    print(json.dumps(fields), flush=True)


if args[:2] == ["exec", "--cloud"]:
    assert args[:-1] == ["exec", "--cloud", "--json", "--env", "fake-env", "-m", "fixture-codex"]
    assert args[-1] == "cloud probe" or args[-1].endswith("Task:\nMCP cloud probe")
    send(type="thread.started", thread_id="cloud-session")
    send(type="turn.completed")
elif args[0] == "exec":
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
        elif method == "account/rateLimits/read":
            import time
            now = int(time.time())
            send(id=request["id"], result={"rateLimits": {
                "primary": {"usedPercent": 20, "windowDurationMins": 300, "resetsAt": now + 7200},
                "secondary": {"usedPercent": 30, "windowDurationMins": 10080, "resetsAt": now + 86400}}})
        elif method == "model/list":
            send(id=request["id"], result={"data": [{
                "id": "fixture-discovered", "model": "fixture-discovered", "hidden": False,
                "inputModalities": ["text"], "supportedReasoningEfforts": [
                    {"reasoningEffort": "medium"}, {"reasoningEffort": "high"}]
            }], "nextCursor": None})
        elif method in ("thread/start", "thread/resume"):
            expected = {"fixture-codex": "high", "fixture-discovered": "medium"}
            assert params["config"]["model_reasoning_effort"] == expected[params["model"]]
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
elif "--resume" in args:
    assert args[args.index("--model") + 1] == "sonnet"
    assert args[args.index("--resume") + 1] == "legacy-session"
    assert "--effort" not in args
    for line in sys.stdin:
        send(type="system", subtype="init", session_id="legacy-session", model="sonnet")
        send(type="result", subtype="success", result="resumed")
elif args[args.index("--model") + 1] == "claude-opus-5-6":
    # A generic opus request arrives as the exact standard ID, with the requested effort.
    assert "opus" not in args and args.count("--model") == 1
    assert args[args.index("--effort") + 1] == "high"
    assert args[args.index("--permission-mode") + 1] == "default"
    for line in sys.stdin:
        send(type="system", subtype="init", session_id="opus-session", model="claude-opus-5-6")
        send(type="result", subtype="success", result="done", usage={"input_tokens": 5})
else:
    assert args[args.index("--model") + 1] == "fixture-claude"
    assert args[args.index("--effort") + 1] == "medium"
    assert "--resume" not in args
    for line in sys.stdin:
        text = json.loads(line)["message"]["content"]
        assert text == "probe" or all(section in text for section in ("Task", "Decisions", "Files", "Tests", "Issues", "wire objective"))
        send(type="system", subtype="init", session_id="claude-session", model="fixture-claude")
        send(type="result", subtype="success", result="handoff accepted", usage={"input_tokens": 17})
