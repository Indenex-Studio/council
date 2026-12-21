"""Opt-in control runs for Council's environment suite. Observation only.

Runs the pinned `scripts/verification/environment` tests on disposable copies
with `python3 -B -m unittest discover`: clean and warm passes, one negative
control (a changed transitive dependency), its restored control, and cold
environment probes that must never count as a detected failure.

Nothing here approves, skips or gates anything. It reads Git objects, writes
only below one private scratch directory it removes, and prints JSON.

    python3 -B scripts/verification/council_pilot/environment_cases.py --execute
"""
import argparse
import ast
from dataclasses import dataclass
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import resource
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time

MAX_FILES, MAX_BYTES, MAX_REPEATS = 64, 4 << 20, 5
PATTERN = "test_*.py"
FAILED_LOAD = "unittest.loader._FailedTest."


LIMITATIONS = [
    "One machine and one interpreter per invocation; timings are not comparable across hosts.",
    "Clean means a fresh copy from Git objects. The interpreter, standard library and OS file "
    "cache are already present, so no first-ever start is measured.",
    "-B writes no bytecode, so warm runs differ from clean runs only by skipped preparation.",
    "CPU is user plus system time of reaped child processes; a child killed on timeout may be "
    "undercounted.",
    "A timed-out run is interrupted so the interpreter removes its own temporary directories. "
    "A run that ignores the interrupt is killed after a grace period and may leave some; those "
    "are counted, never deleted, because they cannot be told apart from another process's.",
    "new_dev_shm_entries counts every new name, so a concurrent unrelated process can raise it.",
    "One negative control with one edit. It shows this change is caught, not that others are.",
    "The negative control is accepted only with the exact expected failures (count, subtest "
    "and final assertion line); any other failing run is reported as unexpected or an error.",
    "The import chain is read statically; dynamic imports are not followed.",
]

@dataclass(frozen=True)
class Case:
    """One pinned suite, the single edit that must break it and what must fail."""
    commit: str
    suite: str
    tests: int | None          # exact number of tests, or None to accept the baseline
    target: str                # file to change, reached only through another module
    old: str
    new: str
    witness: str               # test module that never imports `target` itself
    failures: frozenset        # exact (identity, subtest or None, final assertion line)
    remove: str                # a module whose absence breaks imports (cold probe)
    interrupt_after: float | None = None   # seconds before a forced timeout probe, if any


COUNCIL = Case(
    commit="1cee260885621c2fb770e4082576cfd2cd09b4cd",
    suite="scripts/verification/environment",
    tests=64,
    target="benchmark.py",
    old='"project": "council"',
    new='"project": "second"',
    witness="test_nested",
    failures=frozenset({
        ("test_nested.NestedTests.test_no_reuse_across_scopes", "(field='project')",
         "AssertionError: {'reused': 36} != {'verified': 36}"),
        ("test_scratch.ScratchTests.test_changed_dependency_scope_always_cold",
         "(field='project')", "AssertionError: 147456 != 0"),
    }),
    remove="claims.py",
    interrupt_after=0.4,
)


class Refused(Exception):
    """The experiment could not be set up as specified. No verdict is produced."""


def git(repo, *args):
    done = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, timeout=60,
                          env={"PATH": os.environ.get("PATH", os.defpath), "LC_ALL": "C",
                               "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0"})
    if done.returncode:
        raise Refused("git " + args[0] + " failed")
    return done.stdout


def materialize(repo, case, destination):
    """Extract the pinned suite from Git objects. The worktree is never read."""
    commit = git(repo, "rev-parse", "--verify", case.commit + "^{commit}").decode().strip()
    if commit != case.commit:
        raise Refused("commit must be a full object id")
    tree = git(repo, "rev-parse", "--verify", f"{commit}:{case.suite}").decode().strip()
    archive = tarfile.open(fileobj=io.BytesIO(git(repo, "archive", "--format=tar", tree)))
    members = [m for m in archive.getmembers() if m.name != "pax_global_header"]
    if len(members) > MAX_FILES or sum(m.size for m in members) > MAX_BYTES:
        raise Refused("suite exceeds the copy limits")
    for member in members:
        if not member.isfile() or "/" in member.name or member.name.startswith("."):
            raise Refused("suite must be a flat directory of regular files")
    destination.mkdir(mode=0o700)
    archive.extractall(destination, members=members, filter="data")
    return tree, digests(destination)


