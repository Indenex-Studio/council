#!/usr/bin/env python3
"""A tiny stand-in for `codex app-server --listen stdio://`, for tests.

Each turn: says a few words, runs `echo hi` (completed), asks for approval to `touch /x`, waits for
the answer, reports it, and completes. `thread/resume` keeps the same thread id. A message containing
"steer-me" makes the turn wait for a turn/steer before finishing. `features list` and `mcp list`
print fixed answers.
"""
import json, os, sys
from pathlib import Path

# Fixture controls live in the isolated worktree, never in an account directory.
control = Path("discovery-mode")
mode = control.read_text().strip() if control.is_file() else "normal"
account = Path(os.environ["CODEX_HOME"]).name if "CODEX_HOME" in os.environ else "default"
def fork_descendant(close_pipes):
    import time
    import signal
    leader = os.getpid()
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    if not os.fork():
        signal.alarm(15)
        if close_pipes:
            for fd in (0, 1, 2):
                os.close(fd)
        Path("tree").write_text(f"{leader} {os.getpid()} {os.getpgrp()} ready")
        if mode.startswith("session-exit-queued-") and os.read(0, 1):
            Path("unexpected-write").touch()
        signal.pause()
        os._exit(1)
    while not Path("tree").exists():
        time.sleep(.001)

if mode in ("probe-closed", "probe-held") and sys.argv[1:] == ["features", "list"]:
    fork_descendant(mode == "probe-closed")
if mode.startswith("probe-tree-"):
    import signal
    fork_descendant(False)
    # Both processes stay alive until cancellation or the discovery deadline.
    signal.pause()
if mode.startswith("block-probe-"):
    import signal
    phase = {"features": 1, "mcp": 2}.get(sys.argv[1])
    if phase is None:
        Path("unexpected-launch").touch()
    else:
        if "--disable" in sys.argv:
            phase += 2
        with Path("probes").open("a") as log:
            print(phase, file=log)
        if mode == f"block-probe-{phase}":
            signal.pause()
if sys.argv[1:3] == ["features", "list"]:
    if mode == "feature-error":
        sys.exit(1)
    if mode == "feature-invalid":
        print("not a feature")
        sys.exit(0)
    checking = len(sys.argv) > 3
    disabled = {value for flag, value in zip(sys.argv, sys.argv[1:]) if flag == "--disable"}
    if checking and mode == "feature-verify-error":
        sys.exit(1)
    if checking and mode == "feature-ignored":
        disabled.discard("apps")
    print("shell_tool stable true")
    if checking and mode == "feature-contradictory":
        print("apps stable true false")
    elif not checking or mode != "feature-missing":
        print("apps stable", "false" if "apps" in disabled else "true")
    if account == "second":
        print("hooks under development", "false" if "hooks" in disabled else "true")
    if checking and mode == "feature-duplicate":
        print("apps stable false")
    if checking and mode == "feature-drift":
        print("computer_use experimental true")
    if checking and mode == "feature-bad-value":
        print("hooks stable unknown")
    sys.exit(0)
if sys.argv[1:4] == ["mcp", "list", "--json"]:
    checking = len(sys.argv) > 4
    if checking and mode.startswith("startup-fail-"):
        import time
        Path("barrier").write_text("ready")
        while not Path("release").exists():
            time.sleep(.005)
        if mode == "startup-fail-discovery":
            sys.exit(1)
    if mode == "discovery-error" or (checking and mode == "override-error"):
        sys.stderr.write("private fixture detail")
        sys.exit(1)
    invalid = {"invalid": "private fixture detail", "missing": '[{"name":"firefox"}]',
               "unsafe": '[{"enabled":true,"name":"bad.name"}]',
               "duplicate": '[{"enabled":false,"name":"x"},{"enabled":true,"name":"x"}]'}
    if mode in invalid:
        print(invalid[mode])
        sys.exit(0)
    names = ["rea", "other"]
    if mode == "accounts":
        names = {"default": ["default-tool"], "first": ["first-tool"],
                 "second": ["claude-in-firefox", "second-tool"]}[account]
    elif mode != "normal":
        names = ["claude-in-firefox", "other"]
    if mode == "drift" and checking:
        names.append("firefox-bridge")
    disabled = [] if mode == "override-ignored" else sys.argv[4:]
    print(json.dumps([{"name": name, "enabled": f"mcp_servers.{name}.enabled=false" not in disabled}
                      for name in names] + [{"name": "off", "enabled": False}]))
    sys.exit(0)

if mode.startswith("worker-tree-"):
    fork_descendant(True)
    mode = mode.removeprefix("worker-tree-")

