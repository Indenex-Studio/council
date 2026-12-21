"""Council pilot: observe an offline ``cargo test --lib`` baseline and controlled failures.

Opt-in and observation-only. Nothing here runs unless someone starts this file by
hand, it is not wired into CI, and its report grants no approval and no authority
to skip any existing check.

What one run does, always with argument lists (never a shell):

1. Clones the repository into a private scratch folder and checks out one pinned
   commit (the *clean reference*). The reference is never edited, and the report
   says whether it was still clean at the end.
2. Runs ``cargo test --lib --frozen --offline -j 1`` there at the lowest CPU
   priority. Ignored tests (the real-CLI ones) are never requested.
3. In a second, disposable clone, appends one test-only module whose single test
   always fails an assertion, and runs the same command.
4. Optionally replays a historical fix: the fix commit's file with its production
   part taken from the parent commit, so the fix's regression test must fail.

Every run is classified so that a missing dependency or tool is never mistaken
for a detected test failure. When the reference cannot be built, the later cases
are reported as blocked instead of being attempted.

    python3 -IB scripts/verification/council_pilot/rust_cases.py fixture
    python3 -IB scripts/verification/council_pilot/rust_cases.py council --repo .

``fixture`` uses a generated crate with no dependencies and takes seconds.
``council`` builds Council's backend once (one job) and can take a long time.
Exit status: 0 expected observations, 1 unexpected, 2 blocked, 64 usage.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

SCHEMA = "council-pilot/rust-cases/1"
AUTHORITY = "observation-only: no approval, no skip authority, not part of CI"
PINNED_COMMIT = "1cee260885621c2fb770e4082576cfd2cd09b4cd"

# Cargo's own command. Nothing a caller passes can add --ignored or a network option.
CARGO_TEST = ("cargo", "test", "--lib", "--frozen", "--offline", "-j", "1")
# Passed through to cargo when set. Proxy and credential variables are never passed.
ENV_PASSTHROUGH = ("PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN",
                   "PKG_CONFIG_PATH", "TMPDIR", "LANG", "LC_ALL")
ENV_FIXED = {"CARGO_NET_OFFLINE": "true", "CARGO_BUILD_JOBS": "1", "CARGO_INCREMENTAL": "0",
             "CARGO_TERM_COLOR": "never", "RUSTUP_AUTO_INSTALL": "0"}

INJECTED_MODULE = "council_pilot_injected"
INJECTED_TEST = f"{INJECTED_MODULE}::controlled_assertion_failure"
INJECTED_SOURCE = f"""
#[cfg(test)]
mod {INJECTED_MODULE} {{
    #[test]
    fn controlled_assertion_failure() {{
        assert_eq!(2 + 2, 5, "council-pilot controlled failure");
    }}
}}
"""
TEST_MODULE_MARKER = "\n#[cfg(test)]\nmod tests"
MISSING_CARGO = "error: cargo was not found on the PATH given to the run"

# Outcomes. Only the first two say anything about the tests themselves.
PASSED = "passed"
TEST_FAILURE = "test_failure"
ENVIRONMENT = "dependency_or_tool_failure"
BUILD_FAILURE = "build_failure"
INDETERMINATE = "indeterminate"
BLOCKED = "blocked"

RESULT_LINE = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; "
    r"(\d+) measured; (\d+) filtered out", re.M)
TEST_LINE = re.compile(r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED|ignored)\b", re.M)

# Checked only when no test result reports a failure. First match wins.
ENVIRONMENT_MARKERS = (
    ("offline_dependency_unavailable", (
        "--offline was specified", "you're using offline mode", "offline mode",
        "failed to download", "unable to update registry", "failed to get `",
        "no matching package named", "failed to load source for dependency",
        "attempting to make an http request", "failed to query replaced source",
        "can't checkout from", "failed to fetch")),
    ("lockfile_out_of_date", (
        "needs to be updated but --frozen", "needs to be updated but --locked",
        "cannot create the lock file", "cannot update the lock file")),
    ("system_library_missing", (
        "pkg-config search path", "could not find system library", "pkg_config_path",
        "pkg-config command could not be found", "unable to find libclang",
        "failed to run custom build command")),
    ("toolchain_unavailable", (
        "linker `cc` not found", "is not installed for the toolchain", "rustup could not choose",
        "requires rustc", "is not supported by the following package", "no such command",
        "can't find crate for `std`", "could not find `cargo.toml`", "no space left on device")),
)
TOOL_MARKERS = ("'cargo': no such file or directory", "failed to execute cargo",
                "cargo: command not found", "cargo: not found", "'cargo': permission denied")
COMPILE_MARKERS = ("error: could not compile", "error[e", "error: aborting due to")


def classify(exit_code, output, timed_out=False, launch_error=None):
    """Turn one cargo run into an outcome. Pure: takes text, runs nothing."""
    text = output or ""
    counts = {"passed": 0, "failed": 0, "ignored": 0, "filtered_out": 0}
    results = RESULT_LINE.findall(text)
    for _, passed, failed, ignored, _measured, filtered in results:
        counts["passed"] += int(passed)
        counts["failed"] += int(failed)
        counts["ignored"] += int(ignored)
        counts["filtered_out"] += int(filtered)
    names = {"ok": [], "FAILED": [], "ignored": []}
    for name, status in TEST_LINE.findall(text):
        names[status].append(name)
    report = {"exit_code": exit_code, "counts": counts, "result_lines": len(results),
              "failed_tests": sorted(names["FAILED"]), "passed_tests": sorted(names["ok"])}

    def done(outcome, reason):
        return dict(report, outcome=outcome, reason=reason)

    if launch_error:
        return done(ENVIRONMENT, "tool_not_runnable")
    if timed_out:
        return done(INDETERMINATE, "timed_out")
    reported_failure = counts["failed"] > 0 or any(r[0] == "FAILED" for r in results)
    if exit_code == 0:
        if results and not reported_failure:
            return done(PASSED, "all_tests_passed")
        return done(INDETERMINATE, "exit_zero_without_clean_result")
    if reported_failure:
        return done(TEST_FAILURE, "test_harness_reported_failures")
    lowered = text.lower()
    # nice, ionice and rustup proxies report a program they could not start this way.
    if exit_code in (126, 127) or any(marker in lowered for marker in TOOL_MARKERS):
        return done(ENVIRONMENT, "tool_not_runnable")
    for reason, markers in ENVIRONMENT_MARKERS:
        if any(marker in lowered for marker in markers):
            return done(ENVIRONMENT, reason)
    if any(marker in lowered for marker in COMPILE_MARKERS):
        return done(BUILD_FAILURE, "compile_error")
    if results or names["ok"] or "running " in lowered:
        return done(INDETERMINATE, "test_binary_ended_without_result")
    return done(INDETERMINATE, "unrecognized_failure")


def priority_prefix(which=shutil.which):
    """Lowest CPU priority, and idle I/O class where the tools exist."""
    prefix = []
    if which("nice"):
        prefix += ["nice", "-n", "19"]
    if which("ionice"):
        prefix += ["ionice", "-c", "3"]
    return prefix


def cargo_argv(test_filter=None, which=shutil.which):
    argv = priority_prefix(which) + list(CARGO_TEST)
    if test_filter:
        if not re.fullmatch(r"[A-Za-z0-9_:]+", test_filter):
            raise ValueError("test filter must be a plain test path")
        argv += ["--", "--exact", test_filter]
    return argv


def cargo_env(target_dir, environ=None):
    environ = os.environ if environ is None else environ
    env = {name: environ[name] for name in ENV_PASSTHROUGH if name in environ}
    env.update(ENV_FIXED)
    env["CARGO_TARGET_DIR"] = str(target_dir)
    return env


def sanitize(value, replacements):
    """Replace machine paths in strings anywhere inside a JSON-like value."""
    if isinstance(value, str):
        for path, label in replacements:
            if path:
                value = value.replace(path, label)
        return value
    if isinstance(value, list):
        return [sanitize(item, replacements) for item in value]
    if isinstance(value, dict):
        return {key: sanitize(item, replacements) for key, item in value.items()}
    return value


def diagnostics(output, limit=8, width=240):
    """The few lines that explain a failure: cargo errors and failed assertions."""
    keep = []
    for line in (output or "").splitlines():
        stripped = line.strip()
        lowered = stripped.lower()
        if (stripped.startswith(("error", "Caused by:", "assertion ", "test result:"))
                or " panicked at " in stripped or "offline" in lowered
                or any(marker in lowered for marker in TOOL_MARKERS)):
            if stripped not in keep:
                keep.append(stripped[:width])
        if len(keep) >= limit:
            break
    return keep


def run(argv, cwd, env=None, timeout=None):
    """Run one argument list. Returns (exit_code, combined output, timed_out, launch_error)."""
    try:
        process = subprocess.Popen(
            argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, text=True, errors="replace", start_new_session=True)
    except OSError as error:
        return None, "", False, type(error).__name__
    try:
        output, _ = process.communicate(timeout=timeout)
        return process.returncode, output, False, None
    except subprocess.TimeoutExpired:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        output, _ = process.communicate()
        return process.returncode, output, True, None


def git_env(environ=None):
    """The caller's environment without any GIT_* variable.

    GIT_DIR, GIT_WORK_TREE, GIT_INDEX_FILE and the like would point git at the caller's
    repository instead of the folder each command is run in.
    """
    environ = os.environ if environ is None else environ
    env = {name: value for name, value in environ.items() if not name.startswith("GIT_")}
    env.update(GIT_TERMINAL_PROMPT="0", GIT_OPTIONAL_LOCKS="0")
    return env


def git(args, cwd):
    code, output, _, error = run(["git", *args], cwd, git_env())
    if error or code != 0:
        raise RuntimeError(f"git {args[0]} failed: {error or output.strip()[:300]}")
    return output.strip()


def isolated_checkout(repo, commit, dest):
    """A private clone at one commit. The source repository is only read."""
    git(["clone", "--quiet", "--no-hardlinks", "--no-checkout", "--", str(repo), str(dest)],
        Path(repo))
    git(["checkout", "--quiet", "--detach", commit], dest)
    return git(["rev-parse", "HEAD"], dest)


def clean_state(checkout, commit):
    head = git(["rev-parse", "HEAD"], checkout)
    dirty = git(["status", "--porcelain", "--untracked-files=all"], checkout)
    return {"head_matches": head == commit, "worktree_clean": dirty == "",
            "tree": git(["rev-parse", "HEAD^{tree}"], checkout)}


def inject_failure(checkout, lib_path):
    """Append the always-failing test module to a disposable checkout's library root."""
    target = Path(checkout) / lib_path
    source = target.read_text()
    if INJECTED_MODULE in source:
        raise RuntimeError("injection already present")
    target.write_text(source.rstrip("\n") + "\n" + INJECTED_SOURCE)