def digests(directory):
    return {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(directory.iterdir()) if p.is_file()}


def imports(directory):
    """Local module graph from static imports only. Nothing is imported or run."""
    local = {p.stem for p in directory.glob("*.py")}
    graph = {}
    for name in local:
        found = set()
        for node in ast.walk(ast.parse((directory / f"{name}.py").read_bytes())):
            if isinstance(node, ast.Import):
                found |= {a.name.split(".")[0] for a in node.names}
            elif isinstance(node, ast.ImportFrom) and node.module and not node.level:
                found.add(node.module.split(".")[0])
        graph[name] = sorted(found & local)
    return graph


def chain(graph, start, goal):
    """Shortest import chain from start to goal, or None."""
    queue, seen = [[start]], {start}
    while queue:
        path = queue.pop(0)
        if path[-1] == goal:
            return path
        for following in graph.get(path[-1], ()):
            if following not in seen:
                seen.add(following)
                queue.append(path + [following])
    return None


def edit(path, old, new):
    text = path.read_text()
    if text.count(old) != 1 or old == new:
        raise Refused("the change must match exactly one place")
    path.write_text(text.replace(old, new))


def command(start="."):
    return [sys.executable, "-B", "-m", "unittest", "discover", "-s", start, "-p", PATTERN, "-v"]


def run_suite(directory, *, start=".", timeout=120.0, grace=10.0):
    """Run discovery once. Returns the exit code, times and parsed outcome.

    On timeout the run's process group first gets SIGINT, so the interpreter
    exits normally and removes the temporary directories it created itself.
    Only then is the group killed. Nothing outside the run is ever deleted.
    """
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    began = time.perf_counter()
    child = subprocess.Popen(
        command(start), cwd=directory, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, start_new_session=True,
        env={"PATH": os.environ.get("PATH", os.defpath), "LANG": "C.UTF-8"})
    stop = None
    try:
        output, _ = child.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        stop = "interrupted"
        _signal(child.pid, signal.SIGINT)
        try:
            child.communicate(timeout=grace)
        except subprocess.TimeoutExpired:
            if child.poll() is None:
                stop = "killed"       # it could not clean up; leftovers are reported
        _signal(child.pid, signal.SIGKILL)  # the run itself or stragglers holding the pipe
        output, _ = child.communicate()
    wall = time.perf_counter() - began
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    result = parse(output.decode(errors="replace"))
    result.update(
        argv=["python3", *command(start)[1:]], exit_code=child.returncode,
        timed_out=stop is not None, stop=stop,
        test_wall_s=round(wall, 4), test_cpu_user_s=round(after.ru_utime - before.ru_utime, 4),
        test_cpu_sys_s=round(after.ru_stime - before.ru_stime, 4))
    return result


def _signal(group, number):
    try:
        os.killpg(group, number)
    except ProcessLookupError:
        pass


LINE = re.compile(r"^\s*(\w+) \(([\w.]+)\)")
HEAD = re.compile(r"^(FAIL|ERROR): (\w+) \(([\w.]+)\)(?: (\(.*\)))?$", re.M)
RAN = re.compile(r"^Ran (\d+) tests? in [\d.]+s$", re.M)
SUMMARY = re.compile(r"^(OK|FAILED|NO TESTS RAN)(?: \((.*)\))?$", re.M)


def parse(text):
    """Read unittest's verbose report. Anything inconsistent stays visible as None."""
    report, _, details = text.partition("\n" + "=" * 70 + "\n")
    identities = sorted({m.group(2) for m in map(LINE.match, report.splitlines()) if m})
    blocks = []
    for block in details.split("\n" + "=" * 70 + "\n") if details else []:
        head = HEAD.match(block)
        if not head:
            continue
        body = block.split("\n" + "-" * 70 + "\n")[1] if block.count("-" * 70) else ""
        raised = [line for line in body.splitlines() if re.match(r"^[A-Za-z_][\w.]*(:|$)", line)
                  and not line.startswith("Traceback")]
        final = raised[-1] if raised else ""
        blocks.append({"kind": head.group(1), "id": head.group(3), "subtest": head.group(4),
                       "exception": final.split(":")[0], "message": final[:200]})
    ran, summaries = RAN.findall(text), SUMMARY.findall(text)
    counts = {}
    if len(summaries) == 1 and summaries[0][1]:
        counts = {k: int(v) for k, v in re.findall(r"(\w[\w ]*?)=(\d+)", summaries[0][1])}
    return {
        "identities": identities, "blocks": blocks,
        "ran": int(ran[0]) if len(ran) == 1 else None,
        "summary": summaries[0][0] if len(summaries) == 1 else None,
        "summary_counts": counts,
    }


