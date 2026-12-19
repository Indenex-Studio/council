"""Strict stdio fixture. Never connects to a browser or network."""
import json
import os
import sys

mode = sys.argv[1]
reads = 0
tab_checks = 0
assert os.getcwd() == "/"
assert "COUNCIL_TOKEN" not in os.environ
# Resume the outstanding request after a same-PID image replacement.
if "FIXTURE_REPLY" in os.environ:
    print(os.environ.pop("FIXTURE_REPLY"), flush=True)
    reads = 2
for line in sys.stdin:
    req = json.loads(line)
    method = req["method"]
    if method == "notifications/initialized":
        continue
    if method == "initialize":
        result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}
    elif method == "tools/list":
        names = ["tabs_context_mcp", "get_text", "read_page"]
        if mode == "tools" and reads:
            names.append("unexpected")
        result = {"tools": [{"name": n} for n in names]}
    else:
        assert method == "tools/call"
        tool = req["params"]["name"]
        args = req["params"]["arguments"]
        if tool == "tabs_context_mcp":
            assert args == {"createIfEmpty": False}
            tab_checks += 1
            url = "https://app.example.org/work"
            if tab_checks > 2 and mode == "changed-domain":
                url = "https://other.example.org/work"
            if mode == "navigate" and reads:
                url = "https://app.example.org.evil.test/"
            tab = {"id": 74, "url": url}
            if tab_checks > 2 and mode == "changed-tab":
                tab["id"] = 75
            if tab_checks > 2 and mode == "ambiguous":
                tab["tabId"] = 75
            result = {"structuredContent": {"tabs": [tab]}}
        else:
            assert tool in ("get_text", "read_page")
            assert args == {"tabId": 74}
            reads += 1
            if reads == 2 and mode == "security":
                old = os.umask(0o077)
                if old == 0o077:
                    os.umask(0o177)
            if reads == 2 and mode == "cwd":
                os.chdir("/usr")
            if reads == 2 and mode == "exit":
                sys.exit()
            if mode == "wrong-id":
                req["id"] += 1
            result = {"content": [{"type": "text", "text": f"{tool} {reads}"}]}
    reply = json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result})
    if reads == 2 and mode in ("replace", "argv") and method == "tools/call" and tool == "get_text":
        argv0 = sys.executable if mode == "replace" else "changed-argv"
        os.execve(sys.executable, [argv0, *sys.argv], dict(os.environ, FIXTURE_REPLY=reply))
    print(reply, flush=True)
