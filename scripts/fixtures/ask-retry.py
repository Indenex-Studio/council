#!/usr/bin/python3
"""One-shot Claude test double. Echo the prompt as a delta, then wait for Stop."""
import json
import signal
import sys

signal.alarm(15)
prompt = sys.stdin.read().rstrip("\n")
print(json.dumps({
    "type": "stream_event",
    "event": {
        "type": "content_block_delta",
        "delta": {"type": "text_delta", "text": prompt},
    },
}), flush=True)
signal.pause()
