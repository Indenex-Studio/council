#!/usr/bin/env python3
"""Run the two Go fixtures here against Podman's own source. Evidence for ../bazzite-startup.md. Cloud container only.

    COUNCIL_FIXTURE_CLOUD=1 python3 docs/bazzite-startup/podman_fixtures.py <unpacked Podman module>

Get the source as a Go module zip from proxy.golang.org (github.com/containers/podman/v5 v5.8.11, or
go.podman.io/podman/v6 v6.2.1). Needs Go, a C compiler, libsystemd-dev and systemd-journal-remote.

Podman's log reader always opens the machine's journal. So the build uses a copy of container_log_linux.go in
which that one call opens a folder instead, a temporary one made here. Go's -overlay swaps the files in for the
build, so the source tree keeps its own. The machine's journal folders are neither read nor written.
"""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
OPEN = "sdjournal.NewJournal()"
OPEN_FIXTURE = 'sdjournal.NewJournalFromDir(os.Getenv("FIXTURE_JOURNAL"))'


def swap(text, old, new):
    if text.count(old) != 1:
        raise SystemExit(f"expected {old!r} once in Podman's source")
    return text.replace(old, new)


def main():
    if os.environ.get("COUNCIL_FIXTURE_CLOUD") != "1" or len(sys.argv) != 2:
        print(__doc__)
        return 2
    source = Path(sys.argv[1]).resolve()
    module = next(line.split()[1] for line in (source / "go.mod").read_text().splitlines() if line.startswith("module "))
    libpod = source / "libpod"
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        journal = tmp / "journal"
        journal.mkdir()
        replace = {str(f): "" for f in libpod.glob("*_test.go")}  # An empty path means "leave this file out".

        def put(name, text):
            (tmp / name).write_text(text)
            replace[str(libpod / name)] = str(tmp / name)

        reader = (libpod / "container_log_linux.go").read_text()
        put("container_log_linux.go", swap(swap(reader, OPEN, OPEN_FIXTURE), '\t"fmt"\n', '\t"fmt"\n\t"os"\n'))
        for name in ("podman_fixture_test.go", "podman_log_fixture_test.go"):
            text = (HERE / name).read_text()
            if module.endswith("/v6"):
                text = text.replace("github.com/containers/podman/v5", module).replace(".mountStorage()", ".mountStorage(t.Context())")
            put(name, text)
        (tmp / "overlay.json").write_text(json.dumps({"Replace": replace}))
        return subprocess.run(
            ["go", "test", "-mod=mod", "-count=1", "-overlay", str(tmp / "overlay.json"),
             "-tags", "systemd exclude_graphdriver_btrfs containers_image_openpgp", "./libpod", "-run", "^TestFixture", "-v"],
            cwd=source, env={**os.environ, "FIXTURE_JOURNAL": str(journal)}).returncode


if __name__ == "__main__":
    sys.exit(main())