def splice_regression(parent_source, fixed_source):
    """Production code from before the fix, tests from the fix. None if the layout differs."""
    if parent_source.count(TEST_MODULE_MARKER) != 1 or fixed_source.count(TEST_MODULE_MARKER) != 1:
        return None
    production = parent_source.split(TEST_MODULE_MARKER)[0]
    tests = fixed_source.split(TEST_MODULE_MARKER)[1]
    if production == fixed_source.split(TEST_MODULE_MARKER)[0]:
        return None
    return production + TEST_MODULE_MARKER + tests


@dataclass(frozen=True)
class Historical:
    fix: str            # commit that fixed the failure and added regression coverage
    path: str           # the one file it changed, production code and tests together
    test: str           # full path of the regression test
    summary: str


@dataclass(frozen=True)
class Plan:
    name: str
    repo: Path
    commit: str
    crate_dir: str      # folder holding Cargo.toml, relative to the repository root
    lib_path: str       # library root, relative to the repository root
    historical: Historical | None = None
    timeout: int = 2700


COUNCIL_HISTORICAL = Historical(
    fix="e1f5cdf15970dd82ceb0dff5d2b47af7e5453799",
    path="src-tauri/src/projects/cloud_rescue.rs",
    test="projects::cloud_rescue::tests::a_patch_is_read_from_between_the_markers_only",
    summary="Accept indented outer fences around cloud patches (#74): extract_patch dropped or "
            "kept the wrong fence lines; the fix added assertions to the existing test.")


