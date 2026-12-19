#!/usr/bin/env python3
"""Record the bytes received by a fake one-shot seat in its private test cwd."""
import base64
import json
from pathlib import Path
import sys

args = sys.argv[1:]
if args[:2] == ["features", "list"]:
    sys.exit(0)

body = sys.stdin.read()
if "exec" in args:
    sample = "codex-chat.jsonl"
    images = [Path(args[i + 1]).read_bytes() for i, arg in enumerate(args) if arg == "--image"]
else:
    sample = "claude-chat.jsonl"
    assert args[args.index("--input-format") + 1] == "stream-json"
    content = json.loads(body)["message"]["content"]
    images = [base64.b64decode(block["source"]["data"]) for block in content if block["type"] == "image"]

with open("received.jsonl", "a") as out:
    print(json.dumps([image.hex() for image in images]), file=out)
print((Path(__file__).resolve().parents[3] / "docs" / "samples" / sample).read_text())
