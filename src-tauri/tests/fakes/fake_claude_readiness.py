#!/usr/bin/python3
"""Hold initialization open and record any premature dispatch in the fixture cwd."""
import json
import os
from pathlib import Path
import select
import sys
import time

def read_line():
    data = bytearray()
    while True:
        byte = os.read(0, 1)
        if not byte:
            sys.exit(2)
        if byte == b"\n":
            return json.loads(data)
        data.extend(byte)

def respond(request_id, subtype):
    print(json.dumps({"type": "control_response", "response": {
        "request_id": request_id, "subtype": subtype, "response": {}}}), flush=True)

init = read_line()
assert init["request"]["subtype"] == "initialize"
respond("unrelated", "success")
Path("waiting").touch()
deadline = time.monotonic() + 8
while not Path("release").exists():
    if time.monotonic() >= deadline:
        sys.exit(3)
    if select.select([0], [], [], 0.02)[0]:
        Path("early").touch()
        sys.exit(4)

reject = Path("reject").exists()
respond(init["request_id"], "error" if reject else "success")
if reject:
    if os.read(0, 1):
        Path("early").touch()
        sys.exit(5)
    sys.exit(0)
messages = [read_line()["message"]["content"] for _ in range(2)]
Path("received").write_text("|".join(messages))
print(json.dumps({"type":"result", "subtype":"success", "is_error":False, "result":"done"}), flush=True)
sys.stdin.read()
