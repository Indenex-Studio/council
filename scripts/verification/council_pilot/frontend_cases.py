"""Opt-in, observation-only front-end verification cases for one pinned Council commit.

For each case the helper lays out a disposable snapshot of the commit (``git archive``),
gives it a private copy of the already installed dependencies, optionally injects one
controlled defect,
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
  every vitest test total equal to the statuses actually listed and its suite totals
  one of the combinations those files, describe blocks and statuses allow. See
  parse_check, parse_test, suite_totals_allowed.
- Results and other files are read only as regular files, opened without blocking and
  without following links; the tools' output is read back through the descriptors they
  wrote to.
- Both output streams are read separately, with size and line-length limits, by plain
  linear line handling. Every non-blank line must be one the structured format defines.
  Anything else, a cut-off stream, an over-long line, a missing, malformed or
  self-contradicting result, an exit status that disagrees with the result, a timeout
  or a crash makes the command ``uncertain`` and the case ``inconclusive``.
- An injection is ``caught`` only on positive proof: the detector passed on the baseline
  and now reports exactly the baseline plus the one exact injected failure, whose whole
  message is the expected text plus stack lines inside the snapshot, while every other
  command passes with results identical to its baseline. Identical includes coverage:
  the same tests and suites and the same number of checked files, apart from the one
  injected file. Fewer or more is ``inconclusive``.
- A missing dependency is ``unavailable``: any package of the commit's lockfile that is
  not installed at the locked version (checked before running), or one a tool reports.
- No tool runs against the borrowed dependencies. Each case gets its own copy inside
  the snapshot: regular files copied byte for byte (never hard-linked), links kept only
  when they stay inside. If that cannot be done the case is ``unavailable`` and nothing
  runs. The borrowed folder is compared entry by entry before and after.
- Cleanup is part of success: the helper removes only the folder it created, without
  following links. If cleanup fails or the borrowed folder changed, the case is
  ``inconclusive`` and the exit status is not 0.

    python3 -IB scripts/verification/council_pilot/frontend_cases.py \
        --repo . --commit <full sha> [--node-modules DIR] [--timeout 300] [--output FILE]

The commit's own test code and Vite configuration are executed by the tools, so pin only
a commit you trust. Exit status: 0 every case as expected (baseline clean, injections
caught, all cleaned up), 1 a baseline failure or a missed injection, 3 something
unavailable or inconclusive, 2 bad usage.
"""
import argparse
import hashlib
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

SCHEMA = "council-pilot/frontend-cases/3"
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
COPY_ENTRIES = 400_000        # entries a dependency folder may have to be copied
COPY_BYTES = 4 * 1024 ** 3    # bytes of regular files it may hold
LOCK_ENTRIES = 50_000         # packages a lockfile may list
FRAME_LINES = 200             # stack lines a failure message may carry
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


def read_capped(path, cap):
    """Up to ``cap`` bytes of a regular file and whether it held more: (bytes, cut).

    (None, False) for anything that is not a readable regular file. The file is opened
    without blocking and without following a link in its last place, and what was opened
    is checked on the descriptor itself, so a pipe with no writer, a link, a folder or a
    device can neither stall the helper nor stand in for a result.
    """
    try:
        handle = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_CLOEXEC)
    except OSError:
        return None, False
    try:
        if not stat.S_ISREG(os.fstat(handle).st_mode):
            return None, False
        return read_descriptor(handle, cap)
    except OSError:
        return None, False
    finally:
        os.close(handle)


def read_descriptor(handle, cap):
    """Up to ``cap`` bytes from an open regular file, and whether more followed."""
    parts, left = [], cap + 1
    while left > 0:
        part = os.read(handle, min(left, 1024 * 1024))
        if not part:
            break
        parts.append(part)
        left -= len(part)
    raw = b"".join(parts)
    return raw[:cap], len(raw) > cap