def council_plan(repo, commit=PINNED_COMMIT, historical=True, timeout=2700):
    return Plan("council", Path(repo).resolve(), commit, "src-tauri", "src-tauri/src/lib.rs",
                COUNCIL_HISTORICAL if historical else None, timeout)


class Session:
    """One scratch folder, one shared build folder, any number of cases."""

    def __init__(self, plan, scratch, environ=None, clock=time.monotonic):
        self.plan, self.scratch, self.clock = plan, Path(scratch), clock
        self.target = self.scratch / "target"
        self.env = cargo_env(self.target, environ)
        self.cases = []

    def case(self, name, commit, prepare=None, test_filter=None):
        """Check out, optionally edit, run cargo, classify. Setup time is counted."""
        started = self.clock()
        checkout = self.scratch / name
        record = {"case": name, "commit": commit}
        try:
            isolated_checkout(self.plan.repo, commit, checkout)
            note = prepare(checkout) if prepare else None
        except (RuntimeError, OSError) as error:
            record.update(outcome=BLOCKED, reason="setup_failed", detail=str(error)[:300],
                          setup_seconds=round(self.clock() - started, 3))
            self.cases.append(record)
            return record, checkout
        if note:
            record.update(outcome=BLOCKED, reason=note,
                          setup_seconds=round(self.clock() - started, 3))
            self.cases.append(record)
            return record, checkout
        argv = cargo_argv(test_filter)
        ran = self.clock()
        if shutil.which("cargo", path=self.env.get("PATH", "")) is None:
            # Never hand a missing cargo to nice or ionice: their error would hide the cause.
            code, output, timed_out, launch_error = None, MISSING_CARGO, False, "cargo_not_found"
        else:
            code, output, timed_out, launch_error = run(
                argv, checkout / self.plan.crate_dir, self.env, self.plan.timeout)
        ended = self.clock()
        result = classify(code, output, timed_out, launch_error)
        passed = result.pop("passed_tests")
        record.update(result, argv=argv, cwd=self.plan.crate_dir,
                      setup_seconds=round(ran - started, 3), run_seconds=round(ended - ran, 3),
                      wall_seconds=round(ended - started, 3), diagnostics=diagnostics(output))
        record["_passed_tests"] = passed
        self.cases.append(record)
        return record, checkout

    def blocked(self, name, reason):
        self.cases.append({"case": name, "outcome": BLOCKED, "reason": reason})


