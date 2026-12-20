"""One disconnected Council shadow observation. No issuer, approval or CI operation."""
import argparse
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bridge
import interop
import run
import shadow_handoff
import shadow_host
import sqlite_fixture

T217 = "1ebf8a45d9d6030d57c1700262d967df6f293d5a"
EXPORTER = "90772e33b12d1fb9d71a3925f70a0bd6b05d6161"
PINS = {"t214": shadow_handoff.T214, "t217": T217, "t216": sqlite_fixture.REVIEW,
        "t225": interop.CHECKPOINT.revision, "t202": run.PINS["evidence"][0]}
MIB = 1 << 20


def stage(repo, work):
    shadow_handoff.stage_adapter(repo, work)
    run.local_blob(repo, PINS["t214"], "src-tauri/Cargo.lock", run.LOCK)
    (work / "exporter.py").write_bytes(run.local_blob(
        repo, T217, "scripts/verification/runner-measurements/exporter.py", EXPORTER))
    # T217 updated the exporter. The execution blob is unchanged.
    sources, lock = bridge.runtime_sources(repo, (T217, run.PINS["execution"][1]))
    (work / "Cargo.lock").write_bytes(lock)
    template = (run.HERE / "Cargo.toml.in").read_text()
    lib = '[lib]\npath = "lib.rs"\ndoctest = false'
    if template.count(lib) != 1:
        raise run.Stop("invalid_input", "manifest")
    (work / "Cargo.toml").write_text(template.replace(
        lib, '[[bin]]\nname = "receipt_harness"\npath = "offline.rs"'))
    sources["cloud_review"] = sqlite_fixture.review_source(repo, work, lock)
    for name, data in sources.items():
        (work / f"{name}.rs").write_bytes(data)
    shutil.copyfile(run.HERE / "offline.rs", work / "offline.rs")
    return lock


def controls(work):
    # Load the reviewed, rehashed modules in the private directory only. T214
    # imports its own siblings. Do not let those module names escape the call.
    path = sys.path[:]
    names = ("adapter", "compare", "shadow", "exporter")
    saved = {key: sys.modules.pop(key) for key in names if key in sys.modules}
    try:
        sys.path.insert(0, str(work))
        import shadow
        import exporter
        if any(Path(sys.modules[k].__file__).resolve() != work / f"{k}.py" for k in names):
            raise run.Stop("invalid_input", "module identity")
        target, synthetic = shadow.request(io.BytesIO(shadow_host.REQUEST))
        _, pins, missing, invalid = shadow.controls(["--repo", str(work)])
        if (target != shadow_host.TARGET or synthetic or pins or invalid
                or tuple(missing) != shadow_host.CONTROLS
                or set(exporter.GROUPS) != set(missing) - {"policy_revision"}):
            raise run.Stop("invalid_input", "incompatible handoff")
        # beab3dc0 has no preflight.Host/control_inputs. No T223 grants exist.
        # Do not invent those interfaces or call export with a fake issuer.
        return {"missing_controls": missing, "runner_records": "missing_preflight_host",
                "runner_gaps": list(exporter.GAPS)}
    finally:
        sys.path[:] = path
        for key in names:
            sys.modules.pop(key, None)
        sys.modules.update(saved)


def document(path):
    # Only explicit regular files. Refuse symlinks, pipes and devices without
    # waiting for a writer. Candidate bytes never become program arguments.
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
        meta = os.fstat(f.fileno())
        if not stat.S_ISREG(meta.st_mode) or not 0 < meta.st_size <= MIB:
            raise run.Stop("invalid_input", "document")
        data = f.read(MIB + 1)
        if len(data) != meta.st_size:
            raise run.Stop("invalid_input", "document changed")
        return data


def submit(work, plan, results):
    if len(results) > 10 or (results and plan is None):
        raise run.Stop("invalid_input", "batch")
    (work / "plan.raw").write_bytes(document(plan) if plan is not None else b"")
    size = 0
    for i, path in enumerate(results):
        data = document(path)
        size += len(data)
        if size > 8 * MIB:
            raise run.Stop("invalid_input", "batch")
        (work / f"result-{i}.raw").write_bytes(data)


