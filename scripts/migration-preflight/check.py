"""Compare Council migration slots in pinned local Git commits. Emit JSON only."""

import argparse
import hashlib
import json
import os
import re
import subprocess


SCHEMA = "src-tauri/src/store/schema.rs"
MAX_BYTES = 256 * 1024

# SHA-256 of the entire schema.rs blob, including runner and tests. See README
# for the source pins. Only these exact files may use different migration loops.
RECONCILED = "T234_reconciled_v24"
KNOWN_SCHEMAS = {
    "b07abf4cd0d4cb7413d9bf8fb92149a2ea187de016864b5f9b5745d07527cfe1": "Studio_v22",
    "149aa1f021e6d469ab174577de4d6eae02177e9b2b87065c3d65131eed7ba94d": "T191_launch_v23",
    "e5c7810e74dd46734f54a0056f12562701751e93b05796f12f1b2f68b732ac83": "T186_monitor_v23",
    "e581ea4547a666e7215b699c32bd2c5e9eb8d54078dc1b0e80c8cfac7fd702a7": "T198_consent_v23",
    "051dfdd37219d24ddff24b7f35cf2f3673bc961aac59f72a40274b4540a39d9b": RECONCILED,
}


def git(*args, data=b""):
    try:
        return subprocess.run(
            ["git", "--no-pager", "--no-replace-objects", "--no-lazy-fetch",
             "-c", "core.hooksPath=/dev/null", *args],
            input=data, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            env={**os.environ, "GIT_ALLOW_PROTOCOL": ""}, check=True, timeout=5,
        ).stdout
    except (OSError, subprocess.SubprocessError) as exc:
        raise ValueError("local Git object read failed") from exc


def read_schema(sha):
    if not re.fullmatch(r"[0-9a-f]{40}(?:[0-9a-f]{24})?", sha):
        raise ValueError("expected a full hexadecimal commit SHA")
    # Check the canonical ID too, so a SHA-1-sized prefix cannot pin a SHA-256 object.
    info = git("cat-file", "--batch-check=%(objectname) %(objecttype)", data=f"{sha}\n".encode())
    if info != f"{sha} commit\n".encode():
        raise ValueError("not a locally available commit")

    row = git("ls-tree", "--full-tree", "-l", sha, "--", SCHEMA)
    match = re.fullmatch(rb"100(?:644|755) blob ([0-9a-f]+) +([0-9]+)\t"
                         + re.escape(SCHEMA.encode()) + rb"\n", row)
    if not match:
        raise ValueError(f"missing or unsupported {SCHEMA}")
    size = int(match[2])
    if size > MAX_BYTES:
        raise ValueError("schema exceeds size limit")
    blob = git("cat-file", "blob", match[1].decode())
    if len(blob) != size:
        raise ValueError("incomplete schema blob")
    return blob.decode("utf-8")


def snapshot(record):
    source = read_schema(record["commit"])
    digest = hashlib.sha256(source.encode()).hexdigest()
    layout = KNOWN_SCHEMAS.get(digest)
    record.update(schema_sha256=digest, known_layout=layout)
    entries, runner = migrations(source.replace("\r\n", "\n"), known=layout is not None)
    record["version"] = len(entries)
    return entries, runner


# Consume the complete array in order. Searching for literals could silently
# skip an expression and shift every subsequent user_version.
TRIVIA = re.compile(r"(?:[ \t\n]+|//[^\n]*)*")
IMPORT = re.compile(r"use\s+[\w:]+;")
HEADER = re.compile(r"const\s+MIGRATIONS\s*:\s*&\s*\[\s*&\s*str\s*\]\s*=\s*&\s*\[")
LITERAL = re.compile(r'"([^"\\]*)"|r(#{0,255})"(.*?)"\2', re.DOTALL)
END = re.compile(r"\]\s*;")