def consistent(result):
    """Reasons the report cannot be trusted as a complete run of real tests."""
    reasons = []
    if result["timed_out"]:
        reasons.append("timed_out")
    if result["ran"] is None or result["summary"] is None:
        reasons.append("unreadable_report")
    elif result["ran"] != len(result["identities"]):
        reasons.append("identity_count_mismatch")
    if not result["ran"]:
        reasons.append("no_tests_ran")
    if any(i.startswith(FAILED_LOAD) for i in result["identities"]):
        reasons.append("module_failed_to_load")
    kinds = [b["kind"] for b in result["blocks"]]
    counts = result["summary_counts"]
    if kinds.count("ERROR") or counts.get("errors"):
        reasons.append("errors_reported")
    if kinds.count("FAIL") != counts.get("failures", 0):
        reasons.append("failure_count_mismatch")
    if set(counts) - {"failures", "errors"}:
        reasons.append("skipped_or_unexpected_outcomes")
    return reasons


def judge_pass(result, identities=None, tests=None):
    reasons = consistent(result)
    if result["exit_code"] != 0 or result["summary"] != "OK" or result["blocks"]:
        reasons.append("not_a_clean_pass")
    if identities is not None and result["identities"] != identities:
        reasons.append("identities_changed")
    if tests is not None and result["ran"] != tests:
        reasons.append("unexpected_test_count")
    return ("pass" if not reasons else "environment_error"), reasons


def judge_failure(result, identities, expected):
    """`failure_detected` needs the whole real suite to run and exactly the expected
    assertions to fail: same count, same subtests, same final assertion lines."""
    reasons = consistent(result)
    if result["exit_code"] != 1 or result["summary"] != "FAILED":
        reasons.append("not_a_test_failure_exit")
    if result["identities"] != identities:
        reasons.append("identities_changed")
    failed = sorted((b["id"], b["subtest"], b["message"]) for b in result["blocks"]
                    if b["kind"] == "FAIL")
    if any(b["exception"] != "AssertionError" for b in result["blocks"]):
        reasons.append("non_assertion_exception")
    if reasons:
        return "environment_error", reasons
    if failed != sorted(expected, key=lambda f: (f[0], f[1] or "", f[2])) \
            or result["summary_counts"] != {"failures": len(expected)}:
        return "unexpected", ["failure_set_differs"]
    return "failure_detected", []


def public(result, verdict, reasons, **extra):
    keep = ("argv", "exit_code", "timed_out", "stop", "ran", "summary", "summary_counts",
            "test_wall_s", "test_cpu_user_s", "test_cpu_sys_s")
    entry = {k: result[k] for k in keep}
    entry.update(verdict=verdict, reasons=reasons,
                 failed=[{k: b[k] for k in ("id", "subtest", "message")}
                         for b in result["blocks"] if b["kind"] == "FAIL"],
                 errored=sorted({b["id"] for b in result["blocks"] if b["kind"] == "ERROR"}),
                 **extra)
    return entry


class Clock:
    """Wall and CPU (this process plus reaped children) spent in a block."""

    def __enter__(self):
        self.wall, self.cpu = time.perf_counter(), self._cpu()
        return self

    def __exit__(self, *_):
        self.wall = round(time.perf_counter() - self.wall, 4)
        self.cpu = round(self._cpu() - self.cpu, 4)

    @staticmethod
    def _cpu():
        child = resource.getrusage(resource.RUSAGE_CHILDREN)
        return time.process_time() + child.ru_utime + child.ru_stime


def shm_entries():
    try:
        return set(os.listdir("/dev/shm"))
    except OSError:
        return set()