def native(binary, work, env, count):
    result = run.command([str(binary), str(count)], work, env, 10, testing=True)
    if result.returncode or result.stderr or not 0 < len(result.stdout) <= 512:
        raise run.Stop("evaluation_failed", "native observation")
    doc = json.loads(result.stdout.decode("ascii"), object_pairs_hook=shadow_host.unique)
    if (type(doc) is not dict or set(doc) != {"t217", "t216", "t202", "t225"}
            or doc["t217"] != "executor_unavailable" or doc["t216"] != "formal_review_required"
            or doc["t202"] not in ("missing_plan", "missing_evidence", "blocked", "invalid_plan")
            or doc["t225"] != "blocked"):
        raise run.Stop("evaluation_failed", "unexpected verdict")
    return doc


def build(work, lock):
    # A caller-selected workspace must not inject Cargo wrappers or a
    # directory toolchain override into this standalone build.
    for parent in (work, *work.parents):
        for name in (".cargo/config", ".cargo/config.toml", "rust-toolchain", "rust-toolchain.toml"):
            if os.path.lexists(parent / name):
                raise run.Stop("invalid_input", "inherited build configuration")
    env = run.tool_environment(work, fixtures=False)
    env["CARGO_PROFILE_DEV_DEBUG"] = "0"
    return run.build(work, env, lock, sqlite_fixture.EXTRA, program=True), env


def evaluate(repo, scratch, target_repo=None, plan=None, results=()):
    start = time.monotonic()
    report = {"status": "missing", "pins": PINS, "authenticated": 0,
              "fallback": "existing_ci_and_review", "rust": "not_run",
              "inspection_seconds": None, "execution_seconds": None}
    try:
        if not repo.is_dir() or not scratch.is_dir():
            raise run.Stop("missing_input", "Git or scratch directory")
        if not shutil.which("git"):
            raise run.Stop("missing_tool", "git")
        with tempfile.TemporaryDirectory(prefix="evaluate-", dir=scratch) as directory:
            work = Path(directory).resolve()
            lock = stage(repo, work)
            submit(work, plan, results)
            inspection = time.monotonic()
            report.update(controls(work))
            # Always withhold unverified controls. A submitted plan is for
            # T202 diagnostics only. Never substitute it for a host plan.
            observed = shadow_host.observe(work, (target_repo or repo).resolve(), {})
            if observed.plan is not None:
                raise run.Stop("invalid_input", "unexpected plan")
            report.update(t214="deferred" if observed.inspected else "target_unavailable",
                          codeql=observed.applicability, result_count=len(results),
                          inspection_seconds=round(time.monotonic() - inspection, 6))
            if observed.inspected:
                report.update(required_checks=observed.checks, missing_evidence=observed.outstanding)

            missing = [name for name in ("rustc", "cargo", "cc") if not shutil.which(name)]
            if missing:
                report["missing_tools"] = missing
                raise run.Stop("missing_tool", "native toolchain")
            binary, env = build(work, lock)
            report["rust"] = "attempted"
            launched = time.monotonic()
            try:
                report.update(native(binary, work, env, len(results)))
            finally:
                report["execution_seconds"] = round(time.monotonic() - launched, 6)
            report.update(status="blocked", rust="evaluated", reason="unknown_target")
    except run.Stop as exc:
        report["reason"] = exc.status
        if exc.status not in ("missing_tool", "missing_input"):
            report["status"] = "blocked"
    except FileNotFoundError:
        report["reason"] = "missing_input"
    except (OSError, ValueError, KeyError, TypeError, ImportError, subprocess.SubprocessError):
        report.update(status="blocked", reason="invalid_input")
    elapsed = time.monotonic() - start
    report["preparation_seconds"] = round(max(0, elapsed - (report["execution_seconds"] or 0)
                                               - (report["inspection_seconds"] or 0)), 6)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--repo", type=Path, default=run.HERE.parents[2],
                        help="offline Studio Git store containing all five pins")
    parser.add_argument("--target-repo", type=Path, help="separate full T229 Git store")
    parser.add_argument("--scratch", type=Path, default=Path("/dev/shm"))
    parser.add_argument("--plan", type=Path, help="untrusted bare v1 plan")
    parser.add_argument("--result", type=Path, action="append", default=[], help="one raw v1 result")
    args = parser.parse_args()
    report = evaluate(args.repo, args.scratch, args.target_repo, args.plan, args.result)
    print(json.dumps(report, sort_keys=True))
    sys.exit({"missing": 2, "blocked": 3}[report["status"]])