def read_json(path):
    raw, cut = read_capped(path, RESULT_CAP)
    try:
        return None if raw is None or cut else json.loads(raw)
    except (ValueError, RecursionError):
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
    """Refuse dependencies that are not what the commit's lockfile says, before anything runs.

    Every package the lockfile places under node_modules must be installed there at the
    locked version, except those it marks optional or as links.
    """
    if not node_modules.is_dir():
        raise Unavailable("node_modules_missing")
    if os.path.lexists(snapshot / "node_modules"):
        raise Unavailable("commit_tracks_node_modules")
    lock = (read_json(snapshot / "package-lock.json") or {}).get("packages")
    if not isinstance(lock, dict) or len(lock) > LOCK_ENTRIES:
        raise Unavailable("lockfile_unreadable")
    versions, compared = {}, 0
    for place, entry in lock.items():
        if not isinstance(place, str) or not place.startswith("node_modules/"):
            continue  # the project itself and workspace folders
        if not isinstance(entry, dict) or ".." in place.split("/") or "\\" in place:
            raise Unavailable("lockfile_unreadable")
        wanted = entry.get("version")
        if entry.get("optional") or entry.get("link") or not isinstance(wanted, str):
            continue
        package = place.rpartition("node_modules/")[2]
        have = (read_json(node_modules / place[len("node_modules/"):] / "package.json") or {})
        have = have.get("version") if isinstance(have, dict) else None
        if have is None:
            raise Unavailable(f"dependency_missing:{package}")
        if have != wanted:
            raise Unavailable(f"dependency_version_mismatch:{package}")
        compared += 1
        if place[len("node_modules/"):] in PINNED:
            versions[package] = have
    # Configuration the commit's tsconfig.json extends from a package must be installed too.
    extends = (read_json(snapshot / "tsconfig.json") or {}).get("extends")
    for base in [extends] if isinstance(extends, str) else extends or []:
        if isinstance(base, str) and not base.startswith((".", "/")):
            found = node_modules / base
            if ".." in Path(base).parts or not (
                    found.is_file() or found.with_name(found.name + ".json").is_file()):
                raise Unavailable(f"config_dependency_missing:{base}")
    return versions, compared


def walk_tree(root):
    """Every entry below ``root`` in a fixed order, links not followed: (path, kind, stat)."""
    pending, seen = [""], 0
    while pending:
        inside = pending.pop()
        with os.scandir(os.path.join(root, inside)) as found:
            entries = sorted(found, key=lambda entry: entry.name)
        for entry in entries:
            seen += 1
            if seen > COPY_ENTRIES:
                raise Unavailable("dependency_isolation_failed:too_large")
            info = entry.stat(follow_symlinks=False)
            path = os.path.join(inside, entry.name)
            if stat.S_ISLNK(info.st_mode):
                kind = "link"
            elif stat.S_ISDIR(info.st_mode):
                kind = "folder"
                pending.append(path)
            elif stat.S_ISREG(info.st_mode):
                kind = "file"
            else:
                raise Unavailable("dependency_isolation_failed:special_file")
            yield path, kind, info


def tree_state(root):
    """A digest of every entry's path, kind, size, mode, change time and link target."""
    digest = hashlib.sha256()
    for path, kind, info in walk_tree(root):
        target = os.readlink(os.path.join(root, path)) if kind == "link" else ""
        digest.update(repr((path, kind, info.st_size, info.st_mode, info.st_mtime_ns,
                            target)).encode("utf-8", "surrogateescape"))
    return digest.hexdigest()


