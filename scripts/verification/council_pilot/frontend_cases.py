"""Opt-in, observation-only front-end verification cases for one pinned Council commit.

For each case the helper lays out a disposable snapshot of the commit (``git archive``),
links already installed dependencies into it, optionally injects one controlled defect,
and runs the tools behind ``npm test`` and ``npm run check`` as plain argument lists. It
reports real exit codes, counts and wall times (setup, parsing and cleanup included).

It never installs or downloads anything, never runs a shell or an npm lifecycle script,
never edits the repository, CI, settings, lockfiles or the borrowed dependencies, and
its result approves or skips nothing.

How a result is judged
- The tools are asked for structured results: vitest writes its JSON report to a file the
  helper owns, svelte-check prints its ``machine`` output. Only those are evidence.
- A structured result is used only after it is checked against itself: svelte-check's
  START and COMPLETED lines in place and its counts equal to the diagnostics printed;
  every vitest total equal to the statuses actually listed. See parse_check, parse_test.
- Both output streams are read separately, with size and line-length limits, by plain
  linear line handling. Every non-blank line must be one the structured format defines.
  Anything else, a cut-off stream, an over-long line, a missing, malformed or
  self-contradicting result, an exit status that disagrees with the result, a timeout
  or a crash makes the command ``uncertain`` and the case ``inconclusive``.
- An injection is ``caught`` only on positive proof: the detector passed on the baseline
  and now reports exactly the baseline plus the one exact injected failure, while every
  other command passes with results identical to its baseline.
- A missing dependency (checked before running, or reported by a tool) is ``unavailable``.
- Cleanup is part of success: the helper removes only the folder it created, without
  following links, and checks the borrowed dependencies' folder is as it was. If either
  fails the case is ``inconclusive`` and the exit status is not 0.

    python3 -IB scripts/verification/council_pilot/frontend_cases.py \
        --repo . --commit <full sha> [--node-modules DIR] [--timeout 300] [--output FILE]

The commit's own test code and Vite configuration are executed by the tools, so pin only
a commit you trust. Exit status: 0 every case as expected (baseline clean, injections
caught, all cleaned up), 1 a baseline failure or a missed injection, 3 something
unavailable or inconclusive, 2 bad usage.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
from time import perf_counter

SCHEMA = "council-pilot/frontend-cases/2"
MARKER = "council_pilot_injected"
RESULT = "<results>/test.json"  # stands for the report file inside the helper's own folder

# npm script text this helper understands -> (package providing the tool, its arguments,
# extra arguments that only select structured results). Other text is never run.
KNOWN_SCRIPTS = {
    "test": {"vitest run": ("vitest", ["run"], ["--reporter=json", "--outputFile=" + RESULT])},
    "check": {"svelte-check --tsconfig ./tsconfig.json":
              ("svelte-check", ["--tsconfig", "./tsconfig.json"], ["--output", "machine"])},
}
# The eight installed packages whose versions must equal the commit's lockfile.
PINNED = ("vitest", "svelte-check", "typescript", "svelte", "vite", "jsdom",
          "@tsconfig/svelte", "@sveltejs/vite-plugin-svelte")

TS_FILE, TEST_FILE = f"src/lib/{MARKER}.ts", f"src/lib/{MARKER}.test.ts"
TEST_TITLE = f"{MARKER} failure"
CASES = {
    "baseline": {"inject": None, "detector": None},
    "ts_error": {
        "detector": "check",
        "inject": (TS_FILE, f'export const councilPilotInjected: number = "{MARKER}";\n'),
        # The one diagnostic svelte-check must add: file, line:column, message, all exact.
        "expect": (TS_FILE, "1:14", "Type 'string' is not assignable to type 'number'."),
    },
    "test_failure": {
        "detector": "test",
        "inject": (TEST_FILE, 'import { expect, test } from "vitest";\n\n'
                   f'test("{TEST_TITLE}", () => {{\n  expect(1 + 1).toBe(3);\n}});\n'),
        # The one failed assertion vitest must add, and the exact first line of its message.
        "expect": (TEST_FILE, TEST_TITLE, "AssertionError: expected 2 to be 3 // Object.is equality"),
    },
}

MAX_TIMEOUT = 900
STREAM_CAP = 1024 * 1024      # bytes read from each of stdout and stderr
RESULT_CAP = 16 * 1024 * 1024  # bytes read from vitest's JSON report
LINE_CAP = 8192               # characters in one non-blank output line
# Words by which a tool says something it needs is not installed. They only decide
# between "unavailable" and "inconclusive"; neither can ever count as success.
MISSING = ("Cannot find module", "Cannot find package", "MODULE_NOT_FOUND",
           "Failed to resolve import", 'failed to resolve "extends"', "Cannot find type definition file",
           "@tsconfig/svelte/tsconfig.json", "Cannot find base config file")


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
        package, args, structured = known[text]
        try:
            plan[name] = {"argv": [str(tool_bin(node_modules, package)), *args, *structured],
                          "shown": ["node", f"node_modules/{package}/<bin>", *args, *structured],
                          "script": text}
        except Unavailable as error:
            plan[name] = {"unavailable": str(error)}
    return plan


def check_dependencies(snapshot, node_modules):
    """Refuse a node_modules whose key packages differ from the commit's lockfile."""
    if not node_modules.is_dir():
        raise Unavailable("node_modules_missing")
    if os.path.lexists(snapshot / "node_modules"):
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


