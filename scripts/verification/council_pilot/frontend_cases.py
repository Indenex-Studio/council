"""Opt-in, observation-only front-end verification cases for one pinned Council commit.

For each case the helper lays out a disposable snapshot of the commit (``git archive``),
links an already installed ``node_modules`` into it, optionally injects one controlled
defect, and runs the commands behind ``npm test`` and ``npm run check`` as plain argument
lists. It reports real exit codes, parsed counts and wall times (setup included) as JSON.

It never installs or downloads anything, never runs a shell or an npm lifecycle script,
never edits the repository, CI, settings or lockfiles, and its result approves or skips
nothing. An injection counts as caught only when the tool prints the exact expected
assertion failure or TypeScript diagnostic for the injected file and its failure counts
move by exactly that one failure against a passing baseline, while every other command
of the case still passes with its baseline counts. Precedence over every command's
output, baseline included: a missing dependency makes the case ``unavailable``; then an
output capture cut off at the size limit, a timeout, a crash or any infrastructure or
tool error (disk full, worker error, ...) makes it ``inconclusive``, whatever valid
lines were also printed. Neither is ever a caught defect or exit status 0.

    python3 -IB scripts/verification/council_pilot/frontend_cases.py \
        --repo . --commit <full sha> [--node-modules DIR] [--timeout 300] [--output FILE]

The commit's own test code and Vite configuration are executed by the tools, so pin only
a commit you trust. Exit status: 0 every case as expected (baseline clean, injections
caught), 1 a baseline failure or a missed injection, 3 something unavailable or
inconclusive, 2 bad usage.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
from time import perf_counter

SCHEMA = "council-pilot/frontend-cases/1"
MARKER = "council_pilot_injected"

# npm script text this helper understands -> (package providing the tool, its arguments).
# Any other text is reported as unavailable instead of being run.
KNOWN_SCRIPTS = {
    "test": {"vitest run": ("vitest", ["run"])},
    "check": {"svelte-check --tsconfig ./tsconfig.json":
              ("svelte-check", ["--tsconfig", "./tsconfig.json"])},
}
# Installed versions compared with the commit's lockfile before anything runs.
PINNED = ("vitest", "svelte-check", "typescript", "svelte", "vite", "jsdom",
          "@tsconfig/svelte", "@sveltejs/vite-plugin-svelte")

CASES = {
    "baseline": {"inject": None, "detector": None, "expect": None},
    "ts_error": {
        "detector": "check",
        # Whole lines, in this order: the injected file's exact position, then the diagnostic.
        "expect": rf"^(?:<snapshot>/)?src/lib/{MARKER}\.ts:1:14[ \t]*\n"
                  r"Error: Type 'string' is not assignable to type 'number'\.[ \t]*$",
        "inject": (f"src/lib/{MARKER}.ts",
                   f'export const councilPilotInjected: number = "{MARKER}";\n'),
    },
    "test_failure": {
        "detector": "test",
        # Whole lines: the FAIL heading of the injected test, later its exact assertion.
        "expect": rf"^[ \t]*FAIL[ \t]+src/lib/{MARKER}\.test\.ts > {MARKER} failure[ \t]*\n"
                  r"(?:.*\n)*?[ \t]*AssertionError: expected 2 to be 3 // Object\.is equality[ \t]*$",
        "inject": (f"src/lib/{MARKER}.test.ts",
                   'import { expect, test } from "vitest";\n\n'
                   f'test("{MARKER} failure", () => {{\n  expect(1 + 1).toBe(3);\n}});\n'),
    },
}

MAX_TIMEOUT = 900
OUTPUT_CAP = 2 * 1024 * 1024
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
# Output of a failed command that means something it needs is not installed, including
# configuration it extends (tsconfig.json extends @tsconfig/svelte/tsconfig.json). Such a
# run says nothing about the code, whatever else it prints.
MISSING = re.compile(
    r"Cannot find (?:module|package|type definition file|base config)|MODULE_NOT_FOUND"
    r"|Failed to resolve (?:import|entry)|failed to resolve \"extends\"|Could not resolve"
    r"|Failed to load url|File '[^'\n]*' not found|\bTS(?:5083|6053)\b|Cannot read file"
    r"|@tsconfig/svelte/tsconfig\.json|command not found|: not found\b")
# Output that means the tool or the machine went wrong, besides or instead of judging the code.
TOOL_ERROR = re.compile(
    r"Unhandled (?:Error|Rejection)|unhandled errors?\b|^\s*Errors\s+\d+ errors?"
    r"|FATAL ERROR|Worker\b[^\n]*\b(?:exited|terminated|error|crash\w*)|\bERR_(?:WORKER|IPC)\w*"
    r"|out of memory|Cannot allocate memory|Segmentation fault|Bus error|\bSIG(?:KILL|ABRT|SEGV|BUS)\b"
    r"|\bE(?:NOSPC|NOMEM|MFILE|NFILE|IO|DQUOT|ROFS)\b|No space left on device|Disk quota exceeded"
    r"|Read-only file system|Too many open files|internal error|Internal server error",
    re.I | re.M)
# A line that reports an error of any kind; compared with the baseline's count.
ERROR_LINE = re.compile(r"^[ \t]*(?:[A-Za-z]*Error|error)\b", re.M)

class Unavailable(Exception):
    """Something this helper needs is missing; nothing was (further) run."""


def git(repo, *args, stdout=subprocess.PIPE):
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_TERMINAL_PROMPT": "0", "LC_ALL": "C"}
    try:
        return subprocess.run(["git", "-C", str(repo), *args], stdout=stdout,
                              stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL,
                              env=env, timeout=120, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Unavailable(f"git_unusable:{type(error).__name__}") from None


def resolve_commit(repo, commit):
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("--commit must be a full 40-character lowercase commit id")
    done = git(repo, "rev-parse", "--verify", "--quiet", commit + "^{commit}")
    if done.returncode != 0 or done.stdout.decode().strip() != commit:
        raise Unavailable("commit_not_found")
    tree = git(repo, "rev-parse", "--verify", "--quiet", commit + "^{tree}")
    return tree.stdout.decode().strip()


def lay_out(repo, commit, snapshot):
    """Extract the commit into ``snapshot`` without touching the repository's work tree."""
    archive = snapshot.with_suffix(".tar")
    with open(archive, "wb") as out:
        if git(repo, "archive", "--format=tar", commit, stdout=out).returncode != 0:
            raise Unavailable("git_archive_failed")
    try:  # The "data" filter refuses links and paths that leave the snapshot.
        with tarfile.open(archive) as tar:
            tar.extractall(snapshot, filter="data")
    except tarfile.TarError:
        raise Unavailable("snapshot_unsafe") from None
    archive.unlink()


