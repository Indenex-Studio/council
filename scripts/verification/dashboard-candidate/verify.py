#!/usr/bin/env python3
"""Reconstruct the dashboard tree from a local T234 object store in RAM."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

BASE = "3055e62015bcd7686d7fac1fcbf95819ca726515"
BASE_TREE = "c8ce42d206e8f5a384c4fb2a5bd834f85631ee74"
TREE = "30d11109bbd0c2819f4b4fed1730340be1c759ea"
PATCH_SHA256 = "64c7541b27e688d128dda637dee1d7995d378f66e3e4c8897afaa7f9584d1aca"


def check(actual, expected, label):
    if actual != expected:
        raise SystemExit(f"{label} mismatch. Expected {expected}, got {actual}")


def verify(repo):
    patch = Path(__file__).with_name("dashboard.patch").read_bytes()
    check(hashlib.sha256(patch).hexdigest(), PATCH_SHA256, "Patch digest")

    # No lazy fetch, inherited index, replacement refs, user filters or hooks.
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="", GIT_NO_REPLACE_OBJECTS="1",
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def git(directory, *args, data=None):
        return subprocess.check_output(["git", "-C", str(directory), *args], env=env, input=data)

    objects = git(repo, "rev-parse", "--path-format=absolute", "--git-path", "objects")
    with tempfile.TemporaryDirectory(prefix="council-dashboard-", dir="/dev/shm") as temp:
        root = Path(temp)
        git(root, "init", "--quiet", "--bare", "--template=")
        env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.fsdecode(objects).rstrip("\n")
        base = git(root, "rev-parse", "--verify", BASE + "^{tree}").decode().strip()
        check(base, BASE_TREE, "T234 tree")
        git(root, "read-tree", base)
        git(root, "apply", "--cached", "--whitespace=error-all", "-", data=patch)
        result = git(root, "write-tree").decode().strip()
        check(result, TREE, "Candidate tree")
        git(root, "diff", "--check", base, result)

        # Check the generated Remote interface against T234's original bytes.
        script = "scripts/gen-remote-dispatch.py"
        dispatch = "src-tauri/src/remote/dispatch.rs"
        for path in (script, "src-tauri/src/commands.rs", dispatch):
            dest = root / "check" / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            tree = base if path == dispatch else result
            dest.write_bytes(git(root, "cat-file", "blob", f"{tree}:{path}"))
        subprocess.run([sys.executable, "-I", "-B", script, "--check"],
                       cwd=root / "check", check=True, env=env)
        print(f"Verified T234 dashboard tree {result}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path.cwd(),
                        help="Local repository containing T234 (defaults to current directory)")
    verify(parser.parse_args().repo)
