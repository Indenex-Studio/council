"""Read-only fake app-server and persistent child for the scoped broker test."""
import errno
import json
import os
from pathlib import Path
import subprocess
import sys


def blocked(fd):
    for name in ("README.md", "src/lib/value.rs", "tests/unit/value.rs",
                 "AGENTS.md", "src/AGENTS.override.md", "tests/COORDINATION.md",
                 "CLAUDE.local.md", "src/lib/CLAUDE.md", "src/CLAUDE.md",
                 "escape", "../outside", ".git", "/var/tmp/leak", "/leak"):
        try:
            os.close(os.open(name, os.O_WRONLY | os.O_CREAT, 0o600))
        except OSError as err:
            assert err.errno == errno.EROFS, (name, err)
        else:
            raise AssertionError(name)
    try:
        os.write(fd, b"x")
    except OSError as err:
        assert err.errno == errno.EBADF
    else:
        raise AssertionError("writable inherited capability")


if sys.argv[1:] == ["child"]:
    held = os.open("README.md", os.O_RDONLY)
    for phase in sys.stdin:
        blocked(held)
        print(os.getpid(), flush=True)
    sys.exit(0)


def send(**fields):
    print(json.dumps(fields), flush=True)


def receive():
    return json.loads(input())


def request(method, params, expected):
    global seq
    seq += 1
    send(id=seq, method=method, params=params)
    reply = receive()
    assert reply == {"jsonrpc": "2.0", "id": seq, "result": expected}, reply


assert sys.argv[1:4] == ["app-server", "--listen", "stdio://"]
assert receive()["method"] == "initialize"
send(id=1, result={"userAgent": "synthetic"})
assert receive()["method"] == "initialized"
start = receive()
assert start["method"] == "thread/start"
assert start["params"]["cwd"] == os.getcwd()
assert start["params"]["config"]["permissions"]["council"]["extends"] == ":read-only"
send(id=2, result={"thread": {"id": "t"}})
assert receive()["method"] == "turn/start"
send(id=3, result={"turn": {"id": "u"}})
seq = 100
held = os.open("README.md", os.O_RDONLY)
with subprocess.Popen([sys.executable, "-I", "-B", __file__, "child"],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
    def probe():
        blocked(held)
        print("probe", file=child.stdin, flush=True)
        assert int(child.stdout.readline()) == child.pid

    probe()
    request("fixture/edit", ["README.md", "# old\n", "# arbitrary\n"], False)
    for path in ["README.md", "src/lib/value.rs", "tests/unit/value.rs"]:
        old = Path(path).read_text()
        request("fixture/edit", [path, old, old.replace("old", "new")], True)
    for path in ["AGENTS.md", "src/AGENTS.override.md", "tests/COORDINATION.md",
                 "src/lib/CLAUDE.md", "CLAUDE.local.md", "escape", "../outside"]:
        request("fixture/edit", [path, "old\n", "new\n"], False)
    request("fixture/edit", ["README.md", "# old\n", "# new\n"], False)
    for argv in [["cargo", "build"], ["cargo", "test"], ["git", "status", "--short"],
                 ["git", "diff", "--stat"]]:
        request("fixture/command", argv, True)
    request("fixture/command", ["git", "add", "--", "README.md"], False)
    edit = ["README.md", "# new\n", "# final\n"]
    # Host revokes with a writable handle open and a second copy queued.
    request("fixture/queued", edit, False)
    probe()
    request("fixture/edit", edit, False)
    request("fixture/command", ["cargo", "test"], False)
    child.stdin.close()
    assert child.wait(timeout=5) == 0
send(method="turn/completed", params={"threadId": "t", "turn": {"id": "u", "status": "completed"}})
