#!/usr/bin/python3 -I
"""Control: the smallest `council shortcut --box NAME` (council-shortcut-v1). It puts the launcher pair beside the app and
writes the menu entry. Not for users: `test_suite.py` breaks it to show that each check bites."""
import os
import shutil
import sys
from pathlib import Path

_, command, flag, box = sys.argv
app = Path(os.environ["HOME"]) / ".local/share/council/app/council"
entry = Path(os.environ["HOME"]) / ".local/share/applications/council.desktop"
for name in ("council-startup-dialog.py", "council-launcher.py"):
    shutil.copyfile(Path("PACKAGE/scripts") / name, app.with_name(name))
    app.with_name(name).chmod(0o755)
exec_line = f"/usr/bin/python3 {app}-launcher.py --box {box} --app {app}"
page = ["[Desktop Entry]", "Type=Application", "Name=Council", f"Exec={exec_line}", "Icon=council", "Terminal=false"]
new = entry.with_name(".council.new")
new.write_text("\n".join(page) + "\n")
new.replace(entry)