def read_capped(path, cap):
    """Up to ``cap`` bytes of a file and whether there was more; None if it isn't there."""
    try:
        with open(path, "rb") as data:
            raw = data.read(cap + 1)
    except OSError:
        return None, False
    return raw[:cap], len(raw) > cap


def stream_lines(raw, problems, label):
    """Non-blank lines of one stream, stripped. One pass; blank lines cost nothing more."""
    lines = []
    for line in raw.decode("utf-8", "replace").split("\n"):
        text = line.strip()
        if not text:
            continue
        if len(line) > LINE_CAP:
            problems.append(f"{label}_line_too_long")
            text = text[:LINE_CAP]
        lines.append(text)
    return lines


def is_count(value):
    return type(value) is int and value >= 0


def relative(name, roots):
    """A path the tool printed, relative to the snapshot when it lies inside it."""
    for root in roots:
        if name.startswith(root + "/"):
            return name[len(root) + 1:]
    return name


def parse_check(lines, roots):
    """svelte-check ``machine`` output, accepted only if complete, ordered and consistent.

    Exactly one START first and one COMPLETED last, time stamps never going back, only
    ERROR and WARNING lines between, and COMPLETED's numbers equal to what was printed:
    as many errors and warnings, as many files with problems as distinct files named,
    and no more of those than files checked. Returns (proof or None, unexplained lines).
    """
    errors, warnings, completed, unexplained, clock = [], [], None, [], -1
    for index, line in enumerate(lines):
        stamp, _, rest = line.partition(" ")
        kind, _, rest = rest.partition(" ")
        ok = stamp.isascii() and stamp.isdigit() and len(stamp) <= 20 and int(stamp) >= clock
        try:
            if not ok:
                pass
            elif kind == "START":
                ok = index == 0 and isinstance(json.loads(rest), str)
            elif kind in ("ERROR", "WARNING"):
                name, end = json.JSONDecoder().raw_decode(rest)
                place, _, message = rest[end:].lstrip(" ").partition(" ")
                row, _, column = place.partition(":")
                message = json.loads(message)
                ok = (isinstance(name, str) and isinstance(message, str) and rest[end:end + 1] == " "
                      and row.isascii() and row.isdigit() and column.isascii() and column.isdigit()
                      and len(place) <= 20 and 0 < index < len(lines) - 1)
                if ok:
                    (errors if kind == "ERROR" else warnings).append(
                        (relative(name, roots), place, message))
            elif kind == "COMPLETED":
                parts = rest.split(" ")
                ok = (index == len(lines) - 1 and index > 0 and len(parts) == 8
                      and parts[1::2] == ["FILES", "ERRORS", "WARNINGS", "FILES_WITH_PROBLEMS"]
                      and all(n.isascii() and n.isdigit() and len(n) <= 9 for n in parts[0::2]))
                if ok:
                    completed = dict(zip(("files", "errors", "warnings", "files_with_problems"),
                                         map(int, parts[0::2])))
            else:
                ok = False
        except ValueError:
            ok = False
        if ok:
            clock = int(stamp)
        else:
            unexplained.append(line)
    affected = len({item[0] for item in errors + warnings})
    if (unexplained or completed is None or completed["errors"] != len(errors)
            or completed["warnings"] != len(warnings)
            or completed["files_with_problems"] != affected or completed["files"] < affected):
        return None, unexplained
    return {"counts": completed, "errors": sorted(errors), "warnings": sorted(warnings),
            "failed": bool(errors), "notes": [e[2] for e in errors],
            "examined": completed["files"]}, unexplained


