#!/usr/bin/env python3
"""Which journalctl query finds the real `container_setup_done` line, and which time decides whether it counts.
Evidence for ../bazzite-startup.md. Needs systemd-journal-remote.

    python3 docs/bazzite-startup/marker_query_fixture.py

The journals are made up, in a temporary folder that every command is given by name. The machine's own
journal is neither read nor changed. As conmon does, each message is stored with its newline.
"""
import json
import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

REMOTE = "/usr/lib/systemd/systemd-journal-remote"
TRACE_STEP = Path(__file__).resolve().with_name("marker_trace.sh")
MARKER = "container_setup_done"
NAME = "CONTAINER_NAME=claude"
LOOSE = ["-g", MARKER, NAME]
FIELD = [f"MESSAGE={MARKER}", NAME]
QUERY = ["-g", f"^{MARKER}$", NAME]
TRACE = ["-g", rf"^\+ printf .?{MARKER}", NAME]

# When distrobox-enter noted the time (--since), and when Podman noted StartedAt, in microseconds. Podman does that
# only after the runtime has started the container, so the line can be dated in between.
SINCE = 1767268800_000000
STARTED_AT = SINCE + 1_400000
TIMES = {"before --since": (SINCE - 1, False), "between --since and StartedAt": (SINCE + 900000, True),
         "after StartedAt": (STARTED_AT + 1, True)}


def shell_lines(shell):
    """What the last step of distrobox-init logs, line by line with the newlines."""
    out = subprocess.run([shell, str(TRACE_STEP)], stdout=subprocess.PIPE, check=True).stdout.splitlines(keepends=True)
    assert len(out) == 2 and out[0].startswith(b"+ ") and out[1] == f"{MARKER}\n".encode(), out
    return out


def journal(folder, entries):
    """Write (time, message) pairs. The export format needs a length for a value that holds a newline."""
    folder.mkdir()
    data = b""
    for i, (us, message) in enumerate(entries):
        data += (f"__REALTIME_TIMESTAMP={us}\n__MONOTONIC_TIMESTAMP={i + 1}\n_BOOT_ID={'c' * 32}\n_UID=1000\nPRIORITY=6\n"
                 f"CONTAINER_NAME=claude\nCONTAINER_ID_FULL={'a' * 64}\n").encode()
        data += b"MESSAGE\n" + struct.pack("<Q", len(message)) + message + b"\n\n"
    subprocess.run([REMOTE, f"--output={folder / 'system.journal'}", "-"], input=data, check=True, capture_output=True)


def hits(folder, query):
    out = subprocess.run(["journalctl", "-D", str(folder), "-q", "-o", "json", "--output-fields=MESSAGE,CONTAINER_ID_FULL,_UID", *query],
                         capture_output=True, text=True).stdout
    return [(int(e["__REALTIME_TIMESTAMP"]), e["MESSAGE"].encode()) for e in map(json.loads, out.splitlines())]


def main():
    bad = 0

    def report(ok, text):
        nonlocal bad
        bad += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {text}")

    with tempfile.TemporaryDirectory() as t:
        for shell in (s for s in ("/bin/bash", "/bin/dash") if os.path.exists(s)):
            trace, marker = ((SINCE + i, line) for i, line in enumerate(shell_lines(shell)))
            for case, stored, want in (("both stored", [trace, marker], [marker]), ("line lost, trace stored", [trace], [])):
                folder = Path(t) / f"{shell[5:]}-{case.replace(' ', '-')}"
                journal(folder, stored)
                loose, field, got = hits(folder, LOOSE), hits(folder, FIELD), hits(folder, QUERY)
                report(got == want and loose == stored and field == [] and hits(folder, TRACE) == [trace],
                       f"{shell[5:]:<5} {case:<24} -g word: {len(loose)}, MESSAGE=: {len(field)}, -g ^word$: {len(got)}")
        folder = Path(t) / "times"
        journal(folder, [(us, f"{MARKER}\n".encode()) for us, _ in TIMES.values()])
        found = [us for us, _ in hits(folder, QUERY)]
        report(found == [us for us, _ in TIMES.values()], f"the query shows all {len(TIMES)} times")
        for case, (us, counts) in TIMES.items():
            report((us >= SINCE) == counts, f"{case:<30} counts={us >= SINCE}, judged by StartedAt it would be {us >= STARTED_AT}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
