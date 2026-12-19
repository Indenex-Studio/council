#!/usr/bin/python3
"""Local Ask test double. The test releases each turn through its own socket."""
import json
import signal
import socket
import sys

signal.alarm(15)
with socket.socket(socket.AF_UNIX) as gate:
    # Council runs this fixture in <test root>/data/seats/<seat ID>.
    gate.connect("../../../ask.sock")
    turn = {"prompt": sys.stdin.read().rstrip("\n"), "args": sys.argv[1:]}
    gate.sendall((json.dumps(turn) + "\n").encode())
    success = gate.recv(1) == b"1"

print(json.dumps({
    "type": "result",
    "subtype": "success" if success else "error_during_execution",
    "is_error": not success,
    "result": "answer" if success else "fixture failure",
}))
