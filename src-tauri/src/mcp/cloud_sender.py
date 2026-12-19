"""Council cloud sender. Print framed stdout only, never open a network connection."""
import base64
import hashlib
import json
import os
import re
import stat
import subprocess
import sys

CHUNK = 3072
LIMIT = 4 * 1024 * 1024


def git(*args):
    with subprocess.Popen(["git", *args], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as process:
        data = process.stdout.read(LIMIT + 1)
        if len(data) > LIMIT:
            process.stdout.close()
            raise ValueError("Git output exceeds capture limit")
        if process.wait():
            raise ValueError("Git could not produce the requested snapshot")
        return data


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read_extra(name):
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", name):
        raise ValueError("invalid artifact name")
    directory = os.open(".council-tmp", os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        with os.fdopen(fd, "rb") as f:
            meta = os.fstat(fd)
            if not stat.S_ISREG(meta.st_mode) or meta.st_nlink != 1 or meta.st_size > LIMIT:
                raise ValueError("unsafe or oversized extra")
            return f.read(LIMIT + 1)
    finally:
        os.close(directory)


def send(ticket, base, start, count, *extras):
    if not re.fullmatch("[0-9a-f]{32}", ticket) or base.startswith("-"):
        raise ValueError("invalid capture request")
    if len(extras) > 6 or len(set(extras)) != len(extras) or {"changes.patch", "review.bundle"}.intersection(extras):
        raise ValueError("invalid extra list")
    head = git("rev-parse", "--verify", "HEAD^{commit}").decode().strip()
    base = git("merge-base", base, head).decode().strip()
    patch = git("diff", "--no-ext-diff", "--no-textconv", "--binary", "--full-index",
                "--no-color", "--no-renames", "--no-relative", "--src-prefix=a/", "--dst-prefix=b/", base, head, "--")
    files = {"changes.patch": patch}
    if head != base:
        files["review.bundle"] = git("-c", "pack.threads=1", "bundle", "create",
                                     "--version=2", "-", base + "..HEAD")
        if git("rev-parse", "HEAD").decode().strip() != head:
            raise ValueError("HEAD changed during capture")
    for name in extras:
        files[name] = read_extra(name)
    if any(len(b) > LIMIT for b in files.values()):
        raise ValueError("capture exceeds per-file limit")
    manifest = json.dumps(dict(base=base, head=head, files=[
        dict(name=name, size=len(b), sha256=digest(b)) for name, b in files.items()
    ]), separators=(",", ":")).encode()
    prefix = "COUNCIL_FILE_V2 " + ticket
    print(prefix, "manifest", base64.b64encode(manifest).decode(), "COUNCIL_FILE_V2")
    index = 0
    for name, data in files.items():
        sha = digest(data)
        for pos in range(0, len(data), CHUNK):
            if int(start) <= index < int(start) + int(count):
                print("COUNCIL_FILE_V1", name, len(data), sha, pos,
                      base64.b64encode(data[pos:pos + CHUNK]).decode(), "COUNCIL_FILE_V1")
            index += 1
    if int(start) + int(count) >= index:
        print(prefix, "end", digest(manifest), "COUNCIL_FILE_V2")


if __name__ == "__main__":
    send(*sys.argv[1:])
