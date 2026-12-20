"""Stage the offline T214 evidence bridge or run only its new Rust selectors."""
import argparse
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
import time

import interop
import run

T214 = "048711c1281f30b01fe1bac2909250ddf8cd9a41"
T199 = "8190d326fa1348724210f754a79a8094839ee63b"
ENVELOPES = {
    "adapter": (T214, "scripts/verification/council/adapter.py",
                "89b1d42124c0de2f54314140dc3d130680d2a07d"),
    "plan": (T214, "scripts/verification/council/examples/plan.json",
             "b7aed398cf4afb6a0cab563bc97836c0cd383430"),
    "deferred": (T214, "scripts/verification/council/examples/deferred.json",
                 "45db843e91afc79cafdb9048839fb6636e585cfa"),
    "plan_schema": (T199, "docs/verification/v1/plan.schema.json",
                    "6a1832481a8a4d4d1fc4305edb8dea4c5e160648"),
    "result_schema": (T199, "docs/verification/v1/result.schema.json",
                      "355532f83b532a6de6250c40aa35793efc9f1c86"),
    "result": (T199, "docs/verification/v1/examples/result.json",
               "0770202cec86c1e292386e8fff2542ea3703b1f3"),
}
CASES = {
    "bare_envelopes_without_capabilities",
    "complete_authenticated_batch",
    "altered_incomplete_or_duplicate_submission",
    "revoked_or_wrong_grant",
    "missing_or_nonindependent_approval",
    "authenticated_failure_survives_omission",
    "independent_failure_survives_missing_results",
    "lost_ack_never_predicts",
}
FILTERED = interop.CHECKPOINT.filtered


def runtime_sources(repo, execution):
    """Share the runtime handoff without coupling independent test or commit selections."""
    sources = {}
    for module in ("execution", "evidence"):
        commit, blob = execution if module == "execution" else run.PINS[module]
        sources[module] = run.local_blob(
            repo, commit, f"src-tauri/src/optimization/{module}.rs", blob)
        lock = run.local_blob(repo, commit, "src-tauri/Cargo.lock", run.LOCK)
    gate = interop.CHECKPOINT
    sources["eligibility"] = run.local_blob(
        repo, gate.revision, "src-tauri/src/optimization/eligibility.rs", gate.blob)
    run.local_blob(repo, gate.revision, "src-tauri/Cargo.lock", interop.T225_LOCK)

    # Let the original strict T202 parser supply the validity interval in
    # normal builds too. Keep authenticated bytes and decisions private.
    sources["evidence"] += b"""
pub(crate) fn bridge_window(raw: &[u8], scope: Scope<'_>) -> Option<(SystemTime, SystemTime)> {
    result_doc(raw, scope).map(|doc| (doc.start, doc.end))
}
"""
    sources["bridge"] = (run.HERE / "bridge.rs").read_bytes()
    return sources, lock


def prepare(repo, work):
    """Stage private siblings for the trusted embedding and test-only includes."""
    docs = {name: run.local_blob(repo, *pin) for name, pin in ENVELOPES.items()}
    for name in ("plan", "result"):
        schema = json.loads(docs[f"{name}_schema"])
        example = json.loads(docs[name])
        if (example["schema_version"] != 1 or set(example) != set(schema["required"])
                or schema["additionalProperties"] is not False):
            raise run.Stop("invalid_input", "unexpected sample envelope")
    for name in ("plan", "result", "deferred"):
        (work / f"{name}.json").write_bytes(docs[name])

    for commit in (T214, T199):
        run.local_blob(repo, commit, "src-tauri/Cargo.lock", run.LOCK)
    sources, lock = runtime_sources(repo, run.PINS["execution"])
    run.stage(work, sources, lock)
    tests = (run.HERE / "bridge_tests.rs").read_bytes()
    names = re.findall(rb"#\[test\]\s+fn (\w+)\(\)", tests)
    if (sum(data.count(b"#[test]") for data in sources.values()) != FILTERED
            or len(names) != len(CASES) or {name.decode() for name in names} != CASES):
        raise run.Stop("invalid_input", "unexpected test selection")
    (work / "bridge_tests.rs").write_bytes(tests)
    with (work / "handoff.rs").open("ab") as handoff:
        handoff.write(b'\ninclude!("bridge_tests.rs");\n')
    return lock, {f"execution::tests::bridge_tests::{name}" for name in CASES}


def check_only(repo, scratch):
    start = time.monotonic()
    try:
        if not shutil.which("git"):
            raise run.Stop("missing_tool", "git")
        if not repo.is_dir() or not scratch.is_dir():
            raise run.Stop("missing_input", "missing offline inputs")
        with tempfile.TemporaryDirectory(prefix="bridge-", dir=scratch) as tmp:
            _, selectors = prepare(repo, Path(tmp))
        report = {"status": "prepared", "selectors": sorted(selectors)}
    except run.Stop as error:
        report = {"status": error.status}
    except (OSError, ValueError, KeyError):
        report = {"status": "error"}
    report.update(preparation_seconds=round(time.monotonic() - start, 6), execution_seconds=None)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=run.HERE.parents[2])
    parser.add_argument("--scratch", type=Path, default=Path("/dev/shm"))
    parser.add_argument("--check-only", action="store_true", help="stage only, no Rust execution")
    options = parser.parse_args()
    if options.check_only:
        report = check_only(options.repo, options.scratch)
    else:
        report = run.run(options.repo, options.scratch, prepare=prepare,
                         counts={"bridge": len(CASES)}, filtered=FILTERED)
        report.pop("error", None)
    print(json.dumps(report))
    sys.exit(0 if report["status"] == ("prepared" if options.check_only else "passed") else 1)
