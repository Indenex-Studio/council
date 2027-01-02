#!/usr/bin/env python3
"""Control: the smallest failure window that passes. It names the cause and shows two rows of diagnostics, through
kdialog. Not for users: `test_suite.py` breaks it to show that each check bites."""
import subprocess
import sys

given = dict(zip(sys.argv[1::2], sys.argv[2::2]))
cause = given["--reason"].replace("_", " ").capitalize()
with open(given["--diagnostics"]) as f:
    last = [line for line in f if given["--reason"] in line][-1].strip()[:300].replace("<", " ")
MESSAGE = f"<h2>Council couldn't start</h2><p>{cause}.</p><p>Choose Retry to try again.</p>"
ROWS = [("Cause", cause), ("Last entry", last)]
DIAGNOSTICS = "<h2>Startup Diagnostics</h2><table>" + "".join(f"<tr><td>{a}</td><td>{b}</td></tr>" for a, b in ROWS) + "</table>"


def ask(mark, text):
    return subprocess.run(["kdialog", "--print-winid", "--title", "Council", "--yes-label", "Retry", "--no-label", mark + " Startup Diagnostics",
                           "--cancel-label", "Close", "--warningyesnocancel", text], stdout=subprocess.DEVNULL).returncode


code = ask("\u25b8", MESSAGE)
if code == 1:
    code = ask("\u25be", DIAGNOSTICS)
sys.exit({0: 10, 2: 0}.get(code, 1))
