#!/usr/bin/env python3
"""Record the bytes received by a fake one-shot seat in its private test cwd."""
import base64
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
if args[:2] == ["features", "list"]:
    sys.exit(0)

body = sys.stdin.read()
if "exec" in args:
    sample = "codex-chat.jsonl"
    # Council puts image options immediately before [SESSION] PROMPT.
    # Fresh exec in Codex 0.178 consumes multiple values, including a lone
    # "-" after a split option. Resume consumes only one value per flag.
    resume = args[args.index("exec") + 1] == "resume"
    i = next(i for i, arg in enumerate(args) if arg == "--image" or arg.startswith("--image="))
    paths = []
    while i < len(args):
        if args[i].startswith("--image="):
            paths.append(args[i].split("=", 1)[1])
            i += 1
        elif args[i] == "--image":
            i += 1
            paths.append(args[i])
            i += 1
            while not resume and i < len(args) and not args[i].startswith("--"):
                paths.append(args[i])
                i += 1
        else:
            break
    positionals = args[i:]
    assert "-" not in paths, "Codex parsed the stdin marker as another image"
    assert len(positionals) == 1 + int(resume) and positionals[-1] == "-", positionals
    images = [Path(path).read_bytes() for path in paths]
    with open("codex-input.jsonl", "a") as out:
        print(json.dumps({"paths": [list(os.fsencode(p)) for p in paths],
                          "positionals": positionals, "stdin": body}), file=out)
else:
    sample = "claude-chat.jsonl"
    assert args[args.index("--input-format") + 1] == "stream-json"
    content = json.loads(body)["message"]["content"]
    images = [base64.b64decode(block["source"]["data"]) for block in content if block["type"] == "image"]

with open("received.jsonl", "a") as out:
    print(json.dumps([image.hex() for image in images]), file=out)
print((Path(__file__).resolve().parents[3] / "docs" / "samples" / sample).read_text())