def regress(plan, historical):
    def prepare(checkout):
        try:
            parent = git(["show", f"{historical.fix}^:{historical.path}"], checkout) + "\n"
            fixed = git(["show", f"{historical.fix}:{historical.path}"], checkout) + "\n"
        except RuntimeError:
            return "history_unavailable"
        spliced = splice_regression(parent, fixed)
        if spliced is None:
            return "unsupported_file_layout"
        (Path(checkout) / historical.path).write_text(spliced)
        return None
    return prepare


def observe(plan, scratch, environ=None, extra=None):
    """Run every case of a plan and return the sanitized report."""
    started = time.monotonic()
    session = Session(plan, scratch, environ)
    reference, reference_dir = session.case("reference", plan.commit)
    baseline_ok = reference["outcome"] in (PASSED, TEST_FAILURE)
    known_failures = set(reference.get("failed_tests", []))

    if baseline_ok:
        injected, _ = session.case("injected", plan.commit,
                                   lambda checkout: inject_failure(checkout, plan.lib_path))
        if injected["outcome"] != BLOCKED:
            injected["expected_failed_tests"] = sorted(known_failures | {INJECTED_TEST})
            injected["detected"] = (
                injected["outcome"] == TEST_FAILURE
                and injected["failed_tests"] == injected["expected_failed_tests"]
                and injected["counts"]["passed"] == reference["counts"]["passed"])
    else:
        session.blocked("injected", f"reference_{reference['outcome']}")

    historical = plan.historical
    if historical and baseline_ok:
        record, _ = session.case("historical", historical.fix, regress(plan, historical),
                                 historical.test)
        if record["outcome"] != BLOCKED:
            record["expected_failed_tests"] = [historical.test]
            record["detected"] = (record["outcome"] == TEST_FAILURE
                                  and record["failed_tests"] == [historical.test])
            record["reference_passes_regression_test"] = (
                historical.test in reference.get("_passed_tests", []))
    elif historical:
        session.blocked("historical", f"reference_{reference['outcome']}")
    if extra:
        extra(session)

    try:
        reference_state = clean_state(reference_dir, plan.commit)
    except RuntimeError as error:
        reference_state = {"error": str(error)[:200]}
    for record in session.cases:
        record.pop("_passed_tests", None)

    by_name = {record["case"]: record for record in session.cases}
    if reference["outcome"] in (ENVIRONMENT, BLOCKED):
        status = "blocked"
    elif (reference["outcome"] == PASSED and by_name["injected"].get("detected")
          and by_name.get("historical", {"detected": True}).get("detected")
          and reference_state.get("worktree_clean") and reference_state.get("head_matches")):
        status = "expected"
    else:
        status = "unexpected"
    report = {
        "schema": SCHEMA, "authority": AUTHORITY, "plan": plan.name, "status": status,
        "commit": plan.commit, "crate_dir": plan.crate_dir,
        "command": list(CARGO_TEST),
        "environment_passed": sorted(name for name in session.env if name in ENV_PASSTHROUGH),
        "environment_set": dict(ENV_FIXED, CARGO_TARGET_DIR="<scratch>/target"),
        # Same restricted environment as the builds, so a probe can never fetch a toolchain.
        "toolchain": {tool: run([tool, "--version"], scratch, session.env, 60)[1].strip()
                      or "unavailable" for tool in ("cargo", "rustc")},
        "historical": None if not historical else {
            "fix_commit": historical.fix, "path": historical.path, "test": historical.test,
            "summary": historical.summary},
        "reference_clean_after": reference_state,
        "cases": session.cases,
        "wall_seconds_including_setup": round(time.monotonic() - started, 3),
    }
    replacements = [(str(Path(scratch)), "<scratch>"), (str(plan.repo), "<repo>")]
    for name in ("CARGO_HOME", "RUSTUP_HOME", "HOME"):
        if session.env.get(name):
            replacements.append((session.env[name], f"<{name.lower()}>"))
    return sanitize(report, replacements)