def private_copy(source, target):
    """Copy the dependencies into the snapshot so that nothing in it leads back out.

    Regular files are copied byte for byte into new files (never hard-linked), folders
    are made anew, and a link is kept only if it is relative and stays inside the folder.
    Anything else makes the case unavailable before any tool runs. Returns what was copied.
    """
    real = os.path.realpath(source)
    files = links = size = 0
    try:
        os.mkdir(target, 0o700)
        for path, kind, info in walk_tree(source):
            origin, copy = os.path.join(source, path), os.path.join(target, path)
            if kind == "folder":
                os.mkdir(copy, 0o700)
            elif kind == "link":
                aim = os.readlink(origin)
                lexical = os.path.normpath(os.path.join(os.path.dirname(path), aim))
                if (os.path.isabs(aim) or lexical == ".." or lexical.startswith("../")
                        or not os.path.realpath(origin).startswith(real + os.sep)):
                    raise Unavailable("dependency_isolation_failed:escaping_link")
                os.symlink(aim, copy)
                links += 1
            else:
                size += info.st_size
                if size > COPY_BYTES:
                    raise Unavailable("dependency_isolation_failed:too_large")
                with open(os.open(origin, os.O_RDONLY | os.O_NOFOLLOW), "rb") as data, \
                        open(os.open(copy, os.O_WRONLY | os.O_CREAT | os.O_EXCL,
                                     0o600 | (info.st_mode & 0o177)), "wb") as out:
                    shutil.copyfileobj(data, out, 1024 * 1024)
                files += 1
    except OSError as error:
        raise Unavailable(f"dependency_isolation_failed:{type(error).__name__}") from None
    return {"isolation": "private_copy", "files": files, "links": links, "bytes": size}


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
# A test listed as "pending" never produced a result, so the run did not finish it: that
# is not a supported status here, and such a report is not usable.
TEST_STATUS = {"passed": "numPassedTests", "failed": "numFailedTests", "todo": "numTodoTests",
               "skipped": "numPendingTests"}


def suite_totals_allowed(statuses, failed_files):
    """Every (total, passed, failed, pending) the reporter can give for the suites seen.

    ``statuses`` maps each suite (a file, or a describe block inside one) to the set of
    statuses of the assertions in it, nested ones included. Under the reporter's rules:
    - every suite holds at least one listed assertion, so the total is the number seen;
    - a suite is failed exactly when it holds a failed assertion (or is a failed file);
    - a suite is pending only when it is marked todo, which shows as all of its
      assertions being todo; the same picture also fits a passed suite of todo tests, so
      both are allowed for those suites and for no other;
    - every remaining suite is passed, skipped ones included.
    """
    failed = sum("failed" in found or suite in failed_files for suite, found in statuses.items())
    todo_only = sum(found == {"todo"} for found in statuses.values())
    total = len(statuses)
    return {(total, total - failed - pending, failed, pending) for pending in range(todo_only + 1)}


