"""Offline T217 -> T202 -> T225 fixture with synthetic actors and no production authority."""
import argparse
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
import time

import run

T225 = "469a6f05e791464e929877cc6455165084c5ef75"
ELIGIBILITY = "ce96a86deebbd99f52a50dd8cb1dc6bd562766b8"
T225_LOCK = "ff5bf64ff8acae75d7ca167daeb8c24dbf7bd85c"
CASES = {
    "complete_mock_chain_and_target_controls",
    "artifact_drift",
    "exclusive_expiry",
    "different_approval_aggregate",
}
FILTERED = 9 + 27 + 13 + 3  # execution, evidence, eligibility, original handoffs


def millis(utc):
    delta = datetime.fromisoformat(utc) - datetime(1970, 1, 1, tzinfo=timezone.utc)
    return delta // timedelta(milliseconds=1)


def check_profile(mock, golden):
    def require(ok, field):
        if not ok:
            raise run.Stop("invalid_input", f"mock mismatch: {field}")

    def digest(text):
        return "sha256:" + hashlib.sha256(text.encode()).hexdigest()

    for key in ("repository", "source_revision", "base_revision", "integration_candidate", "check_id"):
        require(mock[key] == golden[key], key)
    require((mock["project"], mock["trust_domain"], mock["head_generation"]) ==
            ("one", "fixture", 7), "request scope")
    require(digest(mock["policy"]) == golden["policy_revision"], "policy")
    require(golden["artifacts"] == [{"id": mock["artifact_id"], "digest": digest(mock["artifact"]),
                                     "size_bytes": len(mock["artifact"].encode())}], "artifact")
    require(golden["provenance"] == {"executor": mock["executor"], "run_id": mock["run_id"]},
            "mock grant")
    roles = [mock[key] for key in ("executor_principal", "worker", "reviewer", "approver")]
    require(len(set(roles)) == 4 and mock["executor"] not in roles and
            all(s.isascii() and s.isprintable() and " " not in s and 0 < len(s) <= 256 for s in roles),
            "mock principals")
    until = millis(golden["valid_until"])
    require(type(mock["clock_ms"]) is int and
            millis(golden["completed_at"]) <= mock["clock_ms"] < until, "clock")
    return until


def stage(repo, work):
    sources = {}
    for name in ("execution", "evidence"):
        commit, blob = run.PINS[name]
        sources[name] = run.local_blob(repo, commit, f"src-tauri/src/optimization/{name}.rs", blob)
        lock = run.local_blob(repo, commit, "src-tauri/Cargo.lock", run.LOCK)
    sources["eligibility"] = run.local_blob(
        repo, T225, "src-tauri/src/optimization/eligibility.rs", ELIGIBILITY)
    # T225 is std-only. Verify its separate application lock without mixing lockfiles.
    run.local_blob(repo, T225, "src-tauri/Cargo.lock", T225_LOCK)
    match = re.search(rb'const GOLDEN: &str = r#"(.*?)"#;', sources["execution"], re.S)
    if not match:
        raise run.Stop("invalid_input", "missing T217 golden result")
    golden = json.loads(match[1])
    data = (run.HERE / "interop.json").read_bytes()
    profile = json.loads(data)
    until = check_profile(profile, golden)

    # Expose T202's existing strict result parser only in the temporary crate.
    sources["evidence"] += b"""
#[cfg(test)]
pub(crate) fn interop_window(raw: &[u8], scope: Scope<'_>) -> (SystemTime, SystemTime) {
    let doc = result_doc(raw, scope).unwrap();
    (doc.start, doc.end)
}
"""
    run.stage(work, sources, lock)
    if sum(data.count(b"#[test]") for data in sources.values()) != FILTERED:
        raise run.Stop("invalid_input", "unexpected count of unselected tests")
    (work / "interop.json").write_bytes(data)
    tests = (run.HERE / "interop.rs").read_bytes()
    names = re.findall(rb"#\[test\]\s+fn (\w+)\(\)", tests)
    if len(names) != len(CASES) or {n.decode() for n in names} != CASES:
        raise run.Stop("invalid_input", "unexpected interop test selection")
    (work / "interop.rs").write_bytes(tests)
    with (work / "handoff.rs").open("ab") as out:
        out.write(b'\ninclude!("interop.rs");\n')
    expected = {f"execution::tests::interop::{name}" for name in CASES}
    return lock, expected, profile, golden, until


def prepare(repo, work):
    return stage(repo, work)[:2]


def check_only(repo, scratch):
    start = time.monotonic()
    try:
        if not shutil.which("git"):
            raise run.Stop("missing_tool", "git")
        if not repo.is_dir() or not scratch.is_dir():
            raise run.Stop("missing_input", "local repository or scratch directory missing")
        with tempfile.TemporaryDirectory(prefix="interop-", dir=scratch) as tmp:
            _, names, profile, golden, until = stage(repo, Path(tmp))
            changes = {"repository": "elsewhere/project", "policy": "old", "artifact": "altered!",
                       "executor_principal": profile["worker"], "clock_ms": until}
            for key, value in changes.items():
                try:
                    check_profile(profile | {key: value}, golden)
                except run.Stop:
                    continue
                raise run.Stop("invalid_input", f"unexpected acceptance of changed {key}")
            report = {"status": "fixture_consistent", "valid_until_ms": until,
                      "mismatches_rejected": list(changes), "selected": sorted(names)}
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
    parser.add_argument("--check-only", action="store_true",
                        help="verify local blobs, stage sources and check fixture data without Rust")
    args = parser.parse_args()
    if args.check_only:
        result = check_only(args.repo, args.scratch)
    else:
        result = run.run(args.repo, args.scratch, prepare=prepare,
                         counts={"interop": len(CASES)}, filtered=FILTERED)
    print(json.dumps(result))
    sys.exit(0 if result["status"] == ("fixture_consistent" if args.check_only else "passed") else 1)