def read_json(path):
    try:
        return json.loads(path.read_bytes())
    except (OSError, ValueError):
        return None


def tool_bin(node_modules, package):
    """The JavaScript entry point a package declares for its command, inside the package."""
    root = node_modules / package
    manifest = read_json(root / "package.json")
    if not isinstance(manifest, dict):
        raise Unavailable(f"tool_missing:{package}")
    entry = manifest.get("bin")
    if isinstance(entry, dict):
        entry = entry.get(package)
    if not isinstance(entry, str):
        raise Unavailable(f"tool_missing:{package}")
    path = (root / entry).resolve()
    if not path.is_file() or not path.is_relative_to(root.resolve()):
        raise Unavailable(f"tool_missing:{package}")
    return path


def plan_commands(snapshot, node_modules):
    """Map the commit's npm scripts to argument lists, or say why one can't be run."""
    scripts = (read_json(snapshot / "package.json") or {}).get("scripts") or {}
    plan = {}
    for name, known in KNOWN_SCRIPTS.items():
        text = scripts.get(name)
        if text not in known:
            plan[name] = {"unavailable": "script_not_recognized"}
            continue
        package, args = known[text]
        try:
            plan[name] = {"argv": [str(tool_bin(node_modules, package)), *args],
                          "shown": ["node", f"node_modules/{package}/<bin>", *args],
                          "script": text}
        except Unavailable as error:
            plan[name] = {"unavailable": str(error)}
    return plan


