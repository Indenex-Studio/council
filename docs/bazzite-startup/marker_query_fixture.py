#!/usr/bin/env python3
"""Which journalctl query finds the real `container_setup_done` line and not the shell's trace of it.
Evidence for ../bazzite-startup.md. Needs systemd-journal-remote.

    python3 docs/bazzite-startup/marker_query_fixture.py

The journals are made up, in a temporary folder. The machine's own journal is neither read nor changed.
"""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

REMOTE = "/usr/lib/systemd/systemd-journal-remote"
MARKER = "container_setup_done"
LOOSE = ["-g", MARKER, "CONTAINER_NAME=claude"]
TRACE = ["-g", rf"^\+ printf .?{MARKER}", "CONTAINER_NAME=claude"]
EXACT = [f"MESSAGE={MARKER}", "CONTAINER_NAME=claude"]


def shell_lines(shell):
    """What the last step of distrobox-init logs under `set -o xtrace`, with stderr merged into stdout."""
    out = subprocess.run([shell, "-c", f'exec 2>&1; set -o xtrace; printf "{MARKER}\\n"'],
                         stdout=subprocess.PIPE, text=True, check=True).stdout.splitlines()
    assert len(out) == 2 and out[0].startswith("+ ") and out[1] == MARKER, out
    return out


def journal(folder, messages):
    folder.mkdir()
    entries = "".join(
        f"__REALTIME_TIMESTAMP={1767268800000000 + i}\n__MONOTONIC_TIMESTAMP={i + 1}\n_BOOT_ID={'c' * 32}\n_UID=1000\n"
        f"PRIORITY=6\nCONTAINER_NAME=claude\nCONTAINER_ID_FULL={'a' * 64}\nMESSAGE={m}\n\n" for i, m in enumerate(messages))
    subprocess.run([REMOTE, f"--output={folder / 'system.journal'}", "-"], input=entries, text=True, check=True, capture_output=True)


def hits(folder, query):
    out = subprocess.run(["journalctl", "-D", str(folder), "-q", "-o", "json", "--output-fields=MESSAGE,CONTAINER_ID_FULL,_UID", *query],
                         capture_output=True, text=True).stdout
    return [json.loads(line)["MESSAGE"] for line in out.splitlines()]


def main():
    bad = 0
    for shell in (s for s in ("/bin/bash", "/bin/dash") if os.path.exists(s)):
        trace, marker = shell_lines(shell)
        with tempfile.TemporaryDirectory() as t:
            for case, stored, exact in (("both stored", [trace, marker], [marker]), ("marker lost, trace stored", [trace], [])):
                folder = Path(t) / case.replace(" ", "-")
                journal(folder, stored)
                loose, got = hits(folder, LOOSE), hits(folder, EXACT)
                ok = got == exact and loose == stored and hits(folder, TRACE) == [trace]
                bad += not ok
                print(f"{'ok  ' if ok else 'FAIL'} {shell[5:]:<5} {case:<26} -g: {len(loose)} hits, whole message: {len(got)}; trace is {trace!r}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