def experiment(repo, scratch_base, case=COUNCIL, *, repeats=3, timeout=120.0):
    """Run every control on private copies and return sanitized evidence."""
    if not 1 <= repeats <= MAX_REPEATS:
        raise Refused(f"repeats must be 1..{MAX_REPEATS}")
    repo, shm_before = Path(repo).resolve(), shm_entries()
    scratch = Path(tempfile.mkdtemp(prefix="council-pilot-env-", dir=scratch_base))
    try:
        evidence = _controls(repo, scratch, case, repeats, timeout)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    evidence["cleanup"] = {"scratch_removed": not scratch.exists(),
                           "new_dev_shm_entries": len(shm_entries() - shm_before)}
    text = json.dumps(evidence)
    for private in {str(scratch), str(Path(scratch_base).resolve()), str(repo), str(Path.home())}:
        if len(private) > 1 and private in text:
            raise Refused("evidence would disclose a machine path")
    return evidence


def _controls(repo, scratch, case, repeats, timeout):
    def timed(entry, prep, **extra):
        entry.update(prep_wall_s=prep.wall, prep_cpu_s=prep.cpu,
                     total_wall_s=round(prep.wall + entry["test_wall_s"], 4), **extra)
        return entry

    # Clean: a fresh copy per run. Preparation covers git archive, extraction and hashing.
    clean, tree, pinned, identities = [], None, None, None
    for index in range(repeats):
        copy = scratch / f"clean-{index}"
        with Clock() as prep:
            tree, files = materialize(repo, case, copy)
        if pinned not in (None, files):
            raise Refused("copies of one commit differ")
        pinned = files
        result = run_suite(copy, timeout=timeout)
        identities = identities or result["identities"]
        clean.append(timed(public(result, *judge_pass(result, identities, case.tests)), prep))

    # Warm: the last clean copy again, nothing prepared. -B leaves no bytecode behind.
    warm = []
    for _ in range(repeats):
        with Clock() as prep:
            pass
        result = run_suite(copy, timeout=timeout)
        warm.append(timed(public(result, *judge_pass(result, identities, case.tests)), prep))
    unchanged = digests(copy) == pinned

    # Negative control and its restoration, all on one further copy.
    copy = scratch / "negative"
    materialize(repo, case, copy)
    graph, module = imports(copy), Path(case.target).stem
    path = chain(graph, case.witness, module)
    transitive = bool(path) and len(path) > 2 and module not in graph[case.witness]
    result = run_suite(copy, timeout=timeout)
    before = public(result, *judge_pass(result, identities, case.tests))
    original = (copy / case.target).read_bytes()
    changed = []
    for _ in range(max(2, repeats)):
        with Clock() as prep:
            (copy / case.target).write_bytes(original)
            edit(copy / case.target, case.old, case.new)
        altered = sorted(k for k, v in digests(copy).items() if pinned.get(k) != v)
        result = run_suite(copy, timeout=timeout)
        verdict, reasons = judge_failure(result, identities, case.failures)
        if altered != [case.target]:
            verdict, reasons = "environment_error", reasons + ["unexpected_files_changed"]
        changed.append(timed(public(result, verdict, reasons), prep))
    with Clock() as prep:
        (copy / case.target).write_bytes(original)
    restored_bytes = digests(copy) == pinned
    result = run_suite(copy, timeout=timeout)
    restored = timed(public(result, *judge_pass(result, identities, case.tests)), prep,
                     files_match_pin=restored_bytes)

    probes = _probes(repo, scratch, case, identities, timeout)
    interrupted = _interrupt(repo, scratch, case, identities)
    witnessed = any(f[0].startswith(case.witness + ".") for f in case.failures)
    checks = {
        "clean_runs_pass": all(r["verdict"] == "pass" for r in clean),
        "warm_runs_pass": all(r["verdict"] == "pass" for r in warm),
        "warm_copy_unchanged": unchanged,
        "identities_stable": all(r["reasons"] == [] for r in clean + warm),
        "control_passes_before_change": before["verdict"] == "pass",
        "change_reaches_witness_only_transitively": transitive and witnessed,
        "failure_detected_every_time": all(r["verdict"] == "failure_detected" for r in changed),
        "restored_control_passes": restored["verdict"] == "pass" and restored_bytes,
        "cold_errors_never_detected": all(
            p["as_negative_control"] == "environment_error"
            and p["as_positive_control"] == "environment_error" for p in probes),
        "timeout_is_an_error_and_leaves_nothing": interrupted is None or (
            interrupted["timed_out"] and interrupted["stop"] == "interrupted"
            and interrupted["as_negative_control"] == "environment_error"
            and interrupted["as_positive_control"] == "environment_error"
            and interrupted["new_dev_shm_entries"] == 0),
    }
    return {
        "schema": "council-pilot/environment-cases/v1",
        "authority": "observation only; grants no approval, skip or reuse",
        "source": {"commit": case.commit, "suite": case.suite, "tree": tree,
                   "files_sha256": pinned},
        "runtime": {"python": platform.python_version(), "system": platform.system(),
                    "machine": platform.machine(),
                    "interpreter": "argv[0] is the interpreter running this helper"},
        "commands": {
            "snapshot": ["git", "-C", "<repo>", "archive", "--format=tar", tree],
            "suite": ["python3", *command()[1:]], "cwd": "<disposable copy>",
            "environment": ["PATH", "LANG"], "timeout_s": timeout},
        "tests": {"count": len(identities), "identities": identities},
        "limitations": LIMITATIONS,
        "negative_control": {
            "file": case.target, "old": case.old, "new": case.new,
            "witness_module": case.witness, "import_chain": path,
            "expected_failures": [
                {"id": f[0], "subtest": f[1], "message": f[2]}
                for f in sorted(case.failures, key=lambda f: (f[0], f[1] or "", f[2]))],
            "before": before, "changed": changed, "restored": restored},
        "clean_runs": clean, "warm_runs": warm, "cold_error_probes": probes,
        "timeout_probe": interrupted,
        "checks": checks, "all_checks_hold": all(checks.values()),
    }