# --- the tiny fixture: a generated crate with no dependencies and a two-commit history ---

FIXTURE_NAME = "council-pilot-fixture"
FIXTURE_MANIFEST = f'[package]\nname = "{FIXTURE_NAME}"\nversion = "0.0.0"\nedition = "2021"\n\n[workspace]\n'
FIXTURE_LOCK = ("# This file is automatically @generated by Cargo.\n"
                "# It is not intended for manual editing.\nversion = 3\n\n"
                f'[[package]]\nname = "{FIXTURE_NAME}"\nversion = "0.0.0"\n')
FIXTURE_TESTS_V1 = """
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_at_one_hundred() {
        assert_eq!(clamp_percent(150), 100);
    }

    #[test]
    #[ignore]
    fn stands_in_for_a_real_cli_test() {
        panic!("ignored tests must never run");
    }
"""
FIXTURE_V1 = ("pub fn clamp_percent(value: i64) -> i64 {\n    value.min(100)\n}\n"
              + FIXTURE_TESTS_V1 + "}\n")
FIXTURE_V2 = ("pub fn clamp_percent(value: i64) -> i64 {\n    value.clamp(0, 100)\n}\n"
              + FIXTURE_TESTS_V1
              + "\n    #[test]\n    fn negative_is_zero() {\n"
                "        assert_eq!(clamp_percent(-5), 0);\n    }\n}\n")