if mode.startswith("refuse-"):
    with Path("attempts").open("a") as attempts:
        print("protected" if "mcp_servers.claude-in-firefox.enabled=false" in sys.argv else "unprotected", file=attempts)
    name = mode.removeprefix("refuse-")
    sys.stderr.write(f"Error: invalid transport\nin `mcp_servers.{name}`\n")
    if name == "still-running":
        sys.stdin.read()
    sys.exit(1)

drain_on_stop = mode in ("session-blocked", "session-ready")
if drain_on_stop:
    # Drain buffered requests to EOF, so a fast Stop cannot hide a dispatched turn.
    import signal
    signal.signal(signal.SIGTERM, signal.SIG_IGN)

def send(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
def note(m, p): send({"jsonrpc": "2.0", "method": m, "params": p})

def close_output():
    os.close(1)
    Path("closed").touch()
    # Keep stdin open to detect any replay after EOF.
    Path("after-eof").write_text(sys.stdin.read())
    os._exit(0)

def hold_completion():
    import time
    send({"id": 890, "method": "fixture/barrier", "params": {}})
    assert read()["id"] == 890
    Path("barrier").write_text("ready")
    while not Path("finish").exists():
        time.sleep(.005)

def block_input():
    # Prove a partial write is in the pipe without consuming any of it.
    import array, fcntl, signal, termios, time
    signal.alarm(12)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    capacity = fcntl.fcntl(0, fcntl.F_GETPIPE_SZ)
    unread = array.array("i", [0])
    while unread[0] < capacity:
        fcntl.ioctl(0, termios.FIONREAD, unread)
        time.sleep(.001)
    if mode.startswith("session-partial-exit-"):
        # Fork only after the pipe fills. Neither process drains stdin.
        fork_descendant(False)
        Path("full").write_text(f"{os.getpid()} ready")
        while not Path("release").exists():
            time.sleep(.001)
        os._exit(0)
    Path("full").write_text(f"{os.getpid()} ready")
    if mode == "claude-block-eof":
        while not Path("release").exists():
            time.sleep(.001)
        # Keep stdin full and the launcher alive. Only stdout changes.
        os.close(1)
    signal.pause()

TID = "thread-fake-1"
turn = 0

def read():
    line = sys.stdin.readline()
    if not line:
        if drain_on_stop:
            with Path("requests").open("a") as f:
                print("drained", file=f)
        sys.exit(0)
    return json.loads(line)

if mode in ("claude-block-eof", "claude-block-interrupt"):
    with Path("launches").open("a") as log:
        print(os.getpid(), file=log)
    block_input()

def claude_result():
    send({"type": "result", "subtype": "success", "is_error": False,
          "result": "fixture complete", "permission_denials": []})

if mode == "claude-rejected-live":
    import signal, time
    signal.alarm(10)
    assert read()["type"] == "user"
    with Path("launches").open("a") as log:
        print(os.getpid(), file=log)
    while not Path("release").exists():
        time.sleep(.002)
    send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected"}})
    # Keep stdout open even after Council closes stdin. Record any replay.
    Path("tail").write_text(sys.stdin.read())
    signal.pause()

if mode == "claude-private-scratch":
    import signal, time
    signal.alarm(10)
    label = read()["message"]["content"]
    tmp = Path("/var/tmp")
    assert all(os.environ[key] == str(tmp) for key in ("TMPDIR", "TMP", "TEMP"))
    assert tmp.stat().st_mode & 0o7777 == 0o700
    assert tmp.stat().st_uid == os.getuid()
    assert any(line.split()[4] == str(tmp) and " - tmpfs " in line
               for line in Path("/proc/self/mountinfo").read_text().splitlines())
    assert not any(tmp.iterdir())
    (tmp / "sentinel").write_text(label)
    Path(label).write_text("ready")
    while not Path("release-" + label).exists():
        time.sleep(.002)
    assert (tmp / "sentinel").read_text() == label
    claude_result()
    sys.stdin.read()
    sys.exit(0)

if mode.startswith("claude-results-"):
    import signal, time
    signal.alarm(12)
    variant = mode.removeprefix("claude-results-")

    def prompt():
        frame = read()
        assert frame["type"] == "user"
        with Path("dispatch").open("a") as log:
            print(frame["message"]["content"], file=log)

    def release(index):
        while not Path(f"release-{index}").exists():
            time.sleep(.002)

    limit = {"type": "result", "subtype": "success", "is_error": True,
             "api_error_status": 429, "result": "Usage limit", "permission_denials": []}

    prompt()
    # A control exchange is a FIFO barrier. Even with follow-ups already
    # queued the next input must be a denial, never another user frame.
    send({"type": "control_request", "request_id": "gate", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "touch x"}}})
    reply = read()
    assert reply["response"]["request_id"] == "gate"
    assert reply["response"]["response"]["behavior"] == "deny"
    Path("barrier").write_text("denied")
    if variant == "interrupt":
        assert read()["request"]["subtype"] == "interrupt"
        send({"type": "result", "subtype": "error_during_execution",
              "is_error": True, "result": "interrupted", "permission_denials": []})
    else:
        release(1)
        if variant == "burst":
            # Both frames available in the same pipe read, before dispatch.
            success = {"type": "result", "subtype": "success", "is_error": False}
            os.write(1, (json.dumps(success) + "\n" + json.dumps(limit) + "\n").encode())
        else:
            claude_result()
        if variant in ("all", "first", "limit"):
            prompt()
            release(2)
            if variant == "first":
                close_output()
            if variant == "limit":
                send(limit)
            else:
                claude_result()
                prompt()
                release(3)
                claude_result()
    Path("tail").write_text(sys.stdin.read())
    sys.exit(0)