# vitest's JSON report as this helper supports it: the fields that must be present, and
# how each test status is counted. Anything else is rejected, not guessed at.
TEST_TOTALS = ("numTotalTestSuites", "numPassedTestSuites", "numFailedTestSuites",
               "numPendingTestSuites", "numTotalTests", "numPassedTests", "numFailedTests",
               "numPendingTests", "numTodoTests")
TEST_STATUS = {"passed": "numPassedTests", "failed": "numFailedTests", "todo": "numTodoTests",
               "pending": "numPendingTests", "skipped": "numPendingTests"}


def parse_test(data, roots):
    """vitest's JSON report, accepted only if every count agrees with the listed results.

    Each test total equals the number of assertions with that status (skipped tests count
    as pending, todo on their own) and they add up to the total. A suite is a file or a
    describe block; the failed ones are exactly those holding a failed assertion, the
    three suite totals add up, and none is smaller than what the results show. A file is
    failed exactly when one of its assertions is, and ``success`` says the same.
    Returns the proof, or None for malformed, incomplete, contradictory or unsupported data.
    """
    assertions, failures, notes, seen = [], [], [], set()
    tally = dict.fromkeys(TEST_TOTALS, 0)
    suites, failed_suites, failed_files = set(), set(), 0
    try:
        if type(data["success"]) is not bool or not all(is_count(data[key]) for key in TEST_TOTALS):
            return None
        if type(data["testResults"]) is not list:
            return None
        for entry in data["testResults"]:
            raw, state, note = entry["name"], entry["status"], entry.get("message", "")
            if (type(raw) is not str or state not in ("passed", "failed") or type(note) is not str
                    or type(entry["assertionResults"]) is not list or raw in seen):
                return None
            seen.add(raw)
            name = relative(raw, roots)
            suites.add((name,))
            states = set()
            for item in entry["assertionResults"]:
                status, title, path, texts = (item["status"], item["title"], item["ancestorTitles"],
                                              item["failureMessages"])
                if (status not in TEST_STATUS or type(title) is not str or type(path) is not list
                        or type(texts) is not list or type(item["fullName"]) is not str
                        or not all(type(t) is str for t in (*path, *texts))
                        or bool(texts) != (status == "failed")):  # messages exactly on failures
                    return None
                path = tuple(path)
                inside = [(name, *path[:depth]) for depth in range(len(path) + 1)]
                suites.update(inside)
                states.add(status)
                tally[TEST_STATUS[status]] += 1
                assertions.append((name, path, title, status))
                if status == "failed":
                    failures.append((name, path, title, texts))
                    failed_suites.update(inside)
            if note:  # The file reports a problem of its own, outside any assertion.
                notes.append(note)
            elif (state == "failed") != ("failed" in states):
                return None  # A file is failed exactly when one of its assertions is.
            if state == "failed":
                failed_files += 1
                failed_suites.add((name,))
    except (KeyError, TypeError, AttributeError):
        return None
    tally["numTotalTests"] = len(assertions)
    suite_sum = sum(data[key] for key in TEST_TOTALS[1:4])
    if (any(data[key] != tally[key] for key in TEST_TOTALS[4:])
            or data["numTotalTestSuites"] != suite_sum or data["numTotalTestSuites"] < len(suites)
            or data["numFailedTestSuites"] != len(failed_suites)
            or data["success"] != (not failures and not failed_files and not notes)):
        return None
    files = len(data["testResults"])
    return {"assertions": sorted(assertions), "failures": failures, "notes": notes,
            "failed": bool(failures) or bool(notes), "examined": len(assertions),
            "counts": {"files": {"passed": files - failed_files, "failed": failed_files, "total": files},
                       "suites": {"passed": data["numPassedTestSuites"], "failed": len(failed_suites),
                                  "pending": data["numPendingTestSuites"], "total": suite_sum},
                       "tests": {"passed": tally["numPassedTests"], "failed": len(failures),
                                 "pending_or_skipped": tally["numPendingTests"],
                                 "todo": tally["numTodoTests"], "total": len(assertions)}}}