def check_dependencies(snapshot, node_modules):
    """Refuse a node_modules whose key packages differ from the commit's lockfile."""
    if not node_modules.is_dir():
        raise Unavailable("node_modules_missing")
    if (snapshot / "node_modules").exists() or (snapshot / "node_modules").is_symlink():
        raise Unavailable("commit_tracks_node_modules")
    lock = (read_json(snapshot / "package-lock.json") or {}).get("packages")
    if not isinstance(lock, dict):
        raise Unavailable("lockfile_unreadable")
    versions = {}
    for package in PINNED:
        wanted = (lock.get(f"node_modules/{package}") or {}).get("version")
        if wanted is None:
            continue
        have = (read_json(node_modules / package / "package.json") or {}).get("version")
        if have is None:
            raise Unavailable(f"dependency_missing:{package}")
        if have != wanted:
            raise Unavailable(f"dependency_version_mismatch:{package}")
        versions[package] = have
    # Configuration the commit's tsconfig.json extends from a package must be installed too.
    extends = (read_json(snapshot / "tsconfig.json") or {}).get("extends")
    for base in [extends] if isinstance(extends, str) else extends or []:
        if isinstance(base, str) and not base.startswith((".", "/")):
            found = node_modules / base
            if ".." in Path(base).parts or not (
                    found.is_file() or found.with_name(found.name + ".json").is_file()):
                raise Unavailable(f"config_dependency_missing:{base}")
    return versions


def parse_counts(name, text):
    if name == "check":
        found = re.search(r"svelte-check found (\d+) errors? and (\d+) warnings?"
                          r"(?: in (\d+) files?)?", text)
        if not found:
            return None
        return {"errors": int(found[1]), "warnings": int(found[2]),
                "files_with_problems": int(found[3]) if found[3] else 0}
    counts = {}
    for label, key in (("Test Files", "files"), ("Tests", "tests")):
        line = re.search(rf"^\s*{label}\s+(.+)$", text, re.M)
        if not line:
            return None
        parts = dict((kind, int(n)) for n, kind in re.findall(r"(\d+) ([a-z]+)", line[1]))
        total = re.search(r"\((\d+)\)", line[1])
        counts[key] = {"passed": parts.get("passed", 0), "failed": parts.get("failed", 0),
                       "skipped": parts.get("skipped", 0),
                       "total": int(total[1]) if total else None}
    return counts


def run_command(name, step, node, snapshot, home, timeout, redact, expect=None):
    """Run one planned command and describe what really happened."""
    if "unavailable" in step:
        return {"name": name, "status": "unavailable", "reason": step["unavailable"]}
    result = {"name": name, "npm_script": step["script"], "argv": step["shown"]}
    env = {"PATH": os.pathsep.join([str(Path(node).parent), "/usr/bin", "/bin"]),
           "HOME": str(home), "CI": "1", "NO_COLOR": "1", "FORCE_COLOR": "0", "LC_ALL": "C"}
    log = home / f"{name}.log"
    start = perf_counter()
    try:
        with open(log, "wb") as out:
            child = subprocess.Popen([node, *step["argv"]], cwd=snapshot, env=env, stdout=out,
                                     stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
                                     start_new_session=True)
            try:
                code = child.wait(timeout)
                timed_out = False
            except subprocess.TimeoutExpired:
                timed_out, code = True, None
            finally:
                try:  # Also ends anything the tool left running in its process group.
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait()
    except OSError as error:
        return dict(result, status="unavailable", reason=f"spawn_failed:{type(error).__name__}")
    result["wall_seconds"] = round(perf_counter() - start, 3)
    with open(log, "rb") as data:
        raw = data.read(OUTPUT_CAP + 1)
    # More output than the limit: what was read is incomplete and may hide anything.
    result["output_truncated"] = len(raw) > OUTPUT_CAP
    text = ANSI.sub("", raw[:OUTPUT_CAP].decode("utf-8", "replace")).replace("\r\n", "\n")
    text = redact(text)
    result["exit_code"] = code
    result["counts"] = parse_counts(name, text)
    result["mentions_injection"] = MARKER in text
    result["tool_error_seen"] = bool(TOOL_ERROR.search(text))
    result["error_lines"] = len(ERROR_LINE.findall(text))
    if expect:  # The exact expected lines of the injected failure, once.
        result["expected_failure_seen"] = len(re.findall(expect, text, re.M)) == 1
    result["output_tail"] = [line[:300] for line in text.splitlines() if line.strip()][-15:]
    if timed_out:
        result["status"] = "timeout"
    elif code == 0:
        result["status"] = "passed"
    elif MISSING.search(text):
        result.update(status="unavailable", reason="dependency_missing")
    elif code == 1:
        result["status"] = "failed"
    elif code in (126, 127):
        result.update(status="unavailable", reason="tool_not_runnable")
    else:  # Any other exit status or a signal: the tool broke, it did not judge the code.
        result["status"] = "tool_error"
    return result


