#!/usr/bin/env python3
"""A tiny stand-in for `codex app-server --listen stdio://`, for tests.

Each turn: says a few words, runs `echo hi` (completed), asks for approval to `touch /x`, waits for
the answer, reports it, and completes. `thread/resume` keeps the same thread id. A message containing
"steer-me" makes the turn wait for a turn/steer before finishing. `features list` and `mcp list`
return account-specific fixture inventories.
"""
import json, os, sys

account = os.path.basename(os.environ.get("CODEX_HOME", ""))
if account == "fixture-denied" and sys.argv[1] in ("features", "mcp"):
    sys.exit(1)

if sys.argv[1:3] == ["features", "list"]:
    if account == "fixture-second":
        print("plugins  stable  true"); sys.exit(0)
    print("apps  stable  true\nshell_tool  stable  true"); sys.exit(0)
if sys.argv[1:3] == ["mcp", "list"]:
    if account == "fixture-second":
        print(json.dumps([{"name": "second", "enabled": True}])); sys.exit(0)
    print(json.dumps([{"name": "rea", "enabled": True}, {"name": "refuse_me", "enabled": True}, {"name": "off", "enabled": False}])); sys.exit(0)
if account == "fixture-refused":
    with open("startup-attempts", "a") as attempts:
        attempts.write("restricted\n" if "mcp_servers.refuse_me.enabled=false" in sys.argv else "weakened\n")
if account == "fixture-refused" and any("mcp_servers.refuse_me.enabled" in a for a in sys.argv):
    sys.stderr.write("Error: invalid transport\nin `mcp_servers.refuse_me`\n"); sys.exit(1)

def send(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def note(m, p): send({"jsonrpc": "2.0", "method": m, "params": p})
TID = "thread-fake-1"
turn = 0

def read():
    line = sys.stdin.readline()
    if not line: sys.exit(0)
    return json.loads(line)

while True:
    m = read()
    meth, mid = m.get("method"), m.get("id")
    if meth == "initialize": send({"jsonrpc": "2.0", "id": mid, "result": {"userAgent": "fake"}})
    elif meth == "config/read":
        disabled = 'web_search="disabled"' in sys.argv and account != "fixture-unverified"
        send({"id": mid, "result": {"config": {"web_search": "disabled" if disabled else "live"}}})
    elif meth in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": TID}}})
    elif meth == "turn/interrupt":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif meth == "turn/start":
        turn += 1; tid = f"turn-{turn}"
        text = m["params"]["input"][0]["text"]
        send({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": tid}}})
        note("turn/started", {"turn": {"id": tid}})
        note("item/agentMessage/delta", {"delta": "Working on it. "})
        note("item/started", {"item": {"type": "commandExecution", "id": "c1", "command": "echo hi"}})
        note("item/completed", {"item": {"type": "commandExecution", "id": "c1", "command": "echo hi", "status": "completed", "aggregatedOutput": "hi\n", "exitCode": 0}})
        if "steer-me" in text:
            while True:
                s = read()
                if s.get("method") == "turn/steer":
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