ABSENT_CRATE = "council-pilot-absent-crate"
GIT_IDENTITY = ["-c", "user.name=council-pilot", "-c", "user.email=council-pilot@invalid",
                "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]


def write_fixture(root):
    """Create the fixture repository. Returns (pinned commit, Historical)."""
    root = Path(root)
    (root / "src").mkdir(parents=True)
    (root / "Cargo.toml").write_text(FIXTURE_MANIFEST)
    (root / "Cargo.lock").write_text(FIXTURE_LOCK)
    git(["init", "--quiet", "--initial-branch=fixture"], root)
    commits = []
    for message, source in (("clamp percent", FIXTURE_V1), ("fix negative percent", FIXTURE_V2)):
        (root / "src" / "lib.rs").write_text(source)
        git(["add", "--all"], root)
        git([*GIT_IDENTITY, "commit", "--quiet", "--no-verify", "-m", message], root)
        commits.append(git(["rev-parse", "HEAD"], root))
    return commits[1], Historical(commits[1], "src/lib.rs", "tests::negative_is_zero",
                                  "fixture: negative values were not clamped to zero")


def require_absent_dependency(checkout):
    """Make a disposable checkout need a registry crate that no cache can hold."""
    checkout = Path(checkout)
    with open(checkout / "Cargo.toml", "a") as manifest:
        manifest.write(f'\n[dependencies]\n{ABSENT_CRATE} = "=0.0.0"\n')
    (checkout / "Cargo.lock").write_text(
        FIXTURE_LOCK + f'dependencies = [\n "{ABSENT_CRATE}",\n]\n\n'
        f'[[package]]\nname = "{ABSENT_CRATE}"\nversion = "0.0.0"\n'
        'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        f'checksum = "{"0" * 64}"\n')


def missing_dependency_detected(record):
    """Only cargo itself refusing the absent crate offline counts, not any other failure."""
    return (record.get("outcome") == ENVIRONMENT
            and record.get("reason") == "offline_dependency_unavailable"
            and isinstance(record.get("exit_code"), int) and record["exit_code"] != 0
            and any(ABSENT_CRATE in line for line in record.get("diagnostics", [])))


def observe_fixture(scratch, environ=None):
    scratch = Path(scratch)
    environ = dict(os.environ if environ is None else environ)
    # A private, empty cargo home: the absent crate can then never be found in a cache.
    (scratch / "cargo-home").mkdir()
    if "RUSTUP_HOME" not in environ and "HOME" in environ:
        environ["RUSTUP_HOME"] = str(Path(environ["HOME"]) / ".rustup")
    environ["CARGO_HOME"] = str(scratch / "cargo-home")
    commit, historical = write_fixture(scratch / "fixture-repo")
    plan = Plan("fixture", scratch / "fixture-repo", commit, ".", "src/lib.rs", historical, 300)

    def missing_dependency(session):
        record, _ = session.case("missing_dependency", commit, require_absent_dependency)
        record["detected"] = missing_dependency_detected(record)

    report = observe(plan, scratch, environ, missing_dependency)
    probe = report["cases"][-1]
    if report["status"] == "expected" and not probe.get("detected"):
        report["status"] = "unexpected"
    return report


EXIT = {"expected": 0, "unexpected": 1, "blocked": 2}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("mode", choices=("fixture", "council"))
    parser.add_argument("--repo", default=".", help="Council repository (council mode)")
    parser.add_argument("--commit", default=PINNED_COMMIT)
    parser.add_argument("--no-historical", action="store_true")
    parser.add_argument("--timeout", type=int, default=2700, help="seconds per cargo run")
    parser.add_argument("--scratch-root", help="folder to create the private scratch folder in")
    parser.add_argument("--out", help="also write the JSON report to this file")
    try:
        args = parser.parse_args(argv)
    except SystemExit as stop:
        return 0 if stop.code == 0 else 64
    if not re.fullmatch(r"[0-9a-f]{40}", args.commit):
        print("--commit must be a full 40-character commit id", file=sys.stderr)
        return 64
    scratch = Path(tempfile.mkdtemp(prefix="council-pilot-rust-", dir=args.scratch_root)).resolve()
    try:
        if args.mode == "fixture":
            report = observe_fixture(scratch)
        else:
            report = observe(council_plan(args.repo, args.commit, not args.no_historical,
                                          args.timeout), scratch)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    text = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.out:
        Path(args.out).write_text(text)
    sys.stdout.write(text)
    return EXIT[report["status"]]


if __name__ == "__main__":
    sys.exit(main())