def parse_test(data, roots):
    """vitest's JSON report, accepted only if every count agrees with the listed results.

    Each test total equals the number of assertions with that status (skipped tests are
    what the reporter counts as pending, todo on their own) and they add up to the total.
    The four suite totals must be one of the combinations suite_totals_allowed() derives
    from the files, describe blocks and statuses actually listed. A file is failed
    exactly when one of its assertions is, and ``success`` says the same.
    Returns the proof, or None for malformed, incomplete, contradictory or unsupported data.
    """
    assertions, failures, notes, seen = [], [], [], set()
    tally = dict.fromkeys(TEST_TOTALS, 0)
    suites, failed_files = {}, set()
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
            suites.setdefault((name,), set())
            states = suites[(name,)]
            if states:
                return None  # the same file under two spellings
            for item in entry["assertionResults"]:
                status, title, path, texts = (item["status"], item["title"], item["ancestorTitles"],
                                              item["failureMessages"])
                if (status not in TEST_STATUS or type(title) is not str or type(path) is not list
                        or type(texts) is not list or type(item["fullName"]) is not str
                        or not all(type(t) is str for t in (*path, *texts))
                        or bool(texts) != (status == "failed")):  # messages exactly on failures
                    return None
                path = tuple(path)
                for depth in range(len(path) + 1):
                    suites.setdefault((name, *path[:depth]), set()).add(status)
                tally[TEST_STATUS[status]] += 1
                assertions.append((name, path, title, status))
                if status == "failed":
                    failures.append((name, path, title, texts))
            if not states and not note:
                return None  # A file with no test and no explanation: nothing to go on.
            if note:  # The file reports a problem of its own, outside any assertion.
                notes.append(note)
            elif (state == "failed") != ("failed" in states):
                return None  # A file is failed exactly when one of its assertions is.
            if state == "failed":
                failed_files.add((name,))
    except (KeyError, TypeError, AttributeError):
        return None
    tally["numTotalTests"] = len(assertions)
    reported = tuple(data[key] for key in TEST_TOTALS[:4])
    if (any(data[key] != tally[key] for key in TEST_TOTALS[4:])
            or reported not in suite_totals_allowed(suites, failed_files)
            or data["success"] != (not failures and not failed_files and not notes)):
        return None
    files, failed_files = len(data["testResults"]), len(failed_files)
    return {"assertions": sorted(assertions), "failures": failures, "notes": notes,
            "failed": bool(failures) or bool(notes), "examined": len(assertions),
            "counts": {"files": {"passed": files - failed_files, "failed": failed_files, "total": files},
                       "suites": dict(zip(("total", "passed", "failed", "pending"), reported)),
                       "tests": {"passed": tally["numPassedTests"], "failed": len(failures),
                                 "skipped": tally["numPendingTests"],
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
        with open(logs["stdout"], "w+b") as out, open(logs["stderr"], "w+b") as err:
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
            # Read back through the descriptors the tool wrote to, not through their
            # paths, so nothing put at those paths meanwhile can be read instead.
            captured = {}
            for stream, handle in (("stdout", out), ("stderr", err)):
                os.lseek(handle.fileno(), 0, os.SEEK_SET)
                captured[stream] = read_descriptor(handle.fileno(), STREAM_CAP)
    except OSError as error:
        return dict(result, status="unavailable", reason=f"spawn_failed:{type(error).__name__}")
    result["exit_code"] = code
    problems, streams, unexplained = [], {}, []
    roots = sorted({str(snapshot), os.path.realpath(snapshot)}, key=len, reverse=True)
    for stream, (raw, cut) in captured.items():
        if cut:
            problems.append(f"{stream}_truncated")
        streams[stream] = stream_lines(raw, problems, stream)
    proof = None
    if name == "check":
        proof, unexplained = parse_check(streams["stdout"], roots)
        unexplained += streams["stderr"]
    else:
        written = "JSON report written to " + str(report_file)
        unexplained = [line for line in streams["stdout"] if line != written] + streams["stderr"]
        raw, cut = read_capped(report_file, RESULT_CAP)
        if raw is None or cut:  # absent, or not a regular file, or too large
            problems.append("result_missing_or_not_a_file" if raw is None else "result_truncated")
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
    said += [text[:LINE_CAP] for failure in (proof or {}).get("failures", ()) for text in failure[3]]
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


def exact_failure_text(text, first_line, roots):
    """True when a failure message is the expected line and nothing but its stack.

    After the exact first line only stack lines are allowed: "at ...", each pointing into
    the snapshot (its sources or its private dependencies), into Node itself ("node:") or
    at "<anonymous>". Any other line, a blank one or a second error included, fails.
    """
    lines = text.split("\n")
    if lines[-1] == "":
        lines.pop()  # one final line break
    if not lines or lines[0] != first_line or len(lines) > FRAME_LINES:
        return False
    for line in lines[1:]:
        frame = line.strip()
        if len(line) > LINE_CAP or not frame.startswith("at ") or line.rstrip() != line:
            return False
        place = frame[3:]
        if place.endswith(")") and " (" in place:
            place = place[place.rindex(" (") + 2:-1]
        if place.startswith("file://"):
            place = place[len("file://"):]
        if not (place.startswith("node:") or place == "<anonymous>"
                or any(place.startswith(root + "/") for root in roots)) or ".." in place.split("/"):
            return False
    return True


def same(name, before, after, grown=0):
    """True when a passing command covers and reports exactly what its baseline did.

    ``grown`` is the number of files the injection added to what the type check reads.
    Fewer or more tests, suites or checked files than that is a difference.
    """
    if name == "check":
        return (after["warnings"] == before["warnings"] and not after["errors"]
                and after["counts"]["files_with_problems"] == before["counts"]["files_with_problems"]
                and after["counts"]["files"] == before["counts"]["files"] + grown)
    return after["assertions"] == before["assertions"] and after["counts"] == before["counts"]


def exactly_injected(case, before, after, roots):
    """True when the result is the baseline plus the one exact injected failure, nothing else."""
    expect = CASES[case]["expect"]
    old, new = before["counts"], after["counts"]
    if CASES[case]["detector"] == "check":
        return (after["errors"] == [expect] and after["warnings"] == before["warnings"]
                and new == dict(old, errors=1, files=old["files"] + 1,
                                files_with_problems=old["files_with_problems"] + 1))
    name, title, first_line = expect
    grown = {"files": dict(old["files"], failed=1, total=old["files"]["total"] + 1),
             "suites": dict(old["suites"], failed=1, total=old["suites"]["total"] + 1),
             "tests": dict(old["tests"], failed=1, total=old["tests"]["total"] + 1)}
    return (after["assertions"] == sorted([*before["assertions"], (name, (), title, "failed")])
            and new == grown
            and len(after["failures"]) == 1 and after["failures"][0][:3] == (name, (), title)
            and len(after["failures"][0][3]) == 1
            and exact_failure_text(after["failures"][0][3][0], first_line, roots))


def verdict(case, commands, baseline, baseline_clean=True, roots=()):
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
    for name, run in by_name.items():  # Every injected file is one more file for the type check.
        if name != detector and not (
                run["status"] == "passed" and same(name, baseline[name]["_proof"], run["_proof"], 1)):
            return "inconclusive"  # The other commands must pass and cover what the baseline did.
    run, before = by_name[detector], baseline[detector]["_proof"]
    if run["status"] == "passed":
        return "missed" if same(detector, before, run["_proof"], 1) else "inconclusive"
    return "caught" if exactly_injected(case, before, run["_proof"], roots) else "inconclusive"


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
            versions, compared = check_dependencies(snapshot, node_modules)
            report["dependency_versions"] = versions
            report["lockfile_packages_matched"] = compared
            if node is None:
                raise Unavailable("node_missing")
            before = tree_state(node_modules)
            report["dependencies"] = private_copy(node_modules, snapshot / "node_modules")
            plan = plan_commands(snapshot, snapshot / "node_modules")  # tools from the copy only
            inject = CASES[case]["inject"]
            if inject:
                write_injection(snapshot, *inject)
                report["injected_file"] = inject[0]
            report["setup_seconds"] = round(perf_counter() - start, 3)
            for name, step in plan.items():
                report["commands"].append(
                    run_command(name, step, node, snapshot, work, timeout, redact))
            roots = sorted({str(snapshot), os.path.realpath(snapshot)})
            report["verdict"] = verdict(case, report["commands"], baseline, baseline_clean, roots)
        except Unavailable as error:
            report.setdefault("setup_seconds", round(perf_counter() - start, 3))
            report.update(verdict="unavailable", reason=str(error))
        except OSError as error:  # Disk full and the like in the helper's own file work.
            report.setdefault("setup_seconds", round(perf_counter() - start, 3))
            report.update(verdict="inconclusive", reason=f"helper_io_error:{type(error).__name__}")
    finally:
        cleanup = perf_counter()
        problem = remove_owned(work, (info.st_dev, info.st_ino))
        if problem is None and before is not None:
            try:  # The borrowed folder must be, entry for entry, what it was before the case.
                if tree_state(node_modules) != before:
                    problem = "borrowed_dependencies_changed"
            except (OSError, Unavailable):
                problem = "borrowed_dependencies_unreadable"
        report["borrowed_dependencies_unchanged"] = before is not None and problem is None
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