def verdict(case, commands, baseline):
    """Classify a case. Only a clean differential against the baseline counts as caught.

    Precedence over every command of the case and of its baseline: unavailable first,
    then anything that makes an output untrustworthy, and only then the comparison.
    """
    by_name = {c["name"]: c for c in commands}
    detector = CASES[case]["detector"]
    baseline = (baseline or {}) if detector else {}
    everything = [*commands, *baseline.values()]
    if not commands or any(c["status"] == "unavailable" for c in everything):
        return "unavailable"
    if any(c["status"] not in ("passed", "failed") or c.get("output_truncated")
           or c.get("tool_error_seen") for c in everything):
        return "inconclusive"  # Timeout, crash, cut-off capture, infrastructure or tool error.
    if detector is None:
        if all(c["status"] == "passed" for c in commands):
            return "clean"
        if all(c["counts"] is not None for c in commands if c["status"] == "failed"):
            return "failing"
        return "inconclusive"
    # Every command of the case must have a passing baseline with counts to compare with.
    if set(baseline) != set(by_name) or any(
            c["status"] != "passed" or c["counts"] is None for c in baseline.values()):
        return "inconclusive"
    # The other commands must still pass exactly as they did on the baseline.
    for name, run in by_name.items():
        if name != detector and (run["status"] != "passed"
                                 or run["counts"] != baseline[name]["counts"]
                                 or run["error_lines"] != baseline[name]["error_lines"]):
            return "inconclusive"
    run, before = by_name[detector], baseline[detector]
    if run["status"] == "passed":
        return "missed" if run["counts"] == before["counts"] else "inconclusive"
    if (run.get("expected_failure_seen")
            and run["error_lines"] == before["error_lines"] + 1  # the expected one, no other
            and one_new_failure(detector, before["counts"], run["counts"])):
        return "caught"
    return "inconclusive"  # Any failure other than exactly the injected one.


def one_new_failure(name, before, after):
    """True when the counts show the baseline plus exactly the one injected failure."""
    if before is None or after is None:
        return False
    if name == "check":
        return (before["errors"] == 0 and after["errors"] == 1
                and after["warnings"] == before["warnings"] and after["files_with_problems"] == 1)
    return all(before[k]["failed"] == 0 and after[k]["failed"] == 1
               and after[k]["passed"] == before[k]["passed"]
               and after[k]["skipped"] == before[k]["skipped"]
               and None not in (before[k]["total"], after[k]["total"])
               and after[k]["total"] == before[k]["total"] + 1 for k in ("files", "tests"))


def write_injection(snapshot, relative, content):
    """Create the injected file as a new regular file that really is inside the snapshot."""
    target = snapshot / relative
    folder = snapshot
    for part in Path(relative).parts[:-1]:  # No link on the way: it could lead outside.
        folder = folder / part
        if folder.is_symlink() or not folder.is_dir():
            raise Unavailable("injection_target_unusable")
    if (os.path.lexists(target)
            or not target.parent.resolve().is_relative_to(snapshot.resolve())):
        raise Unavailable("injection_target_unusable")
    try:  # O_EXCL and O_NOFOLLOW refuse anything already there, dangling links included.
        handle = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    except OSError:
        raise Unavailable("injection_target_unusable") from None
    with os.fdopen(handle, "w") as out:
        out.write(content)


