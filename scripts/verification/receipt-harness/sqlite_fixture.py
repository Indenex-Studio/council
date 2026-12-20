"""Stage or run just the isolated SQLite continuity regressions. No provisioning."""
import argparse
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
import time
import tomllib

import interop
import run

REVIEW = "c0110adb78f91c03802d4dcd7e27e3bae02203df"
REVIEW_BLOB = "660ea708587606a12a821e2961adc3ad690ed3a1"
GATE = interop.Contract(
    "sqlite", interop.CHECKPOINT.revision, interop.CHECKPOINT.blob, interop.CHECKPOINT.filtered,
    frozenset({"sqlite_commit_before_lost_ack", "sqlite_failed_revocation_redelivery",
               "sqlite_missing_and_rewound_journal", "sqlite_foreign_scope_replay"}),
)
STOP = "sqlite_stop_redelivery_after_restart"
COUNTS = {"eligibility_sqlite": len(GATE.cases), "review_sqlite": 1}
FILTERED = GATE.filtered + 20  # pinned T216 tests are compiled but never selected

# Additional packages in Council's existing lock for bundled SQLite.
EXTRA = frozenset({
    ("rusqlite", "0.37.0"), ("libsqlite3-sys", "0.35.0"), ("bitflags", "2.13.2"),
    ("fallible-iterator", "0.3.0"), ("fallible-streaming-iterator", "0.1.9"),
    ("hashlink", "0.10.0"), ("hashbrown", "0.15.5"), ("foldhash", "0.1.5"),
    ("smallvec", "1.16.6"), ("cc", "1.14.0"), ("find-msvc-tools", "0.1.18"),
    ("shlex", "2.0.1"), ("pkg-config", "0.3.34"), ("vcpkg", "0.2.15"),
})


def review_source(repo, work, original):
    review = run.local_blob(repo, REVIEW, "src-tauri/src/optimization/cloud_review.rs", REVIEW_BLOB)
    run.local_blob(repo, REVIEW, "src-tauri/Cargo.lock", run.LOCK)
    locked = tomllib.loads(original.decode())["package"]
    if not EXTRA <= {(p["name"], p["version"]) for p in locked if p.get("checksum")}:
        raise run.Stop("invalid_input", "SQLite dependencies missing from pinned lock")

    manifest = work / "Cargo.toml"
    with manifest.open("a") as out:
        out.write('\n[dependencies.rusqlite]\nversion = "=0.37.0"\nfeatures = ["bundled"]\n')
    tomllib.loads(manifest.read_text())
    return review


def prepare(repo, work):
    original, names = interop.prepare(repo, work, GATE)
    review = review_source(repo, work, original)

    # Include only the new test in T216's private fixture module.
    anchor = b"    #[test]\n    fn journal_restart_retires_preparation_issued_and_received()"
    if review.count(anchor) != 1 or review.count(b"#[test]") != 20:
        raise run.Stop("invalid_input", "unexpected review fixture boundary or test count")
    test = (run.HERE / "sqlite_review.rs").read_bytes()
    if re.findall(rb"#\[test\]\s+fn (\w+)\(\)", test) != [STOP.encode()]:
        raise run.Stop("invalid_input", "unexpected review test selection")
    (work / "cloud_review.rs").write_bytes(
        review.replace(anchor, b'    include!("sqlite_review.rs");\n\n' + anchor))
    (work / "sqlite_review.rs").write_bytes(test)
    with (work / "lib.rs").open("a") as out:
        out.write("mod cloud_review;\n")
    names.add(f"cloud_review::tests::{STOP}")

    for filename in ("sqlite_schema.sql", "sqlite_session.sql"):
        shutil.copyfile(run.HERE / filename, work / filename)
    return original, names


def check_only(repo, scratch):
    start = time.monotonic()
    try:
        if not shutil.which("git"):
            raise run.Stop("missing_tool", "git")
        if not repo.is_dir() or not scratch.is_dir():
            raise run.Stop("missing_input", "local repository or scratch directory missing")
        with tempfile.TemporaryDirectory(prefix="sqlite-stage-", dir=scratch) as directory:
            _, selected = prepare(repo, Path(directory))
        report = {"status": "sources_staged", "selected": sorted(selected), "filtered": FILTERED}
    except run.Stop as error:
        report = {"status": error.status, "error": str(error)}
    except (OSError, ValueError, KeyError, TypeError) as error:
        report = {"status": "error", "error": str(error)}
    report.update(preparation_seconds=round(time.monotonic() - start, 6), execution_seconds=None)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=run.HERE.parents[2])
    parser.add_argument("--scratch", type=Path,
                        default=run.SCRATCH if run.SCRATCH.is_dir() else Path("/dev/shm"))
    parser.add_argument("--check-only", action="store_true", help="verify source pins and selectors only")
    args = parser.parse_args()
    if args.check_only:
        result = check_only(args.repo, args.scratch)
    else:
        result = run.run(args.repo, args.scratch, prepare=prepare, counts=COUNTS,
                         filtered=FILTERED, extra_pins=EXTRA)
    result.update(t225_commit=GATE.revision, t216_commit=REVIEW)
    print(json.dumps(result))
    sys.exit(0 if result["status"] == ("sources_staged" if args.check_only else "passed") else 1)
