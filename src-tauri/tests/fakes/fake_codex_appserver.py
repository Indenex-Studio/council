#!/usr/bin/env python3
"""A tiny stand-in for `codex app-server --listen stdio://`, for tests.

Each turn: says a few words, runs `echo hi` (completed), asks for approval to `touch /x`, waits for
the answer, reports it, and completes. `thread/resume` keeps the same thread id. A message containing
"lose-me" makes the turn fail on a lost stream, "steer-me" makes it wait for a turn/steer before finishing. `features list` and `mcp list`
print fixed answers. Like Codex, it refuses `permissions` without the experimental API, and a turn must
run with Council's own profile although the chat rests on a built-in one (`thread/settings/update`).
"""
import json, sys

if sys.argv[1:3] == ["features", "list"]:
    print("apps  stable  true\nshell_tool  stable  true"); sys.exit(0)
if sys.argv[1:3] == ["mcp", "list"]:
    print(json.dumps([{"name": "rea", "enabled": True}, {"name": "refuse_me", "enabled": "apps" not in sys.argv}, {"name": "off", "enabled": False}])); sys.exit(0)
if "apps" in sys.argv and "-c" in sys.argv and any("mcp_servers.refuse_me.enabled" in a for a in sys.argv):
    sys.stderr.write("Error: invalid transport\nin `mcp_servers.refuse_me`\n"); sys.exit(1)

def send(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def note(m, p): send({"jsonrpc": "2.0", "method": m, "params": p})
TID = "thread-fake-1"
turn = 0
profile, experimental = None, False

def read():
    """The next message, after taking care of settings updates, which can come at any time."""
    global profile
    while True:
        line = sys.stdin.readline()
        if not line: sys.exit(0)
        m = json.loads(line)
        if m.get("method") != "thread/settings/update": return m
        assert experimental and m["params"]["threadId"] == TID
        profile = m["params"]["permissions"]
        assert profile in (":workspace", ":read-only", "council"), profile
        send({"jsonrpc": "2.0", "id": m["id"], "result": {}})

while True:
    m = read()
    meth, mid = m.get("method"), m.get("id")
    if meth == "initialize":
        experimental = m["params"].get("capabilities", {}).get("experimentalApi", False)
        send({"jsonrpc": "2.0", "id": mid, "result": {"userAgent": "fake"}})
    elif meth == "account/rateLimits/read":
        send({"id": mid, "result": {"rateLimits": {"primary": {"usedPercent": 15, "windowDurationMins": 300, "resetsAt": 42}}}})
    elif meth == "model/list":
        send({"id": mid, "result": {"data": [{"model": "fixture-model", "id": "fixture-model", "displayName": "Fake", "hidden": False, "isDefault": True, "inputModalities": ["text", "image"], "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]}], "nextCursor": None}})
    elif meth in ("thread/start", "thread/resume"):
        profile = m["params"]["config"]["default_permissions"]
        send({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": TID}}})
    elif meth == "turn/interrupt":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif meth == "turn/start":
        turn += 1; tid = f"turn-{turn}"
        profile = m["params"].get("permissions", profile)
        assert profile == "council", f"a turn started with {profile}"
        text = m["params"]["input"][0]["text"]
        send({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": tid}}})
        note("turn/started", {"turn": {"id": tid}})
        if "lose-me" in text:
            note("turn/completed", {"turn": {"id": tid, "status": "failed", "items": [], "error": {"message": "stream disconnected before completion"}}})
            continue
        note("item/agentMessage/delta", {"delta": "Working on it. "})
        note("item/started", {"item": {"type": "commandExecution", "id": "c1", "command": "echo hi"}})
        note("item/completed", {"item": {"type": "commandExecution", "id": "c1", "command": "echo hi", "status": "completed", "aggregatedOutput": "hi\n", "exitCode": 0}})
        if "steer-me" in text:
            while True:
                s = read()
                if s.get("method") == "turn/steer":
                    if s["params"]["input"][0]["text"] == "use tabs":
                        assert s["params"]["input"][1] == {"type": "image", "url": "data:image/gif;base64,R0lGODlhMQ=="}
                    send({"jsonrpc": "2.0", "id": s["id"], "result": {"turnId": tid}})
                    note("item/completed", {"item": {"type": "agentMessage", "id": "m0", "text": "Got your steer: " + s["params"]["input"][0]["text"], "phase": "commentary"}})
                    break
                if s.get("method") == "turn/interrupt":
                    send({"jsonrpc": "2.0", "id": s["id"], "result": {}})
                    note("turn/completed", {"turn": {"id": tid, "status": "interrupted", "items": [], "error": None}}); break
            else:
                pass
            if s.get("method") == "turn/interrupt": continue
        note("item/started", {"item": {"type": "commandExecution", "id": "c2", "command": "touch /x"}})
        send({"jsonrpc": "2.0", "id": 900 + turn, "method": "item/commandExecution/requestApproval", "params": {"command": "touch /x", "reason": "Outside the workspace"}})
        while True:
            a = read()
            if a.get("id") == 900 + turn and "result" in a: break
        decision = a["result"]["decision"]
        status = "completed" if decision == "accept" else "declined"
        note("item/completed", {"item": {"type": "commandExecution", "id": "c2", "command": "touch /x", "status": status, "aggregatedOutput": "", "exitCode": 0 if decision == "accept" else None}})
        note("turn/plan/updated", {"plan": [{"step": "Say hi", "status": "completed"}, {"step": "Touch /x", "status": "completed" if decision == "accept" else "pending"}]})
        reply = f"Done (turn {turn}, approval {decision})."
        note("item/completed", {"item": {"type": "agentMessage", "id": f"m{turn}", "text": reply, "phase": "final_answer"}})
        note("turn/completed", {"turn": {"id": tid, "status": "completed", "items": [{"type": "agentMessage", "text": reply}], "error": None}})
