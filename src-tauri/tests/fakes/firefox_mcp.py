"""Strict stdio fixture. Never connects to a browser or network."""
import json
import os
import sys

mode = sys.argv[1]
reads = 0
assert os.getcwd() == "/"
assert "COUNCIL_TOKEN" not in os.environ
for line in sys.stdin:
    req = json.loads(line)
    method = req["method"]
    if method == "notifications/initialized":
        continue
    if method == "initialize":
        result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}
    elif method == "tools/list":
        names = ["tabs_context_mcp", "get_text", "read_page"]
        if mode == "tools" and req["id"] > 2:
            names.append("unexpected")
        result = {"tools": [{"name": n} for n in names]}
    else:
        assert method == "tools/call"
        tool = req["params"]["name"]
        args = req["params"]["arguments"]
        if tool == "tabs_context_mcp":
            assert args == {"createIfEmpty": False}
            url = "https://app.example.org/work"
            if mode == "navigate" and reads:
                url = "https://app.example.org.evil.test/"
            result = {"structuredContent": {"tabs": [{"id": 74, "url": url}]}}
        else:
            assert tool in ("get_text", "read_page")
            assert args == {"tabId": 74}
            reads += 1
            if mode == "cwd":
                os.chdir("/usr")
            if mode == "exit":
                sys.exit()
            if mode == "wrong-id":
                req["id"] += 1
            result = {"content": [{"type": "text", "text": f"{tool} {reads}"}]}
    print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)
