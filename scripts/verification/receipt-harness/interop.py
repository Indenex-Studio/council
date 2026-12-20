"""Offline T217 -> T202 -> T225 fixture with synthetic actors and no production authority."""
import argparse
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from functools import partial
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


@dataclass(frozen=True)
class Contract:
    adapter: str
    revision: str
    blob: str
    filtered: int
    cases: frozenset[str]


FROZEN = Contract("frozen", T225, ELIGIBILITY, FILTERED, frozenset(CASES))
CHECKPOINT = Contract(
    "checkpoint", "1ef457e53618244563b11cb239f9a64f2848966b",
    "b9050610d609822c01a855e45ec354589fac88fe", 9 + 27 + 19 + 3,
    frozenset({"matching_checkpoints_require_next_ack", "missing_or_divergent_history_blocks",
               "lost_or_stale_ack_cannot_predict", "previous_prediction_cannot_replace_fresh_evidence"}),
)


def check_records(profile, records):
    """Check the independent mock inputs only. The Rust gate owns the decision."""
    def valid(record):
        return (isinstance(record, dict)
                and all(record.get(k) == profile[k] for k in ("project", "trust_domain", "repository"))
                and all(type(record.get(k)) is int and 0 < record[k] < 2**64
                        for k in ("epoch", "revision")))

    host, journal, ack = (records.get(k) for k in ("host", "journal", "ack"))
    if not valid(host) or not valid(journal) or host != journal:
        raise run.Stop("invalid_input", "missing or mismatched scope checkpoints")
    if not valid(ack) or ack["epoch"] != host["epoch"] or ack["revision"] != host["revision"] + 1:
        raise run.Stop("invalid_input", "missing or mismatched acknowledgement")


def check_faults(profile, records):
    faults = {
        "missing_host": {"host": None},
        "lost_journal": {"journal": None},
        "foreign_scope": {"journal": records["journal"] | {"project": "foreign"}},
        "reset_epoch": {"journal": records["journal"] | {"epoch": 0}},
        "rolled_back": {"host": records["host"] | {"revision": 2}},
        "lost_ack": {"ack": None},
        "stale_ack": {"ack": records["ack"] | {"revision": records["host"]["revision"]}},
        "skipped_revision": {"ack": records["ack"] | {"revision": records["ack"]["revision"] + 1}},
        "wrong_epoch": {"ack": records["ack"] | {"epoch": records["ack"]["epoch"] + 1}},
        "foreign_ack": {"ack": records["ack"] | {"trust_domain": "foreign"}},
    }
    for name, patch in faults.items():
        try:
            check_records(profile, records | patch)
        except run.Stop:
            continue
        raise run.Stop("invalid_input", f"fixture accepted {name}")
    return list(faults)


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


def stage(repo, work, contract=FROZEN):
    sources = {}
    for name in ("execution", "evidence"):
        commit, blob = run.PINS[name]
        sources[name] = run.local_blob(repo, commit, f"src-tauri/src/optimization/{name}.rs", blob)
        lock = run.local_blob(repo, commit, "src-tauri/Cargo.lock", run.LOCK)
    sources["eligibility"] = run.local_blob(
        repo, contract.revision, "src-tauri/src/optimization/eligibility.rs", contract.blob)
    # T225 is std-only. Verify its separate application lock without mixing lockfiles.
    run.local_blob(repo, contract.revision, "src-tauri/Cargo.lock", T225_LOCK)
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
    if sum(data.count(b"#[test]") for data in sources.values()) != contract.filtered:
        raise run.Stop("invalid_input", "unexpected count of unselected tests")
    (work / "interop.json").write_bytes(data)
    tests = (run.HERE / "interop.rs").read_bytes()
    storage = (run.HERE / f"{contract.adapter}.rs").read_bytes()
    if contract == CHECKPOINT:
        data = (run.HERE / "checkpoint.json").read_bytes()
        check_records(profile, json.loads(data))
        (work / "checkpoint.json").write_bytes(data)
    (work / "storage.rs").write_bytes(storage)
    names = re.findall(rb"#\[test\]\s+fn (\w+)\(\)", tests + storage)
    if len(names) != len(contract.cases) or {n.decode() for n in names} != contract.cases:
        raise run.Stop("invalid_input", "unexpected interop test selection")
    (work / "interop.rs").write_bytes(tests)
    with (work / "handoff.rs").open("ab") as out:
        out.write(b'\ninclude!("interop.rs");\n')
    expected = {f"execution::tests::interop::{name}" for name in contract.cases}
    return lock, expected, profile, golden, until


def prepare(repo, work, contract=FROZEN):
    return stage(repo, work, contract)[:2]


def check_only(repo, scratch, contract=FROZEN):
    start = time.monotonic()
    try:
        if not shutil.which("git"):
            raise run.Stop("missing_tool", "git")
        if not repo.is_dir() or not scratch.is_dir():
            raise run.Stop("missing_input", "local repository or scratch directory missing")
        with tempfile.TemporaryDirectory(prefix="interop-", dir=scratch) as tmp:
            _, names, profile, golden, until = stage(repo, Path(tmp), contract)
            if contract == CHECKPOINT:
                records = json.loads((Path(tmp) / "checkpoint.json").read_bytes())
                rejected = check_faults(profile, records)
            else:
                changes = {"repository": "elsewhere/project", "policy": "old", "artifact": "altered!",
                           "executor_principal": profile["worker"], "clock_ms": until}
                for key, value in changes.items():
                    try:
                        check_profile(profile | {key: value}, golden)
                    except run.Stop:
                        continue
                    raise run.Stop("invalid_input", f"unexpected acceptance of changed {key}")
                rejected = list(changes)
            report = {"status": "fixture_consistent", "valid_until_ms": until,
                      "mismatches_rejected": rejected, "selected": sorted(names)}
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
    parser.add_argument("--checkpoint", action="store_true",
                        help="use T225 1ef457e5 with the checkpoint and acknowledgement contract")
    args = parser.parse_args()
    contract = CHECKPOINT if args.checkpoint else FROZEN
    if args.check_only:
        result = check_only(args.repo, args.scratch, contract)
    else:
        label = "checkpoint" if args.checkpoint else "interop"
        result = run.run(args.repo, args.scratch, prepare=partial(prepare, contract=contract),
                         counts={label: len(contract.cases)}, filtered=contract.filtered)
    result.update(contract=contract.adapter, t225_commit=contract.revision, t225_blob=contract.blob)
    print(json.dumps(result))
    sys.exit(0 if result["status"] == ("fixture_consistent" if args.check_only else "passed") else 1)