def run_command(name, step, node, snapshot, work, timeout, redact):
    """Run one planned command, read both streams and its structured result, and judge it.

    Status: ``passed`` or ``failed`` only when the structured result, the exit status and
    both streams agree; ``unavailable``, ``timeout`` or ``uncertain`` otherwise.
    """
    if "unavailable" in step:
        return {"name": name, "status": "unavailable", "reason": step["unavailable"]}
    result = {"name": name, "npm_script": step["script"], "argv": step["shown"]}
    report_file = work / "results" / "test.json"
    argv = [str(report_file).join(a.split(RESULT)) if RESULT in a else a for a in step["argv"]]
    env = {"PATH": os.pathsep.join([str(Path(node).parent), "/usr/bin", "/bin"]),
           "HOME": str(work / "home"), "CI": "1", "NO_COLOR": "1", "FORCE_COLOR": "0", "LC_ALL": "C"}
    logs = {stream: work / "results" / f"{name}.{stream}" for stream in ("stdout", "stderr")}
    start = perf_counter()
    try:
        with open(logs["stdout"], "wb") as out, open(logs["stderr"], "wb") as err:
            child = subprocess.Popen([node, *argv], cwd=snapshot, env=env, stdout=out, stderr=err,
                                     stdin=subprocess.DEVNULL, start_new_session=True)
            try:
                code = child.wait(timeout)
            except subprocess.TimeoutExpired:
                code = None
            finally:
                try:  # Also ends anything the tool left running in its process group.
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait()
    except OSError as error:
        return dict(result, status="unavailable", reason=f"spawn_failed:{type(error).__name__}")
    result["exit_code"] = code
    problems, streams, unexplained = [], {}, []
    roots = sorted({str(snapshot), os.path.realpath(snapshot)}, key=len, reverse=True)
    for stream, path in logs.items():
        raw, cut = read_capped(path, STREAM_CAP)
        if raw is None or cut:
            problems.append(f"{stream}_unreadable" if raw is None else f"{stream}_truncated")
        streams[stream] = stream_lines(raw or b"", problems, stream)
    proof = None
    if name == "check":
        proof, unexplained = parse_check(streams["stdout"], roots)
        unexplained += streams["stderr"]
    else:
        written = "JSON report written to " + str(report_file)
        unexplained = [line for line in streams["stdout"] if line != written] + streams["stderr"]
        raw, cut = read_capped(report_file, RESULT_CAP)
        if raw is None or cut:
            problems.append("result_missing" if raw is None else "result_truncated")
        else:
            try:
                proof = parse_test(json.loads(raw), roots)
            except (ValueError, RecursionError):
                proof = None
    if unexplained:
        problems.append("unexplained_output")
    if proof is None:
        problems.append("result_not_usable")
    elif proof["notes"] and name == "test":
        problems.append("file_level_failure")
    elif not proof["examined"]:  # No file checked, no test run: that proves nothing.
        problems.append("nothing_examined")
    if code is not None and proof is not None and (code, proof["failed"]) not in ((0, False), (1, True)):
        problems.append("exit_status_disagrees")
    result["wall_seconds"] = round(perf_counter() - start, 3)  # the run and all reading of it
    said = unexplained + (proof["notes"] if proof else [])
    if code is None or perf_counter() - start > timeout:
        result["status"] = "timeout"
    elif any(word in line for line in said for word in MISSING) and code != 0:
        result.update(status="unavailable", reason="dependency_missing")
    elif problems:
        result["status"] = "uncertain"
    else:
        result["status"] = "failed" if proof["failed"] else "passed"
    result["counts"] = proof["counts"] if proof else None
    result["problems"] = sorted(set(problems))
    result["unexplained_lines"] = len(unexplained)
    result["unexplained_sample"] = [redact(line) for line in unexplained[:5]]
    result["_proof"] = proof if result["status"] in ("passed", "failed") else None
    return result


