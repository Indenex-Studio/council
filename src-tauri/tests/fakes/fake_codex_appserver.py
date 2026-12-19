#!/usr/bin/env python3
"""A tiny stand-in for `codex app-server --listen stdio://`, for tests.

Each turn: says a few words, runs `echo hi` (completed), asks for approval to `touch /x`, waits for
the answer, reports it, and completes. `thread/resume` keeps the same thread id. A message containing
"steer-me" makes the turn wait for a turn/steer before finishing. `features list` and `mcp list`
print fixed answers.
"""
import json, sys
from pathlib import Path

if sys.argv[1:3] == ["features", "list"]:
    print("apps  stable  true\nshell_tool  stable  true"); sys.exit(0)
if sys.argv[1:3] == ["mcp", "list"]:
    print(json.dumps([{"name": "rea", "enabled": True}, {"name": "refuse_me", "enabled": True}, {"name": "off", "enabled": False}])); sys.exit(0)
if "-c" in sys.argv and any("mcp_servers.refuse_me.enabled" in a for a in sys.argv):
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
    elif meth in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": TID}}})
    elif meth == "turn/interrupt":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif meth == "turn/start":
        turn += 1; tid = f"turn-{turn}"
        text = m["params"]["input"][0]["text"]
        if "out-of-order" in text:
            note("turn/started", {"threadId": TID, "turn": {"id": "completed-old"}})
            note("turn/completed", {"threadId": TID, "turn": {"id": "completed-old", "status": "completed", "items": []}})
            note("turn/started", {"threadId": TID, "turn": {"id": "superseded-old"}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": tid}}})
        note("turn/started", {"threadId": TID, "turn": {"id": tid}})
        note("item/agentMessage/delta", {"delta": "Working on it. "})
        note("item/started", {"item": {"type": "commandExecution", "id": "c1", "command": "echo hi"}})
        note("item/completed", {"item": {"type": "commandExecution", "id": "c1", "command": "echo hi", "status": "completed", "aggregatedOutput": "hi\n", "exitCode": 0}})
        if "sensitive-local" in text:
            secret = "private-local-marker /outside/private"
            for key, status, code in [("bad-status", "failed", 0), ("bad-exit", "completed", 2), ("snake", "completed", 1)]:
                scope = {"threadId": TID, "turnId": tid}
                item = {"id": key, "type": "commandExecution", "command": "check --key private-argv-marker", "argv": ["check", "private-argv-marker"], "aggregatedOutput": secret}
                note("item/started", {**scope, "item": item})
                note("turn/updated", {**scope, "turn": {"items": [item]}})
                note("item/commandExecution/outputDelta", {**scope, "itemId": key, "delta": secret})
                if key == "snake":
                    item = {"id": key, "type": "command_execution", "aggregated_output": secret, "exit_code": code}
                else:
                    item["exitCode"] = code
                note("item/completed", {**scope, "item": {**item, "status": status}})
        if "steer-me" in text:
            while True:
                s = read()
                if s.get("method") == "turn/steer":
                    send({"jsonrpc": "2.0", "id": s["id"], "result": {"turnId": tid}})
                    note("item/completed", {"item": {"type": "agentMessage", "id": "m0", "text": "Got your steer: " + s["params"]["input"][0]["text"], "phase": "commentary"}})
                    break
                if s.get("method") == "turn/interrupt":
                    send({"jsonrpc": "2.0", "id": s["id"], "result": {}})
                    note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "interrupted", "items": [], "error": None}}); break
            else:
                pass
            if s.get("method") == "turn/interrupt": continue
        if "terminal-rpc-fixture" in text:
            scope = {"threadId": TID, "turnId": tid}
            def request_file(key, rpc):
                change = {"kind": {"type": "add"}, "path": "private-replay-path" if key == "different-item" else key, "diff": "terminal test"}
                note("item/started", {**scope, "item": {"type": "fileChange", "id": key, "status": "inProgress", "changes": [change]}})
                send({"jsonrpc": "2.0", "id": rpc, "method": "item/fileChange/requestApproval",
                      "params": {**scope, "itemId": key, "startedAtMs": 1770073200123}})
            if turn == 1:
                request_file("resolved", 42)
                note("serverRequest/resolved", {"threadId": TID, "requestId": 42})
                note("serverRequest/resolved", {"threadId": TID, "requestId": 42})
                note("serverRequest/resolved", {"threadId": TID, "requestId": 43})
                request_file("resolved", 42)
                request_file("never-open", 43)
            request_file("different-item", 42)
            note("serverRequest/resolved", {"threadId": "foreign", "requestId": "42"})
            request_file("legitimate", "42" if turn == 1 else "fresh")
            response = read()
            assert response["id"] == ("42" if turn == 1 else "fresh")
            assert response["result"]["decision"] == "decline"
            note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
            continue
        if "resolve-file-fixture" in text:
            scope = {"threadId": TID, "turnId": tid}
            for key, rpc in [("first", 42), ("second", "42")]:
                changes = [{"kind": {"type": "add"}, "path": key, "diff": "pending content"}]
                note("item/started", {**scope, "item": {"type": "fileChange", "id": key, "status": "inProgress", "changes": changes}})
                send({"jsonrpc": "2.0", "id": rpc, "method": "item/fileChange/requestApproval",
                      "params": {**scope, "itemId": key, "startedAtMs": 1770073200123}})
            note("serverRequest/resolved", {"threadId": "another-thread", "requestId": "42"})
            note("serverRequest/resolved", {"threadId": TID, "requestId": 42})
            for rpc in ["42", None]:
                steer = read()
                assert steer.get("method") == "turn/steer", "unexpected reply after resolution"
                send({"jsonrpc": "2.0", "id": steer["id"], "result": {"turnId": tid}})
                if rpc is not None:
                    note("serverRequest/resolved", {"threadId": TID, "requestId": rpc})
            note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
            continue
        if "permissions-fixture" in text:
            params = {"threadId": TID, "turnId": tid, "itemId": "permissions",
                      "permissions": {"network": {"enabled": True}, "fileSystem": {"write": ["/private-permission"]}}}
            req = {"jsonrpc": "2.0", "id": "permission-id", "method": "item/permissions/requestApproval", "params": params}
            send(req)
            response = read()
            assert response["id"] == req["id"] and response["result"] == {"permissions": {}, "scope": "turn"}
            send(req)
            note("item/completed", {"item": {"type": "agentMessage", "id": "ack", "text": "Permission refusal received"}})
            assert read().get("method") == "turn/steer"
            note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
            continue
        if "probe-approval-fixture" in text:
            params = {"threadId": TID, "turnId": tid, "itemId": "cmd"}
            for mode, cmd in [("blank", "  "), ("outside", "touch /tmp/council-real-probe"),
                              ("network", "curl https://github.com")]:
                if mode in text:
                    params["command"] = cmd
            send({"jsonrpc": "2.0", "id": "probe", "method": "item/commandExecution/requestApproval", "params": params})
            response = read()
            assert response["id"] == "probe" and response["result"] == {"decision": "decline"}
            note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
            continue
        if "private-approval" in text:
            scope = {"threadId": TID, "turnId": tid, "itemId": "cmd"}
            cmd = "cargo test confidential-argv"
            item = {"id": "cmd", "type": "commandExecution", "command": cmd}
            note("item/started", {"item": item})
            req = {"jsonrpc": "2.0", "id": 900 + turn, "method": "item/commandExecution/requestApproval",
                   "params": {**scope, "command": cmd, "reason": "confidential-reason"}}
            send(req)
            if "withdraw" in text:
                assert read().get("method") == "turn/steer"
                note("serverRequest/resolved", {**scope, "requestId": req["id"]})
                send(req)
                note("item/completed", {"item": {"type": "agentMessage", "id": "barrier", "text": "Withdrawn"}})
                assert read().get("method") == "turn/steer"
            else:
                reply = read()
                assert reply["id"] == req["id"] and reply["result"]["decision"] == "accept"
            note("item/completed", {"item": {**item, "status": "failed", "exitCode": 1, "aggregatedOutput": "confidential-result"}})
            note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": [item]}})
            continue
        if "file-approval-fixture" in text:
            scope = {"threadId": TID, "turnId": tid}
            path = "docs/test.md" if "late-swap" in text else "test.md"
            if "escape-fixture" in text: path = "../outside.md"
            editing = "managed-edit" in text
            changes = [{"kind": {"type": "update" if editing else "add"}, "path": path,
                        "pathUri": (Path.cwd() / path).as_uri(),
                        "diff": "@@ -1 +1,2 @@\n-Expected contents\n+# Revised\n+Body\n" if editing else "Expected contents\n"}]
            if "probe-hello" in text:
                changes = [{"kind": {"type": "add"}, "path": "hello.txt", "diff": "hi\n"}]
            note("item/started", {**scope, "item": {"type": "fileChange", "id": "c2", "status": "inProgress", "changes": changes}})
            request = {"jsonrpc": "2.0", "id": 900 + turn, "method": "item/fileChange/requestApproval",
                       "params": {**scope, "itemId": "c2", "reason": "Misleading other.txt", "grantRoot": None, "startedAtMs": 1770073200123}}
            if "inflight-" in text:
                # A reply cannot fit until we start draining stdin. Observe its
                # first byte, then invalidate the item before accepting the rest.
                import os, fcntl
                capacity = fcntl.fcntl(0, fcntl.F_GETPIPE_SZ)
                request["id"] = "blocked-" + "x" * (capacity + 65536)
                send(request)
                first = os.read(0, 1)
                assert first == b"{"
                if "inflight-withdraw" in text:
                    note("serverRequest/resolved", {**scope, "requestId": request["id"]})
                else:
                    note("item/fileChange/patchUpdated", {**scope, "itemId": "c2", "changes": [
                        {"kind": {"type": "add"}, "path": "../private", "diff": "replacement-private"}]})
                response = json.loads(first.decode() + sys.stdin.readline())
                assert response["id"] == request["id"] and response["result"] == {"decision": "decline"}
                # Even a matching late completion and replay must not revive it.
                note("item/completed", {**scope, "item": {"type": "fileChange", "id": "c2",
                    "status": "declined", "changes": changes}})
                send(request)
                note("item/completed", {"item": {"type": "agentMessage", "id": "ack", "text": "Blocked decline consumed"}})
                assert read().get("method") == "turn/steer"
                note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
                continue
            if "broken-pipe" in text:
                import os, time
                os.close(0)
                send(request)
                time.sleep(8)  # keep stdout open until Council observes EPIPE
                sys.exit(1)
            send(request)
            if "abort-expiry" in text:
                assert read().get("method") == "turn/steer"
                note("serverRequest/resolved", {**scope, "requestId": request["id"]})
                send(request)
                note("item/completed", {"item": {"type": "agentMessage", "id": "ack", "text": "Resolution replayed"}})
                assert read().get("method") == "turn/steer"
                send(request)
                note("item/completed", {"item": {"type": "agentMessage", "id": "again", "text": "Worker still running"}})
                assert read().get("method") == "turn/steer"
                note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
                continue
            if "abort-insert" in text:
                response = read()
                assert response["id"] == request["id"] and response["result"] == {"decision": "decline"}
                note("item/completed", {"item": {"type": "agentMessage", "id": "ack", "text": "Insert refusal received"}})
                assert read().get("method") == "turn/steer"
                send(request)
                note("item/completed", {"item": {"type": "agentMessage", "id": "replay", "text": "Replay sent"}})
                assert read().get("method") == "turn/steer"
                note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
                continue
            if "out-of-order" in text:
                assert read().get("method") == "turn/steer"
                note("turn/completed", {"threadId": TID, "turn": {"id": "completed-first", "status": "completed", "items": []}})
                for old in ["completed-old", "superseded-old", "completed-first"]:
                    note("turn/started", {"threadId": TID, "turn": {"id": old}})
                    note("turn/completed", {"threadId": TID, "turn": {"id": old, "status": "failed", "items": []}})
                note("item/completed", {"item": {"type": "agentMessage", "id": "ordered", "text": "Delayed starts sent"}})
            if "scope-fixture" in text:
                assert read().get("method") == "turn/steer"
                for thread, turn_id in [("foreign", tid), (TID, "older"), (TID, None), (None, tid)]:
                    note("turn/completed", {"threadId": thread, "turn": {"id": turn_id, "status": "completed", "items": []}})
                note("turn/started", {"threadId": "foreign", "turn": {"id": "foreign"}})
                note("item/completed", {**scope, "turnId": "older", "item": {"id": "c2", "type": "fileChange"}})
                note("item/fileChange/patchUpdated", {**scope, "itemId": "unrelated", "changes": []})
                note("item/completed", {"item": {"type": "agentMessage", "id": "marker", "text": "Scope checks sent"}})
                assert read().get("method") == "turn/steer"
                if "patch-replaced" in text:
                    note("item/fileChange/patchUpdated", {**scope, "itemId": "c2", "changes": [
                        {"kind": {"type": "add"}, "path": "../private", "diff": "replacement-secret"}]})
                    response = read()
                    assert response["id"] == request["id"] and response["result"] == {"decision": "decline"}
                    send(request)
                    note("item/fileChange/patchUpdated", {**scope, "itemId": "c2", "changes": []})
                    note("item/completed", {"item": {"type": "agentMessage", "id": "ack", "text": "Replacement replay sent"}})
                    assert read().get("method") == "turn/steer"  # no second reply
                    note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
                elif "item-complete" in text:
                    note("item/completed", {**scope, "item": {"type": "fileChange", "id": "c2", "status": "completed", "changes": changes}})
                elif "new-turn" in text:
                    note("turn/started", {"threadId": TID, "turn": {"id": "next"}})
                else:
                    note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": []}})
                continue
            if "duplicate-id" in text or "unexpected-eof" in text:
                assert read().get("method") == "turn/steer"
                if "duplicate-id" in text:
                    send(request)
                sys.exit(1)
        else:
            note("item/started", {"item": {"type": "commandExecution", "id": "c2", "command": "touch /x"}})
            send({"jsonrpc": "2.0", "id": 900 + turn, "method": "item/commandExecution/requestApproval", "params": {"command": "touch /x", "reason": "Outside the workspace"}})
        while True:
            a = read()
            if a.get("id") == 900 + turn and "result" in a: break
        decision = a["result"]["decision"]
        if "file-approval-fixture" in text:
            assert decision == "decline", "Council must never authorize a second provider write"
            if "no-confirmation" not in text:
                terminal = {**scope, "item": {"type": "fileChange", "id": "c2", "status": "declined", "changes": changes}}
                if "mismatch-confirmation" in text:
                    terminal["item"]["changes"] = []
                if "foreign-confirmation" in text:
                    terminal["turnId"] = "different"
                if "withdraw-confirmation" in text:
                    note("serverRequest/resolved", {**scope, "requestId": request["id"]})
                note("item/completed", terminal)
            if "managed-" in text:
                send(request)
        if "db-failure" in text:
            # Hold the turn open. A replayed approval response must never
            # arrive before the test releases this barrier with a steer.
            send(request)  # replay the same RPC after delivery
            note("item/completed", {"item": {"type": "agentMessage", "id": "first-response", "text": "Received " + decision}})
            steer = read()
            assert steer.get("method") == "turn/steer", "approval response replayed"
            send({"jsonrpc": "2.0", "id": steer["id"], "result": {"turnId": tid}})
        status = "completed" if decision == "accept" else "declined"
        note("item/completed", {"item": {"type": "commandExecution", "id": "c2", "command": "touch /x", "status": status, "aggregatedOutput": "", "exitCode": 0 if decision == "accept" else None}})
        note("turn/plan/updated", {"plan": [{"step": "Say hi", "status": "completed"}, {"step": "Touch /x", "status": "completed" if decision == "accept" else "pending"}]})
        reply = f"Done (turn {turn}, approval {decision})."
        note("item/completed", {"item": {"type": "agentMessage", "id": f"m{turn}", "text": reply, "phase": "final_answer"}})
        note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed", "items": [{"type": "agentMessage", "text": reply}], "error": None}})
