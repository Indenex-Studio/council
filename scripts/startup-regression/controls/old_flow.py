#!/usr/bin/env python3
"""Control: what the 0.1.69 menu entry does, `distrobox enter BOX -- APP`, behind the launcher's arguments."""
import argparse
import os

p = argparse.ArgumentParser(allow_abbrev=False)
p.add_argument("--box", required=True)
p.add_argument("--app", required=True)
a = p.parse_args()
os.execvp("distrobox", ["distrobox", "enter", a.box, "--", a.app])