def _probes(repo, scratch, case, identities, timeout):
    """Broken cold environments. None may read as a pass or as a detected failure."""
    def broken(name, change):
        copy = scratch / name
        materialize(repo, case, copy)
        change(copy)
        return copy, "."

    def mixed(copy):
        edit(copy / case.target, case.old, case.new)
        (copy / case.remove).unlink()

    def empty(copy):
        shutil.rmtree(copy)
        copy.mkdir()

    setups = {
        "changed_dependency_missing": lambda: broken("gone", lambda c: (c / case.target).unlink()),
        "change_applied_with_missing_module": lambda: broken("mixed", mixed),
        "unprepared_empty_copy": lambda: broken("empty", empty),
        "missing_start_directory": lambda: (scratch, "absent"),
    }
    probes = []
    for name, setup in setups.items():
        directory, start = setup()
        result = run_suite(directory, start=start, timeout=timeout)
        negative, reasons = judge_failure(result, identities, case.failures)
        positive, _ = judge_pass(result, identities, case.tests)
        probes.append(public(result, negative, reasons, probe=name,
                             as_negative_control=negative, as_positive_control=positive))
    return probes


def _interrupt(repo, scratch, case, identities):
    """Force a timeout on the changed copy. It must be an error and leave nothing behind."""
    if case.interrupt_after is None:
        return None
    copy = scratch / "interrupted"
    materialize(repo, case, copy)
    edit(copy / case.target, case.old, case.new)
    before = shm_entries()
    result = run_suite(copy, timeout=case.interrupt_after)
    negative, reasons = judge_failure(result, identities, case.failures)
    positive, _ = judge_pass(result, identities, case.tests)
    return public(result, negative, reasons, timeout_s=case.interrupt_after,
                  as_negative_control=negative, as_positive_control=positive,
                  new_dev_shm_entries=len(shm_entries() - before))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--execute", action="store_true", help="required to run anything")
    parser.add_argument("--repo", default=Path(__file__).resolve().parents[3], type=Path)
    parser.add_argument("--scratch", default=None, type=Path,
                        help="existing directory for the private scratch folder")
    parser.add_argument("--repeats", default=3, type=int)
    parser.add_argument("--evidence", default=None, type=Path, help="also write the JSON here")
    args = parser.parse_args(argv)
    if not args.execute:
        print("Nothing run. Pass --execute to opt in.", file=sys.stderr)
        return 2
    try:
        evidence = experiment(args.repo, args.scratch or tempfile.gettempdir(),
                              repeats=args.repeats)
    except Refused as refusal:
        print(json.dumps({"refused": str(refusal)}))
        return 2
    text = json.dumps(evidence, indent=1, sort_keys=True) + "\n"
    if args.evidence:
        args.evidence.parent.mkdir(parents=True, exist_ok=True)
        args.evidence.write_text(text)
    sys.stdout.write(text)
    return 0 if evidence["all_checks_hold"] else 1


if __name__ == "__main__":
    sys.exit(main())
