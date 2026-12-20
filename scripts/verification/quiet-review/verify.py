"""Check quiet-review.patch against cached Studio T234, entirely in RAM.

Run python3 -B scripts/verification/quiet-review/verify.py [local-repository].
Ported from 85178fac9e641f09804488b0d8faf79198bb1dbd. Only the two
prompt files and their focused tests change in the RAM index. No checkout,
network, dependency installation or provider session is needed.
"""

import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile


BASE = "3055e62015bcd7686d7fac1fcbf95819ca726515"
TREE = "18593df27d06e0d5ce5834f24fa93f4f2eb69c72"
PATCH_SHA256 = "5f033580bc0cce5dc567598f79e3ca87b758498927b66453bd65fce9b71c9daa"
FILES = {
    "src-tauri/src/projects/coordinator.rs": "ea741a9f36ffb34dbacda701685ba4bedcd3e7645818282f188bc072df4a8900",
    "src-tauri/src/projects/mod.rs": "f3b5024fb905251bf791ef00e2ab0d173c008db6d04d4695e43760830bef1098",
}
HERE = Path(__file__).resolve().parent


def verify(repo, ram):
    # Use a private index and object store. The source supplies only cached objects.
    env = dict(PATH=os.environ["PATH"], HOME=ram, GIT_CONFIG_NOSYSTEM="1",
               GIT_ALLOW_PROTOCOL="", GIT_NO_LAZY_FETCH="1", GIT_NO_REPLACE_OBJECTS="1")

    def git(*args, cwd=ram, data=b""):
        return subprocess.run(["git", *args], cwd=cwd, env=env, input=data,
                              stdout=subprocess.PIPE, check=True, timeout=10).stdout

    objects = git("rev-parse", "--path-format=absolute", "--git-path", "objects", cwd=repo)
    git("init", "--bare", "--quiet", "--template=")
    env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.fsdecode(objects.rstrip(b"\n"))
    patch = (HERE / "quiet-review.patch").read_bytes()
    if hashlib.sha256(patch).hexdigest() != PATCH_SHA256:
        raise SystemExit("Patch SHA-256 mismatch")
    original = git("rev-parse", BASE + "^{tree}")
    git("read-tree", BASE)
    git("apply", "--cached", "--check", "--whitespace=error", "-", data=patch)
    git("apply", "--cached", "--whitespace=error", "-", data=patch)
    git("diff", "--cached", "--check", BASE)
    tree = git("write-tree").decode().strip()
    paths = git("diff", "--cached", "--name-only", BASE).decode().splitlines()
    if paths != sorted(FILES) or tree != TREE:
        raise SystemExit(f"Unexpected result {tree} {paths}")
    print("Base commit", BASE)
    print("Result tree", tree)
    print(PATCH_SHA256, "quiet-review.patch")
    for path, expected in FILES.items():
        digest = hashlib.sha256(git("cat-file", "blob", ":" + path)).hexdigest()
        if digest != expected:
            raise SystemExit(f"Result SHA-256 mismatch for {path}")
        print(digest, path)
    git("apply", "--cached", "--reverse", "-", data=patch)
    if git("write-tree") != original:
        raise SystemExit("Reverse application did not restore the original tree")
    print("PASS  Exact patch, paths, tree, file hashes and reverse application")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="quiet-review-", dir="/dev/shm") as ram:
        verify(sys.argv[1] if len(sys.argv) > 1 else HERE.parents[2], ram)