def same(name, before, after):
    """True when a passing command's structured result is what its baseline was."""
    if name == "check":
        return (after["warnings"] == before["warnings"] and not after["errors"]
                and after["counts"]["files_with_problems"] == before["counts"]["files_with_problems"])
    return after["assertions"] == before["assertions"]


def exactly_injected(case, before, after):
    """True when the result is the baseline plus the one exact injected failure, nothing else."""
    expect = CASES[case]["expect"]
    if CASES[case]["detector"] == "check":
        return (after["errors"] == [expect] and after["warnings"] == before["warnings"]
                and after["counts"]["files_with_problems"]
                == before["counts"]["files_with_problems"] + 1)
    name, title, first_line = expect
    return (after["assertions"] == sorted([*before["assertions"], (name, (), title, "failed")])
            and len(after["failures"]) == 1 and after["failures"][0][:3] == (name, (), title)
            and len(after["failures"][0][3]) == 1
            and after["failures"][0][3][0].split("\n", 1)[0] == first_line)


def verdict(case, commands, baseline, baseline_clean=True):
    """Classify a case. Precedence over every command of the case and of its baseline:
    unavailable, then inconclusive for anything not proven, and only then the comparison."""
    by_name = {c["name"]: c for c in commands}
    detector = CASES[case]["detector"]
    baseline = (baseline or {}) if detector else {}
    everything = [*commands, *baseline.values()]
    if not commands or any(c["status"] == "unavailable" for c in everything):
        return "unavailable"
    if any(c["status"] not in ("passed", "failed") for c in everything):
        return "inconclusive"
    if detector is None:
        return "clean" if all(c["status"] == "passed" for c in commands) else "failing"
    if (not baseline_clean or set(baseline) != set(by_name)
            or any(c["status"] != "passed" for c in baseline.values())):
        return "inconclusive"  # Without a clean, cleaned-up baseline a failure proves nothing.
    for name, run in by_name.items():
        if name != detector and not (
                run["status"] == "passed" and same(name, baseline[name]["_proof"], run["_proof"])):
            return "inconclusive"  # The other commands must pass exactly as on the baseline.
    run, before = by_name[detector], baseline[detector]["_proof"]
    if run["status"] == "passed":
        return "missed" if same(detector, before, run["_proof"]) else "inconclusive"
    return "caught" if exactly_injected(case, before, run["_proof"]) else "inconclusive"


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


def link_dependencies(snapshot, node_modules):
    """Give the snapshot its own node_modules folder holding one link per installed package.

    The tools' cache folders (node_modules/.vite and the like) then land in the snapshot,
    which the helper owns, and never in the borrowed folder.
    """
    own = snapshot / "node_modules"
    own.mkdir()
    for entry in os.scandir(node_modules):
        if not entry.name.startswith("."):
            os.symlink(entry.path, own / entry.name)


def fingerprint(folder):
    """The borrowed folder's own entries and change time; None when it cannot be read."""
    try:
        return sorted(os.listdir(folder)), os.lstat(folder).st_mtime_ns
    except OSError:
        return None