def run_case(case, repo, commit, node, node_modules, scratch, timeout, baseline):
    report = {"case": case, "detector": CASES[case]["detector"], "commands": []}
    start = perf_counter()
    try:
        work = Path(tempfile.mkdtemp(prefix="council-pilot-", dir=scratch))
    except OSError as error:
        return dict(report, verdict="inconclusive", cleaned_up=True,
                    reason=f"helper_io_error:{type(error).__name__}",
                    total_seconds=round(perf_counter() - start, 3))
    snapshot, home = work / "snapshot", work / "home"

    def redact(text):
        for path, label in ((snapshot, "<snapshot>"), (node_modules, "<node_modules>"),
                            (work, "<scratch>"), (Path(node).parent, "<node-dir>")):
            text = text.replace(str(path), label)
        return text

    try:
        try:
            home.mkdir()
            lay_out(repo, commit, snapshot)
            report["dependency_versions"] = check_dependencies(snapshot, node_modules)
            if node is None:
                raise Unavailable("node_missing")
            plan = plan_commands(snapshot, node_modules)
            os.symlink(node_modules, snapshot / "node_modules", target_is_directory=True)
            inject = CASES[case]["inject"]
            if inject:
                write_injection(snapshot, *inject)
                report["injected_file"] = inject[0]
            report["setup_seconds"] = round(perf_counter() - start, 3)
            for name, step in plan.items():
                expect = CASES[case]["expect"] if name == CASES[case]["detector"] else None
                report["commands"].append(
                    run_command(name, step, node, snapshot, home, timeout, redact, expect))
            report["verdict"] = verdict(case, report["commands"], baseline)
        except Unavailable as error:
            report.setdefault("setup_seconds", round(perf_counter() - start, 3))
            report.update(verdict="unavailable", reason=str(error))
        except OSError as error:  # Disk full and the like in the helper's own file work.
            report.setdefault("setup_seconds", round(perf_counter() - start, 3))
            report.update(verdict="inconclusive", reason=f"helper_io_error:{type(error).__name__}")
    finally:
        cleanup = perf_counter()
        shutil.rmtree(work, ignore_errors=True)  # Unlinks the node_modules link, not its target.
        report["cleanup_seconds"] = round(perf_counter() - cleanup, 3)
        report["cleaned_up"] = not work.exists()
        report["total_seconds"] = round(perf_counter() - start, 3)
    return report


def run(repo, commit, *, node_modules=None, node=None, scratch=None, timeout=300, cases=None):
    """Run the chosen cases (baseline always first) and return the JSON-ready report."""
    start = perf_counter()
    repo = Path(repo).resolve()
    names = ["baseline"] + [c for c in (cases or CASES) if c != "baseline"]
    unknown = [c for c in names if c not in CASES]
    if unknown:
        raise ValueError(f"unknown case: {unknown[0]}")
    if not 1 <= timeout <= MAX_TIMEOUT:
        raise ValueError(f"--timeout must be between 1 and {MAX_TIMEOUT} seconds")
    node = node or shutil.which("node")
    node_modules = Path(node_modules or repo / "node_modules").resolve()
    scratch = Path(scratch or tempfile.gettempdir())
    report = {"schema": SCHEMA, "observation_only": True, "authority": "none",
              "commit": commit, "timeout_seconds_per_command": timeout, "cases": []}
    try:
        report["tree"] = resolve_commit(repo, commit)
    except Unavailable as error:
        report.update(reason=str(error), summary={"unavailable": len(names)}, exit_status=3)
        return report
    baseline = None
    for name in names:
        case = run_case(name, repo, commit, node, node_modules, scratch, timeout, baseline)
        if name == "baseline":
            baseline = {c["name"]: c for c in case["commands"]}
        report["cases"].append(case)
    summary = {}
    for case in report["cases"]:
        summary[case["verdict"]] = summary.get(case["verdict"], 0) + 1
    report["summary"] = summary
    report["total_seconds"] = round(perf_counter() - start, 3)
    if set(summary) <= {"clean", "caught"}:
        report["exit_status"] = 0
    elif set(summary) & {"unavailable", "inconclusive"}:
        report["exit_status"] = 3
    else:
        report["exit_status"] = 1
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--repo", default=".", help="Council repository (read only)")
    parser.add_argument("--commit", required=True, help="full commit id to snapshot")
    parser.add_argument("--node-modules", help="installed dependencies (default: REPO/node_modules)")
    parser.add_argument("--node", help="node executable (default: from PATH)")
    parser.add_argument("--scratch", help="folder for disposable snapshots (default: system temp)")
    parser.add_argument("--timeout", type=int, default=300, help="seconds per command")
    parser.add_argument("--case", action="append", choices=sorted(CASES),
                        help="case to run besides the baseline (repeatable; default all)")
    parser.add_argument("--output", help="also write the JSON report to this file")
    args = parser.parse_args(argv)
    try:
        report = run(args.repo, args.commit, node_modules=args.node_modules, node=args.node,
                     scratch=args.scratch, timeout=args.timeout, cases=args.case)
    except ValueError as error:
        parser.error(str(error))
    text = json.dumps(report, indent=2) + "\n"
    if args.output:
        Path(args.output).write_text(text)
    sys.stdout.write(text)
    return report["exit_status"]


if __name__ == "__main__":
    sys.exit(main())