def migrations(source, *, known=False):
    pos = TRIVIA.match(source).end()
    while item := IMPORT.match(source, pos):
        pos = TRIVIA.match(source, item.end()).end()
    header = HEADER.match(source, pos)
    if not header or "\r" in source:
        raise ValueError("unsupported MIGRATIONS declaration")

    entries = []
    pos = TRIVIA.match(source, header.end()).end()
    while not (end := END.match(source, pos)):
        literal = LITERAL.match(source, pos)
        if not literal:
            raise ValueError(f"unsupported migration at v{len(entries) + 1}")
        sql = literal[1] if literal[1] is not None else literal[3]
        if not sql.strip():
            raise ValueError(f"empty migration at v{len(entries) + 1}")
        entries.append(sql)
        pos = TRIVIA.match(source, literal.end()).end()
        if source.startswith(",", pos):
            pos = TRIVIA.match(source, pos + 1).end()
        elif not END.match(source, pos):
            raise ValueError(f"expected comma or array end after v{len(entries)}")

    tail = source[TRIVIA.match(source, end.end()).end():]
    if not entries or re.search(r"\bMIGRATIONS\s*:", tail):
        raise ValueError("empty or ambiguous MIGRATIONS array")
    # A different runner could assign different numbers to the same positions.
    runner = tail.partition("#[cfg(test)]")[0].strip()
    if runner and not known and not (
        runner.startswith("pub fn migrate(")
        and "MIGRATIONS.iter().enumerate().skip(current as usize)" in runner
        and '"user_version", (i + 1) as i64' in runner
    ):
        raise ValueError("unsupported migration runner")
    return entries, runner


def inspect(base, candidates):
    if len(candidates) < 2:
        raise ValueError("supply at least two candidates")
    if any(not owner.strip() for owner, _ in candidates):
        raise ValueError("each candidate needs an owner")
    if len({owner for owner, _ in candidates}) != len(candidates):
        raise ValueError("candidate owners must be unique")
    if len({sha for _, sha in candidates}) != len(candidates):
        raise ValueError("candidate commits must be distinct")

    report = {"status": "unknown", "upgrade_tested": False,
              "base": {"commit": base}, "shared_through": None,
              "candidates": {owner: {"commit": sha} for owner, sha in candidates},
              "migrations": []}
    try:
        prefix, base_runner = snapshot(report["base"])
    except ValueError as exc:
        report["base"]["error"] = str(exc)
        return report

    slots = {}
    unknown = False
    for owner, record in report["candidates"].items():
        try:
            entries, runner = snapshot(record)
            if runner != base_runner and not (report["base"]["known_layout"] and record["known_layout"]):
                raise ValueError("migration runner differs from base")
            for number, original in enumerate(prefix, 1):
                if number > len(entries) or entries[number - 1] != original:
                    raise ValueError(f"base migration v{number} changed or missing")
        except ValueError as exc:
            record["error"] = str(exc)
            unknown = True
            continue
        for version, sql in enumerate(entries[len(prefix):], len(prefix) + 1):
            slots.setdefault(version, {}).setdefault(sql, []).append(owner)

    conflicts = []
    for version, variants in slots.items():
        if len(variants) > 1:
            kind = "conflict"
            conflicts.append(version)
        else:
            kind = "identical" if len(next(iter(variants.values()))) > 1 else "unique"
        slot = {
            "version": version, "kind": kind,
            "variants": [{"sha256": hashlib.sha256(sql.encode()).hexdigest(), "owners": owners}
                         for sql, owners in variants.items()],
        }
        if version == 23 and kind == "conflict":
            layouts = {report["candidates"][owner]["known_layout"]
                       for owners in variants.values() for owner in owners}
            if unknown or None in layouts:
                slot["assessment"] = "unknown_collision"
            elif RECONCILED in layouts:
                slot["assessment"] = "known_v24_reconciliation"
            else:
                slot["assessment"] = "known_v23_collision"
        report["migrations"].append(slot)
    if not unknown:
        shortest = min(item["version"] for item in report["candidates"].values())
        report["shared_through"] = min(shortest, conflicts[0] - 1) if conflicts else shortest
        report["status"] = "conflict" if conflicts else "ok"
    return report


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


def main(argv=None):
    parser = Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--base", action="append", required=True, metavar="SHA")
    parser.add_argument("--candidate", action="append", nargs=2, required=True,
                        metavar=("OWNER", "SHA"), help="repeat for each candidate")
    try:
        args = parser.parse_args(argv)
        if len(args.base) != 1:
            raise ValueError("supply exactly one base commit")
        candidates = [(owner, sha.lower()) for owner, sha in args.candidate]
        report = inspect(args.base[0].lower(), candidates)
    except ValueError as exc:
        report = {"status": "unknown", "error": str(exc)}
    print(json.dumps(report, indent=2))
    return {"ok": 0, "conflict": 1, "unknown": 2}[report["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