if mode == "claude-eof":
    # Use the same isolated pipe fixture with Claude's stream-json protocol.
    assert read()["type"] == "user"
    send({"type": "stream_event", "event": {"type": "content_block_delta",
          "delta": {"type": "text_delta", "text": "last Claude frame"}}})
    claude_result()
    close_output()

if mode == "held-cloud-output":
    assert sys.argv[1] == "exec"
    fork_descendant(False)
    send({"type": "item.completed", "item": {"type": "agent_message", "text": "final fixture output"}})
    send({"type": "turn.completed"})
    os._exit(0)

while True:
    m = read()
    meth, mid = m.get("method"), m.get("id")
    if mode.startswith("session-"):
        with Path("requests").open("a") as f:
            print(meth, file=f)
    if (mode, meth) in (("session-eof-init", "initialize"),
                        ("session-eof-verify", "mcpServerStatus/list")):
        import time
        while not Path("release").exists():
            time.sleep(.005)
        os._exit(0)
    if meth == "initialize" and mode == "session-init-error":
        send({"id": mid, "error": {"message": "invalid transport"}})
    elif meth == "initialize": send({"jsonrpc": "2.0", "id": mid, "result": {"userAgent": "fake"}})
    elif meth == "thread/resume" and mode == "session-resume-error":
        send({"id": mid, "error": {"message": "invalid transport in mcp_servers.other"}})
    elif meth == "mcpServerStatus/list":
        if mode == "session-blocked":
            # Withhold the response forever. Continue recording any unexpected input.
            continue
        names = {"session-reserved": "firefox", "session-disabled": "other",
                 "session-drift": "new-server"}
        rows = [{"name": names[mode]}] if mode in names else []
        if mode != "session-no-council" and any(a.startswith("mcp_servers.council.command=") for a in sys.argv):
            rows.append({"name": "council"})
        result = {"data": rows}
        if mode == "session-pagination":
            result["nextCursor"] = "more"
        if mode == "session-invalid":
            result = {}
        send({"jsonrpc": "2.0", "id": mid, "result": result})
        if mode in ("session-block-start", "session-partial-exit-start"):
            block_input()
    elif meth in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": TID}}})
    elif mode in ("session-block-steer", "session-partial-exit-steer") and meth == "turn/start":
        send({"id": mid, "result": {"turn": {"id": "busy"}}})
        block_input()
    elif mode.startswith("session-exit-queued-") and meth == "turn/start":
        import time
        fork_descendant(False)
        while not Path("release").exists():
            time.sleep(.001)
        frames = [{"id": mid, "result": {"turn": {"id": "first"}}},
                  {"method": "item/agentMessage/delta", "params": {"delta": "exit barrier"}}]
        if mode == "session-exit-queued-start":
            frames.append({"method": "turn/completed", "params": {
                "threadId": TID, "turn": {"id": "first", "status": "completed"}}})
        os.write(1, "".join(json.dumps(v) + "\n" for v in frames).encode())
        while not Path("exit-now").exists():
            time.sleep(.001)
        os._exit(0)
    elif mode == "session-held-output" and meth == "turn/start":
        fork_descendant(False)
        send({"id": mid, "result": {"turn": {"id": "final"}}})
        note("item/completed", {"item": {"id": "message", "type": "agentMessage",
                                         "text": "final fixture output", "phase": "final_answer"}})
        note("turn/completed", {"threadId": TID, "turn": {"id": "final", "status": "completed"}})
        os._exit(0)
    elif mode.startswith("session-queue-") and meth in ("turn/start", "turn/steer"):
        import time
        case = mode.removeprefix("session-queue-")
        text = m["params"]["input"][0]["text"]
        with Path("dispatch").open("a") as f:
            print(meth, text, file=f)
        if meth == "turn/start":
            turn += 1
            tid = f"turn-{turn}"
            reply = {"id": mid, "result": {"turn": {"id": tid}}}
            done = {"method": "turn/completed", "params": {
                "threadId": TID, "turn": {"id": tid, "status": "completed"}}}
            if turn == 1:
                while not Path("release").exists():
                    time.sleep(.005)
                if case not in ("immediate", "eof", "hold-next"):
                    send(reply)
                    continue
            if case == "hold-next" and turn == 2:
                send(reply)
                hold_completion()
                send(done)
                continue
            # One atomic pipe write. Both frames are ready at dispatch time.
            os.write(1, (json.dumps(reply) + "\n" + json.dumps(done) + "\n").encode())
            if case == "eof":
                close_output()
        else:
            assert turn == 1 and text == "second"
            refusal = {"id": mid, "error": {"code": -32600, "message": "no active turn"}}
            accepted = {"id": mid, "result": {"turnId": tid}}
            if case.startswith("conflict-"):
                pair = [refusal, accepted] if case.endswith("reject-first") else [accepted, refusal]
                # Both replies precede completion, with a duplicate after
                # the conflict to ensure it cannot restore the retry.
                frames = pair + [pair[0], done]
                os.write(1, "".join(json.dumps(v) + "\n" for v in frames).encode())
                continue
            if case == "overdue":
                # Place the clock barrier, continuous output and refusal in
                # one atomic write. The worker reads these from one buffer.
                delta = {"method": "item/agentMessage/delta", "params": {"delta": "clock"}}
                frames = [delta] + [{"method": "fixture/noise"}] * 50 + [done, refusal]
                os.write(1, "".join(json.dumps(v) + "\n" for v in frames).encode())
                continue
            if case == "cancel-retry":
                send(refusal)
                # A response to this unsupported request proves Council
                # processed the rejection before the fixture interrupts.
                send({"id": 889, "method": "fixture/barrier", "params": {}})
                assert read()["id"] == 889
                Path("barrier").write_text("ready")
            if case in ("cancel", "cancel-retry"):
                interrupt = read()
                assert interrupt["method"] == "turn/interrupt"
                send({"id": interrupt["id"], "result": {}})
            if case == "early":
                send(refusal)
            send(done)
            if case == "eof-steer":
                close_output()
            if case == "hold-steer":
                hold_completion()
                send(accepted)
                continue
            if case == "accepted":
                send(accepted)
            elif case == "mixed":
                send({**accepted, **refusal})
            elif case == "internal":
                send({"id": mid, "error": {"code": -32603, "message": "no active turn"}})
            elif case == "missing":
                Path("withheld").write_text("ready")
                continue
            else:
                send(refusal)
            # Neither a duplicate nor an unrelated response may trigger replay.
            send(accepted if case == "accepted" else refusal)
            send({**refusal, "id": 99999})
    elif mode.startswith("session-delayed-") and meth == "turn/start":
        import time
        turn += 1
        tid = f"turn-{turn}"
        with Path("prompts").open("a") as f:
            print(m["params"]["input"][0]["text"], file=f)
        if turn == 1:
            first_request = mid
            while not Path("release").exists():
                time.sleep(.005)
            send({"id": 99999, "result": {"turn": {"id": "unrelated"}}})
            note("turn/started", {"threadId": "foreign", "turn": {"id": "foreign"}})
            if mode == "session-delayed-error":
                send({"id": mid, "error": {"message": "start refused"}})
            elif mode == "session-delayed-event":
                note("turn/started", {"threadId": TID, "turn": {"id": tid}})
            else:
                send({"id": mid, "result": {"turn": {"id": tid}}})
        else:
            send({"id": first_request, "result": {"turn": {"id": "turn-1"}}})
            if mode != "session-delayed-error":
                note("turn/started", {"threadId": TID, "turn": {"id": "turn-1"}})
                note("turn/completed", {"threadId": TID, "turn": {"id": "turn-1", "status": "failed"}})
            send({"id": mid, "result": {"turn": {"id": tid}}})
            note("turn/completed", {"threadId": TID, "turn": {"id": tid, "status": "completed"}})
    elif mode.startswith("session-delayed-") and meth == "turn/interrupt":
        with Path("interrupts").open("a") as f:
            print(m["params"]["threadId"], m["params"]["turnId"], file=f)
        send({"id": mid, "result": {}})
        send({"id": first_request, "result": {"turn": {"id": "turn-1"}}})
        note("turn/started", {"threadId": TID, "turn": {"id": "turn-1"}})
        note("turn/completed", {"threadId": TID, "turn": {"id": "turn-1", "status": "interrupted"}})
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
