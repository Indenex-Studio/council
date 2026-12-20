"""Exercise the T214 metadata handoff or select only the new offline Rust tests."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bridge
import run
import shadow_host as host

T214 = "beab3dc043bea1876646ff53ac607a363ee48b2e"
PINS = {
    "SHADOW.md": "9e33863741421d7a75a97b5f0035f8082ed6f33e",
    "shadow.py": "c9fe71d876788b40e99406106420f06930d40a7a",
    "adapter.py": bridge.ENVELOPES["adapter"][2],
    "compare.py": "95f719c7c2196ef789e6f09aad54e565d242f866",
    "examples/t208-input.json": "ed3aa8d7f238b4582c741f67f687de91a0c6b24c",
    "examples/t208-output.json": "8761087be8c6480298bc15a0a89b665cdb0c3de3",
}
CASES = {"exact_plan_and_separate_results", "missing_profile_preserves_authenticated_failure"}


def stage_adapter(repo, work):
    sources = {name: run.local_blob(repo, T214, "scripts/verification/council/" + name, blob)
               for name, blob in PINS.items()}
    for name in ("adapter.py", "compare.py", "shadow.py"):
        (work / name).write_bytes(sources[name])
    (work / "shadow_host.py").write_bytes((run.HERE / "shadow_host.py").read_bytes())
    return sources


def prepare(repo, work):
    """Private runtime crate. Test selection excludes every earlier suite."""
    lock, _ = bridge.prepare(repo, work)
    stage_adapter(repo, work)
    rust = (run.HERE / "shadow.rs").read_bytes()
    names = re.findall(rb"#\[test\]\s+fn (\w+)\(\)", rust)
    if len(names) != len(CASES) or {n.decode() for n in names} != CASES:
        raise run.Stop("invalid_input", "unexpected shadow test selection")
    (work / "shadow.rs").write_bytes(rust)
    with (work / "lib.rs").open("a") as lib:
        lib.write("mod shadow;\n")
    return lock, {f"shadow::tests::{name}" for name in CASES}


def inspect(repo, target_repo, scratch):
    start = time.monotonic()
    launched = None
    try:
        with tempfile.TemporaryDirectory(prefix="shadow-", dir=scratch) as directory:
            work = Path(directory).resolve()
            stage_adapter(repo, work)
            launched = time.monotonic()
            # This CLI has no authority to supply control digests.
            result = host.observe(work, target_repo.resolve(), {})
            if not result.inspected or result.plan is not None or result.missing != host.CONTROLS:
                raise run.Stop("invalid_input", "unverified metadata")
            report = {
                "status": "deferred", "verified_tree": host.TREE, "commit": host.T229,
                "missing_pins": result.missing, "required_checks": result.checks,
                "codeql_applicability": result.applicability, "missing_evidence": result.outstanding,
                "authenticated": 0, "fallback": "existing_ci_and_review",
            }
    except run.Stop as error:
        report = {"status": error.status}
    except (OSError, ValueError, KeyError):
        report = {"status": "error"}
    report.update(preparation_seconds=round((launched or time.monotonic()) - start, 6),
                  inspection_seconds=None if launched is None else round(time.monotonic() - launched, 6))
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=run.HERE.parents[2],
                        help="local Git store containing the reviewed adapter pins")
    parser.add_argument("--target-repo", type=Path, help="complete Git store containing T229")
    parser.add_argument("--scratch", type=Path, default=Path("/dev/shm"))
    parser.add_argument("--tests", action="store_true", help="two Rust selectors, no target inspection")
    options = parser.parse_args()
    if options.tests:
        report = run.run(options.repo, options.scratch, prepare=prepare,
                         counts={"shadow": len(CASES)}, filtered=bridge.FILTERED + len(bridge.CASES))
        report.pop("error", None)
    else:
        report = inspect(options.repo, options.target_repo or options.repo, options.scratch)
    print(json.dumps(report))
    sys.exit({"passed": 0, "deferred": 2}.get(report["status"], 1))