def remove_owned(work, identity):
    """Remove the folder this helper created, and only that. Returns a problem or None.

    Links are removed, never followed. Folders inside are made writable first so a
    read-only cache a tool left behind does not survive; nothing outside is touched.
    """
    try:
        info = os.lstat(work)
        if not stat.S_ISDIR(info.st_mode) or (info.st_dev, info.st_ino) != identity:
            return "work_folder_replaced"
        os.chmod(work, 0o700)
        for folder, names, _ in os.walk(work, topdown=True, followlinks=False):
            for name in names:  # walk() lists a linked folder here but never enters it
                path = os.path.join(folder, name)
                if not os.path.islink(path):
                    os.chmod(path, 0o700)
        shutil.rmtree(work)
    except OSError as error:
        return f"cleanup_failed:{type(error).__name__}"
    return "cleanup_failed:leftover" if os.path.lexists(work) else None


def run_case(case, repo, commit, node, node_modules, scratch, timeout, baseline, baseline_clean):
    report = {"case": case, "detector": CASES[case]["detector"], "commands": []}
    start = perf_counter()
    try:
        work = Path(tempfile.mkdtemp(prefix="council-pilot-", dir=scratch))
        info = os.lstat(work)
    except OSError as error:
        return dict(report, verdict="inconclusive", cleaned_up=True,
                    reason=f"helper_io_error:{type(error).__name__}",
                    total_seconds=round(perf_counter() - start, 3))
    snapshot, before = work / "snapshot", None

    def redact(line):
        """A short sample of an output line with every local path taken out."""
        for path, label in ((snapshot, "<snapshot>"), (node_modules, "<node_modules>"),
                            (work, "<scratch>")):
            line = line.replace(str(path), label)
        labels = ("<snapshot>", "<node_modules>", "<scratch>")
        words = [word if word.lstrip("\"'([{").startswith(labels) or not set(word) & set("/\\~")
                 else "<path>" for word in line[:400].split(" ")]
        return " ".join(words)[:200]

    try:
        try:
            for name in ("home", "results"):
                (work / name).mkdir()
            lay_out(repo, commit, snapshot)
            report["dependency_versions"] = check_dependencies(snapshot, node_modules)
            if node is None:
                raise Unavailable("node_missing")
            plan = plan_commands(snapshot, node_modules)
            before = fingerprint(node_modules)
            link_dependencies(snapshot, node_modules)
            inject = CASES[case]["inject"]
            if inject:
                write_injection(snapshot, *inject)
                report["injected_file"] = inject[0]
            report["setup_seconds"] = round(perf_counter() - start, 3)
            for name, step in plan.items():
                report["commands"].append(
                    run_command(name, step, node, snapshot, work, timeout, redact))
            report["verdict"] = verdict(case, report["commands"], baseline, baseline_clean)
        except Unavailable as error:
            report.setdefault("setup_seconds", round(perf_counter() - start, 3))
            report.update(verdict="unavailable", reason=str(error))
        except OSError as error:  # Disk full and the like in the helper's own file work.
            report.setdefault("setup_seconds", round(perf_counter() - start, 3))
            report.update(verdict="inconclusive", reason=f"helper_io_error:{type(error).__name__}")
    finally:
        cleanup = perf_counter()
        problem = remove_owned(work, (info.st_dev, info.st_ino))
        if problem is None and before is not None and fingerprint(node_modules) != before:
            problem = "borrowed_dependencies_changed"
        report["cleanup_seconds"] = round(perf_counter() - cleanup, 3)
        report["cleaned_up"] = problem is None
        if problem and "verdict" in report:  # No success without a clean exit from the case.
            report.update(verdict_before_cleanup=report["verdict"], verdict="inconclusive",
                          reason=problem)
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
    baseline, clean = None, False
    for name in names:
        case = run_case(name, repo, commit, node, node_modules, scratch, timeout, baseline, clean)
        if name == "baseline":  # Only a clean baseline that also cleaned up may be compared with.
            baseline = {c["name"]: c for c in case["commands"]}
            clean = case["verdict"] == "clean"
        report["cases"].append(case)
    summary = {}
    for case in report["cases"]:
        summary[case["verdict"]] = summary.get(case["verdict"], 0) + 1
        for command in case["commands"]:
            command.pop("_proof", None)
    report["summary"] = summary
    report["total_seconds"] = round(perf_counter() - start, 3)
    if set(summary) <= {"clean", "caught"} and all(c["cleaned_up"] for c in report["cases"]):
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
