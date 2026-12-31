#!/usr/bin/env python3
"""A stand-in for `codex app-server` in the coordinator's seat of a busy project (tests/busy.rs).

Every message goes to $FAKE_BUSY/heard, one JSON string per line. A message with "list the workers" makes it call
`list_workers` through the real `council mcp` helper, as Codex does. Like Codex, it can end its turn while that call
still runs, and reports the call's result afterwards: when the answer takes longer than $FAKE_BUSY/patience, and at
once for a message that also says "and end your turn". Each answered call adds a line to $FAKE_BUSY/lists: how long it took,
whether its turn had ended by then, and what it said.
"""
import json
import os
import pathlib
import queue
import subprocess
import sys
import threading
import time
import tomllib

args, root = sys.argv[1:], pathlib.Path(os.environ["FAKE_BUSY"])
if args[-2:] == ["features", "list"]:
    sys.exit(print("shell_tool  stable  true"))
if "mcp" in args and "list" in args:
    sys.exit(print("[]"))

inbox, turn, writing = queue.Queue(), 0, threading.Lock()


def add(name, value):
    with (root / name).open("a") as f:
        print(json.dumps(value), file=f)


def send(**fields):
    with writing:
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


def list_workers():
    """One call through the helper that Council put in Codex's configuration."""
    given = tomllib.loads("\n".join(a for a in args if a.startswith("mcp_servers.council.")))["mcp_servers"]["council"]
    helper = subprocess.Popen([given["command"], *given["args"]], env={**os.environ, **given["env"]}, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    ask = [("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "busy", "version": "0"}}),
           ("tools/call", {"name": "list_workers", "arguments": {}})]
    for n, (method, params) in enumerate(ask):
        print(json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params}), file=helper.stdin, flush=True)
        answer = json.loads(helper.stdout.readline())
    helper.stdin.close()
    helper.wait()
    return answer["result"]


def look(tid, cut_short):
    call = {"type": "mcpToolCall", "id": f"list-{tid}", "server": "council", "tool": "list_workers"}
    send(method="item/started", params={"threadId": "busy", "turnId": tid, "item": {**call, "status": "inProgress"}})
    began, got, ended = time.monotonic(), [], threading.Event()

    def work():
        got.append(list_workers())
        seconds = time.monotonic() - began
        if cut_short:
            ended.wait()
        late = ended.is_set()
        send(method="item/completed", params={"threadId": "busy", "turnId": tid, "item": {**call, "status": "completed"}})
        add("lists", {"seconds": seconds, "late": late, "said": got[0]["content"][0]["text"], "failed": got[0].get("isError", False)})

    worker = threading.Thread(target=work)
    worker.start()
    worker.join(0 if cut_short else float((root / "patience").read_text()))
    return ended


def read():
    for line in sys.stdin:
        inbox.put(json.loads(line))
    os._exit(0)


threading.Thread(target=read, daemon=True).start()
while True:
    m = inbox.get()
    method, mid = m.get("method"), m.get("id")
    if method == "turn/start":
        turn += 1
        tid = f"turn-{turn}"
        text = m["params"]["input"][0]["text"]
        send(id=mid, result={"turn": {"id": tid}})
        send(method="turn/started", params={"threadId": "busy", "turn": {"id": tid}})
        add("heard", text)
        ended = look(tid, "and end your turn" in text) if "list the workers" in text else None
        send(method="item/completed", params={"threadId": "busy", "turnId": tid, "item": {"type": "agentMessage", "id": f"m-{tid}", "text": "Noted.", "phase": "final_answer"}})
        send(method="turn/completed", params={"threadId": "busy", "turn": {"id": tid, "status": "completed", "items": [{"type": "agentMessage", "text": "Noted."}], "error": None}})
        if ended:
            ended.set()
    elif method in ("thread/start", "thread/resume"):
        send(id=mid, result={"thread": {"id": "busy"}})
    elif method == "model/list":
        send(id=mid, result={"data": [{"model": "fixture-model", "id": "fixture-model", "displayName": "Fake", "hidden": False, "isDefault": True, "inputModalities": ["text"], "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]}], "nextCursor": None})
    elif method == "account/rateLimits/read":
        send(id=mid, result={"rateLimits": {"primary": {"usedPercent": 15, "windowDurationMins": 300, "resetsAt": 42}}})
    elif method and mid is not None:
        send(id=mid, result={"userAgent": "fake"} if method == "initialize" else {})
