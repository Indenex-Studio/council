"""The container's main process. Like distrobox-init it ends its setup in a loop around `sleep 15`, with a real
child process, because the host's /proc shows both. `init.py FIXTURE SETUP_SECONDS CRASH_AFTER`"""
import os
import subprocess
import sys
import time

fixture, setup, crash = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
began, child = time.time(), None
while os.path.exists(fixture + "/host.json"):
    up = time.time() - began
    try:
        with open(fixture + "/finish-at") as f:  # the user put right what held it up
            setup = float(f.read()) - began
    except FileNotFoundError:
        pass
    if 0 <= crash < up:
        break
    if up >= setup and (child is None or child.poll() is not None):
        child = subprocess.Popen(["sleep", "15"], executable="/usr/bin/sleep", stdin=subprocess.DEVNULL)
    time.sleep(.05)
if child:
    child.kill()
    child.wait()
