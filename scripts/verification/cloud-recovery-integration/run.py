#!/usr/bin/env python3
"""Rebuild the combined cloud recovery tree (T498 to T501) and run the combined regression tests.

    python3 scripts/verification/cloud-recovery-integration/run.py                    # the current pins
    python3 scripts/verification/cloud-recovery-integration/run.py --full             # and the whole lib suite
    python3 scripts/verification/cloud-recovery-integration/run.py --pins original    # another pin set

It works in a private folder that it creates itself, new on every run, inside --work or the system
temporary folder: a detached git worktree of the pinned base, the four pinned commits merged onto
it, and this folder's test overlay copied in. Afterwards it removes that private folder and nothing
else. It never deletes --work, --target or anything it did not create, and it refuses a --work that
is a symbolic link. It changes no branch and pushes nothing.
The result is written to evidence/<pin set>/ next to this script, and evidence/EVIDENCE.md is
rewritten as a summary of every pin set on record. Full logs stay in the work folder and are never
copied here.

Like scripts/proof.py it only runs in a cloud container, and there are no retries: a failed step, a
step that ran no tests, a missing tool or a timeout is recorded as not passed.
"""
import argparse
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OVERLAY = HERE / "overlay"
EVIDENCE = HERE / "evidence"
DEFAULT_PINS = "refresh-9"
TEST_FILE = "cloud_recovery_combined_tests.rs"
FAKE_FILE = "fake_codex_cloud_recovery.sh"
HOST_FILE = "src-tauri/src/projects/autopilot_failure_tests.rs"
MOD_LINES = f'\n#[path = "{TEST_FILE}"]\nmod cloud_recovery_combined_tests;\n'
# Fixed, so the merge commits are the same on every run. The tree never depends on them.
IDENTITY = {"GIT_AUTHOR_NAME": "harness", "GIT_AUTHOR_EMAIL": "harness@example.invalid",
            "GIT_COMMITTER_NAME": "harness", "GIT_COMMITTER_EMAIL": "harness@example.invalid",
            "GIT_AUTHOR_DATE": "2000-01-01T00:00:00Z", "GIT_COMMITTER_DATE": "2000-01-01T00:00:00Z"}
TOOLS = {"git": ["git", "--version"], "cargo": ["cargo", "--version"], "rustc": ["rustc", "--version"],
         "python3": ["python3", "--version"], "sh": None, "node": ["node", "--version"], "npm": ["npm", "--version"]}
CARGO = re.compile(r"^test result: (?P<verdict>ok|FAILED)\. (?P<passed>\d+) passed; (?P<failed>\d+) failed; (?P<ignored>\d+) ignored", re.M)
FAILED_TEST = re.compile(r"^test (\S+) \.\.\. FAILED$", re.M)
PASSED_TEST = re.compile(r"^test (\S+) \.\.\. ok$", re.M)
TIMEOUT = 60 * 60


class Failed(Exception):
    pass


GIT_LOG = None  # set to the run's private log once there is one


# Git's automatic housekeeping can drop the registrations of worktrees whose folders are away,
# anybody's. No git command of this script may start it.
NO_HOUSEKEEPING = ["-c", "gc.auto=0", "-c", "maintenance.auto=false"]
# The worktrees this invocation created, and nothing else. Only these are ever unregistered.
CREATED = set()


def git(*args, cwd=None, env=None):
    out = subprocess.run(["git", *NO_HOUSEKEEPING, *args], cwd=cwd or ROOT, env={**os.environ, **(env or {})}, capture_output=True, text=True)
    if out.returncode:
        # What git printed can hold paths, remote addresses and names. It goes to the private log
        # only: the evidence gets the subcommand and the exit code.
        if GIT_LOG:
            with open(GIT_LOG, "a") as log:
                log.write(f"$ git {' '.join(args)}\nexit {out.returncode}\n{out.stderr}\n")
        raise Failed(f"git {args[0]} failed with exit code {out.returncode}")
    return out.stdout.strip()


def scrub(text, private=()):
    """Take local paths out of text that is written to the evidence."""
    text = str(text)
    for path, name in [*((str(p), "<work>") for p in private), (str(ROOT), "<repo>"), (str(Path.home()), "<home>"),
                       (tempfile.gettempdir(), "<tmp>")]:
        if path and path != "/":
            text = text.replace(path, name)
    return text


def private_child(work):
    """Create this run's own folder, new and private, inside `work`. Returns (child, parent).

    `work` is the caller's: it is used as given, never emptied and never removed. A symbolic link is
    refused, so the child cannot land somewhere the caller did not name.
    """
    if work is None:
        parent = Path(tempfile.gettempdir())
    else:
        if os.path.islink(work):
            raise SystemExit(f"--work must not be a symbolic link: {work}")
        if os.path.lexists(work) and not os.path.isdir(work):
            raise SystemExit(f"--work is not a folder: {work}")
        os.makedirs(work, exist_ok=True)
        parent = Path(work)
    parent = parent.resolve(strict=True)
    # mkdtemp creates it exclusively, with a random name, for this user only.
    child = Path(tempfile.mkdtemp(prefix="council-t503-run-", dir=parent))
    return child, parent


def remove_private(child, parent):
    """Remove the folder `private_child` made. Anything else is refused and left alone."""
    child = Path(child)
    if (child.parent != Path(parent) or not child.name.startswith("council-t503-run-")
            or os.path.islink(child) or not os.path.isdir(child)):
        raise Failed("refusing to remove a folder this run did not create")
    # Unregister the worktrees this invocation created, each by its own path. Never `git worktree
    # prune`: that drops every registration whose folder is away, such as another checkout on a
    # drive that is not mounted.
    left = []
    for tree in sorted(t for t in CREATED if t.parent == child):
        done = subprocess.run(["git", *NO_HOUSEKEEPING, "worktree", "remove", "--force", str(tree)], cwd=ROOT, capture_output=True)
        if done.returncode:
            left.append(tree.name)
        CREATED.discard(tree)
    # rmtree removes links themselves and never follows them.
    shutil.rmtree(child)
    if left:
        print(f"Note: git could not unregister this run's own worktree ({', '.join(left)}). Its folder is removed; "
              "the stale registration is left for the repository's owner. Nothing else was cleaned up.", flush=True)


def add_worktree(tree, commit):
    """Create a worktree for this invocation and remember it as ours."""
    tree = Path(tree)
    git("worktree", "add", "-q", "--detach", str(tree), commit)
    CREATED.add(tree)


def test_source(text, name):
    """The source of one top-level test function, from its `fn` line to its closing brace."""
    lines = text.splitlines()
    starts = [i for i, line in enumerate(lines) if re.match(rf"(async )?fn {re.escape(name)}\(", line)]
    if len(starts) != 1:
        return None
    for end in range(starts[0] + 1, len(lines)):
        if lines[end] == "}":
            return "\n".join(lines[starts[0]:end + 1])
    return None


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


class Run:
    def __init__(self, work):
        global GIT_LOG
        self.work = work
        self.logs = work / "logs"
        self.logs.mkdir(parents=True, exist_ok=True)
        GIT_LOG = self.logs / "git.log"
        self.steps = []
        self.facts = {}

    def step(self, key, title, body):
        """Run one step. Whatever happens is recorded; nothing is retried."""
        start = time.monotonic()
        entry = {"key": key, "title": title, "pass": False, "detail": "", "commands": []}
        self.steps.append(entry)
        self.current = entry
        print(f"[{key}] {title} ...", flush=True)
        try:
            entry["detail"] = body() or ""
            entry["pass"] = True
        except Failed as e:
            entry["detail"] = scrub(e, [self.work])
        except Exception as e:  # a harness defect is a failure too, never a pass
            with open(self.logs / "harness.log", "a") as log:
                log.write(f"{key}: {type(e).__name__}: {e}\n")
            entry["detail"] = f"harness error: {type(e).__name__} (see the private log)"
        entry["seconds"] = round(time.monotonic() - start)
        print(f"[{key}] {'pass' if entry['pass'] else 'FAIL'}: {entry['detail']} ({entry['seconds']} s)", flush=True)
        return entry["pass"]

    def command(self, shown, command, cwd, env=None):
        """Run a command with its output in the step's log. Returns (exit code, output)."""
        self.current["commands"].append(scrub(shown, [self.work]))
        log_path = self.logs / f"{self.current['key']}.log"
        with open(log_path, "a+") as log:
            log.write(f"$ {shown}\n")
            log.flush()
            start = log.tell()
            child = subprocess.Popen(command, cwd=cwd, env={**os.environ, **(env or {})}, stdin=subprocess.DEVNULL,
                                     stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            try:
                code = child.wait(TIMEOUT)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
                raise Failed(f"`{shown}` timed out after {TIMEOUT} s")
            log.seek(start)
            return code, log.read()

    def cargo_tests(self, shown, args, cwd, target):
        code, output = self.command(shown, ["cargo", *args], cwd, {"CARGO_TARGET_DIR": str(target)})
        results = list(CARGO.finditer(output))
        passed = sum(int(m["passed"]) for m in results)
        failed = sum(int(m["failed"]) for m in results)
        ignored = sum(int(m["ignored"]) for m in results)
        self.current.update(passed=passed, failed=failed, ignored=ignored, failing=sorted(set(FAILED_TEST.findall(output))),
                            # Names are kept for the steps where they are the point, not for whole suites.
                            ran_ok=sorted(set(PASSED_TEST.findall(output))) if self.current["key"] == "combined" or self.current["key"].endswith("-named") else [])
        if code or failed:
            names = ", ".join(self.current["failing"]) or "no test named in the output"
            raise Failed(f"exit code {code}; {passed} passed, {failed} failed, {ignored} ignored. Failing: {names}")
        if not passed:
            raise Failed("ran no tests")
        return f"{passed} tests passed, 0 failed, {ignored} ignored"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pins", default=DEFAULT_PINS, help=f"pin set: a file name in pins/ without .json (default: {DEFAULT_PINS})")
    parser.add_argument("--target", type=Path, help="cargo target folder to reuse (default: a new one in the work folder)")
    parser.add_argument("--work", type=Path, help="folder in which the run creates its own private folder (default: the system temporary folder). Never deleted.")
    parser.add_argument("--evidence", type=Path, default=EVIDENCE, help="where the results are written (default: evidence/ next to this script)")
    parser.add_argument("--full", action="store_true", help="also run the whole `cargo test --lib` suite of the combined tree")
    parser.add_argument("--keep", action="store_true", help="keep the run's private folder and its git worktree afterwards")
    args = parser.parse_args()
    if os.environ.get("CLAUDE_CODE_REMOTE") != "true" and os.environ.get("COUNCIL_PROOF_CLOUD") != "1":
        raise SystemExit("This doesn't look like a cloud container. Builds and tests must never run on the user's computers.\n"
                         "In a cloud worker that isn't recognised (Codex), set COUNCIL_PROOF_CLOUD=1.")
    pins_file = HERE / "pins" / f"{args.pins}.json"
    pins = json.loads(pins_file.read_text())
    if pins["name"] != args.pins:
        raise SystemExit(f"{pins_file} names itself {pins['name']}")
    work, parent = private_child(args.work)
    try:
        return execute(args, pins, pins_file, work)
    finally:
        if args.keep:
            print(f"Kept: {work}")
        else:
            remove_private(work, parent)


def execute(args, pins, pins_file, work):
    evidence = args.evidence
    tree = work / "combined"
    base = pins["base"]
    run = Run(work)
    facts = run.facts
    facts["pin_set"] = pins["name"]
    facts["notes"] = pins.get("notes", [])
    facts["base"] = base
    facts["pins"] = [{k: p[k] for k in ("task", "branch", "commit")} for p in pins["pins"]]
    facts["harness"] = {name: sha256(path) for name, path in
                        (("run.py", HERE / "run.py"), (f"pins/{args.pins}.json", pins_file),
                         (f"overlay/{TEST_FILE}", OVERLAY / TEST_FILE), (f"overlay/{FAKE_FILE}", OVERLAY / FAKE_FILE))}
    facts["harness_commit"] = git("rev-parse", "HEAD")
    facts["harness_dirty"] = bool(git("status", "--porcelain", "--", str(HERE.relative_to(ROOT)), ":!" + str(EVIDENCE.relative_to(ROOT))))

    def tools():
        found, missing = {}, []
        for name, version in TOOLS.items():
            if not shutil.which(name):
                missing.append(name)
                continue
            found[name] = subprocess.run(version, capture_output=True, text=True).stdout.strip() if version else "present"
        facts["tools"], facts["missing_tools"] = found, missing
        if missing:
            raise Failed(f"missing: {', '.join(missing)}")
        return ", ".join(f"{k} {v}" if v == "present" else v for k, v in found.items())

    def verify_pins():
        remote = "origin" in git("remote").split()
        facts["remote_checked"] = remote
        problems, seen, moved = [], {}, []
        for pin in pins["pins"]:
            if remote:
                # By name, as the branch is known on GitHub. FETCH_HEAD is what the branch is now.
                git("fetch", "-q", "origin", pin["branch"])
                tip = git("rev-parse", "FETCH_HEAD")
                pin["remote_tip"] = tip
                git("cat-file", "-e", f"{pin['commit']}^{{commit}}")
                # A branch may have moved on: the run is then about the pin, and says so. A pin
                # that is no longer in the branch's history is a different matter.
                if subprocess.run(["git", "merge-base", "--is-ancestor", pin["commit"], tip], cwd=ROOT).returncode:
                    problems.append(f"T{pin['task']}: the pinned commit is not in the history of the branch, now at {tip}")
                elif tip != pin["commit"]:
                    moved.append(f"T{pin['task']}")
            git("cat-file", "-e", f"{pin['commit']}^{{commit}}")
            if git("merge-base", base, pin["commit"]) != base:
                problems.append(f"T{pin['task']}: not built on the pinned base")
            paths = sorted(git("diff", "--name-only", f"{base}...{pin['commit']}").splitlines())
            pin["found_paths"] = paths
            if paths != sorted(pin["paths"]):
                problems.append(f"T{pin['task']}: changed paths differ from the pin set: {paths}")
            for path in paths:
                if path in seen:
                    problems.append(f"{path} is changed by both T{seen[path]} and T{pin['task']}")
                seen[path] = pin["task"]
        facts["pins"] = [{k: p.get(k) for k in ("task", "branch", "commit", "remote_tip", "found_paths")} for p in pins["pins"]]
        if problems:
            raise Failed("; ".join(problems))
        where = "each branch on origin is at its pin" if remote else "no origin remote here: pins checked against local objects only"
        if moved:
            where = f"moved past its pin on origin, with the pin still in its history: {', '.join(moved)}"
        return f"4 pins on base {base[:12]}, {len(seen)} changed paths, none shared; {where}"

    def reconstruct():
        add_worktree(tree, base)
        if git("rev-parse", "HEAD", cwd=tree) != base:
            raise Failed("the worktree is not at the pinned base")
        for pin in pins["pins"]:
            git("merge", "-q", "--no-ff", "--no-edit", "-m", f"Merge T{pin['task']}", pin["commit"], cwd=tree, env=IDENTITY)
        if git("status", "--porcelain", cwd=tree):
            raise Failed("the merged tree is not clean")
        facts["combined_commit"] = git("rev-parse", "HEAD", cwd=tree)
        facts["combined_tree"] = git("rev-parse", "HEAD^{tree}", cwd=tree)
        for pin in pins["pins"]:
            # Every path a branch changed is in the combined tree exactly as that branch has it.
            for path in pin["found_paths"]:
                if git("rev-parse", f"HEAD:{path}", cwd=tree) != git("rev-parse", f"{pin['commit']}:{path}"):
                    raise Failed(f"{path} differs from T{pin['task']}")
        if facts["combined_tree"] != pins["combined_tree"]:
            raise Failed(f"combined tree is {facts['combined_tree']}, the pin set expects {pins['combined_tree']}")
        # Variants a pin set expects inside one table-driven test: each must stand in that test's
        # source in the combined tree. Whether the test then runs and passes is its named step.
        found = 0
        for pin in pins["pins"]:
            for case in pin.get("source_cases", []):
                body = test_source((tree / case["path"]).read_text(), case["test"])
                if body is None:
                    raise Failed(f"no test {case['test']} in {case['path']}")
                missing = [m for m in case["variants"] if f'("{m}",' not in body]
                if missing:
                    raise Failed(f"{case['test']} has no variant named: {', '.join(missing)}")
                found += len(case["variants"])
        facts["source_cases"] = [{"task": pin["task"], **case} for pin in pins["pins"] for case in pin.get("source_cases", [])]
        seen_cases = f"; {found} named variants found in the source of their tests" if found else ""
        return f"tree {facts['combined_tree']}; each changed path equals its branch{seen_cases}"

    def overlay():
        shutil.copy2(OVERLAY / TEST_FILE, tree / "src-tauri/src/projects" / TEST_FILE)
        shutil.copy2(OVERLAY / FAKE_FILE, tree / "src-tauri/tests/fakes" / FAKE_FILE)
        with open(tree / HOST_FILE, "a") as f:
            f.write(MOD_LINES)
        status = sorted(line.strip() for line in git("status", "--porcelain", cwd=tree).splitlines())
        expected = sorted([f"M {HOST_FILE}", f"?? src-tauri/src/projects/{TEST_FILE}", f"?? src-tauri/tests/fakes/{FAKE_FILE}"])
        if status != expected:
            raise Failed(f"unexpected changes in the tree: {status}")
        if git("diff", "--numstat", cwd=tree).split() != ["3", "0", HOST_FILE]:
            raise Failed("the overlay changed more than the three added lines")
        facts["overlay"] = status
        return "2 files added, 3 lines appended to a test-only module; no production source changed"

    def frontend():
        # The app embeds ../dist at compile time.
        for shown, command in (("npm ci", ["npm", "ci"]), ("npx vite build", ["npx", "vite", "build"])):
            code, _ = run.command(shown, command, tree)
            if code:
                raise Failed(f"`{shown}`: exit code {code}")
        return "front end built for embedding"

    crate = tree / "src-tauri"
    target = (args.target or work / "target").resolve()
    facts["reused_target"] = bool(args.target)

    def compile_all():
        shown = "cargo test --locked --no-run"
        code, output = run.command(shown, ["cargo", "test", "--locked", "--no-run"], crate, {"CARGO_TARGET_DIR": str(target)})
        warnings = len(re.findall(r"^warning: ", output, re.M))
        errors = len(re.findall(r"^error", output, re.M))
        run.current.update(warnings=warnings, errors=errors)
        if code:
            raise Failed(f"exit code {code}, {errors} error lines")
        built = len(re.findall(r"^\s+Executable ", output, re.M))
        if not built:
            raise Failed("no test executable was built")
        return f"library, app binary and {built} test executables compiled ({warnings} warning lines)"

    def tests(filters, skip=()):
        tail = [*filters, *(x for s in skip for x in ("--skip", s))]
        shown = "cargo test --locked --lib -- " + " ".join(tail)
        return lambda: run.cargo_tests(shown, ["test", "--locked", "--lib", "--", *tail], crate, target)

    def exact(names):
        def body():
            # First ask the test executable which tests it has, so a name that is not in this tree
            # is reported by name and never passes for another test.
            listing = "cargo test --locked --lib -- --list"
            code, output = run.command(listing, ["cargo", "test", "--locked", "--lib", "--", "--list"], crate, {"CARGO_TARGET_DIR": str(target)})
            if code:
                raise Failed(f"`{listing}` ended with exit code {code}")
            have = {line[:-len(": test")] for line in output.splitlines() if line.endswith(": test")}
            missing = [n for n in names if n not in have]
            if missing:
                raise Failed("not a test of this tree: " + ", ".join(missing))
            shown = "cargo test --locked --lib -- --exact " + " ".join(names)
            detail = run.cargo_tests(shown, ["test", "--locked", "--lib", "--", "--exact", *names], crate, target)
            if run.current["passed"] != len(names) or run.current["ran_ok"] != sorted(names):
                raise Failed(f"{run.current['passed']} of {len(names)} named tests ran")
            return f"all {len(names)} named tests ran and passed: " + ", ".join(n.rsplit("::", 1)[-1] for n in names)
        return body

    ok = run.step("tools", "Tools", tools)
    ok = ok and run.step("pins", "Pins and paths", verify_pins)
    ok = ok and run.step("tree", "Combined tree", reconstruct)
    ok = ok and run.step("overlay", "Test overlay", overlay)
    ok = ok and run.step("frontend", "Front end for embedding", frontend)
    ok = ok and run.step("compile", "Compilation of every target", compile_all)
    if ok:
        # Later steps still run after a failure here: each result is evidence of its own.
        left_out = pins.get("skip_combined", [])
        facts["combined_left_out"] = {"filters": left_out, "reason": pins.get("skip_reason", "")} if left_out else None
        run.step("combined", "Combined regression tests (this harness)", tests(["t503_", "--test-threads=1"], skip=left_out))
        for pin in pins["pins"]:
            run.step(f"t{pin['task']}", f"T{pin['task']}'s own tests in the combined tree", tests(pin["tests"], skip=["t503_"]))
            if pin.get("exact_tests"):
                run.step(f"t{pin['task']}-named", f"T{pin['task']}'s named cases, each by its exact name", exact(pin["exact_tests"]))
        if args.full:
            run.step("full", "Whole lib suite of the combined tree", tests([], skip=["t503_"]))
    planned = 6 + 1 + len(pins["pins"]) + sum(1 for p in pins["pins"] if p.get("exact_tests")) + (1 if args.full else 0)
    not_run = planned - len(run.steps)

    result = {"pass": all(s["pass"] for s in run.steps) and not not_run, "steps_not_run": not_run, "full": args.full, **facts,
              "steps": [{k: v for k, v in s.items()} for s in run.steps]}
    out = evidence / pins["name"]
    out.mkdir(parents=True, exist_ok=True)
    (out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    (out / "EVIDENCE.md").write_text(report(result))
    (evidence / "EVIDENCE.md").write_text(summary(evidence))
    print(report(result))
    print(f"Logs (not for committing): {run.logs}")
    return 0 if result["pass"] else 1


def report(r):
    lines = [f"# Combined cloud recovery run, pin set `{r['pin_set']}`: {verdict(r)}", "",
             "Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.",
             "It reports what this harness ran. It is not a review verdict on any branch.", "",
             *[f"> {note}\n" for note in r.get("notes", [])],
             f"- Base: `{r['base']}`"]
    for p in r.get("pins", []):
        tip = p.get("remote_tip")
        seen = "branch tip on origin matched" if tip == p["commit"] else (
            f"**the branch on origin had moved on to `{tip}`, which this run did not test**" if tip else "branch tip not checked")
        lines.append(f"- T{p['task']}: `{p['commit']}` ({seen})")
    lines += [f"- Combined tree: `{r.get('combined_tree', 'not built')}` (merge commit `{r.get('combined_commit', 'none')}`, fixed identity and date)",
              f"- Overlay on that tree: {', '.join(f'`{o}`' for o in r.get('overlay', [])) or 'not applied'}",
              f"- Harness commit `{r['harness_commit']}`{', with uncommitted harness changes' if r['harness_dirty'] else ''}; file hashes (sha256):"]
    lines += [f"  - `{name}` `{digest}`" for name, digest in r["harness"].items()]
    lines += [f"- Tools: {', '.join(f'{k}: {v}' for k, v in r.get('tools', {}).items()) or 'not checked'}",
              f"- Missing tools: {', '.join(r.get('missing_tools', [])) or 'none'}",
              f"- Cargo target folder: {'reused from an earlier build in this container, so compile times are not from scratch' if r.get('reused_target') else 'new'}", "",
              "| Step | Result | Time | Commands |", "|---|---|---|---|"]
    for s in r["steps"]:
        commands = "<br>".join(f"`{c}`" for c in s["commands"]) or "git only"
        lines.append(f"| {s['title']} | {'pass' if s['pass'] else '**FAIL**'}: {s['detail']} | {s.get('seconds', 0)} s | {commands} |")
    if r["steps_not_run"]:
        lines += ["", f"**{r['steps_not_run']} planned steps did not run** because an earlier step failed. They are not passes."]
    lines += left_out_lines(r)
    if not r["full"]:
        lines += ["", "The whole lib suite was not run in this run (`--full`)."]
    named = [s for s in r["steps"] if (s["key"] == "combined" or s["key"].endswith("-named")) and s.get("ran_ok")]
    for s in named:
        lines += ["", f"{s['title']}: the test output names these as run and passed:",
                  *[f"- `{name.rsplit('::', 1)[-1]}`" for name in s["ran_ok"]]]
    for case in r.get("source_cases", []):
        lines += ["", f"Variants found by name in the source of `{case['test']}` (T{case['task']}), which ran in the named step:",
                  ", ".join(f"`{v}`" for v in case["variants"])]
    failing = [(s["title"], name) for s in r["steps"] for name in s.get("failing", [])]
    if failing:
        lines += ["", "Failing tests:", *[f"- {title}: `{name}`" for title, name in failing]]
    return "\n".join(lines) + "\n"


def left_out_lines(r):
    out = r.get("combined_left_out")
    if not out:
        return []
    return ["", f"**Combined tests not run on this pin set** ({out['reason']}): " + ", ".join(f"`{f}*`" for f in out["filters"])
            + ". They are not passes."]


def verdict(r):
    if r["pass"]:
        return "every step passed"
    return "NOT PASSED"


def summary(evidence=EVIDENCE):
    """evidence/EVIDENCE.md: one section for every pin set that has a result on record."""
    lines = ["# Combined cloud recovery runs on record", "",
             "Written by `run.py` from the results in this folder. Do not edit by hand.",
             "A run in which every step passed means the listed commands passed on the listed tree. It is not a",
             "review verdict, and it covers only what the README's test table describes, within its limits.", ""]
    for file in sorted(Path(evidence).glob("*/result.json")):
        r = json.loads(file.read_text())
        name = r["pin_set"]
        lines += [f"## Pin set `{name}`: {verdict(r)}", "", *[f"> {note}\n" for note in r.get("notes", [])],
                  f"- Base `{r['base']}`, combined tree `{r.get('combined_tree', 'not built')}`",
                  "- Pins: " + ", ".join(f"T{p['task']} `{p['commit']}`" for p in r.get("pins", []))]
        moved = [f"T{p['task']} (now `{p['remote_tip']}`)" for p in r.get("pins", []) if p.get("remote_tip") not in (None, p["commit"])]
        if moved:
            lines.append(f"- Branches that had moved past their pin when this ran, untested here: {', '.join(moved)}")
        lines += [f"- Missing tools: {', '.join(r.get('missing_tools', [])) or 'none'}", "", "| Step | Result |", "|---|---|"]
        lines += [f"| {s['title']} | {'pass' if s['pass'] else '**FAIL**'}: {s['detail']} |" for s in r["steps"]]
        if r["steps_not_run"]:
            lines.append(f"\n**{r['steps_not_run']} planned steps did not run.** They are not passes.")
        lines += left_out_lines(r)
        failing = [name for s in r["steps"] for name in s.get("failing", [])]
        lines += [*(["", "Failing tests: " + ", ".join(f"`{n}`" for n in failing)] if failing else []),
                  "", f"Details, commands and times: [{name}/EVIDENCE.md]({name}/EVIDENCE.md).", ""]
    lines += ["## Limitations", "",
              "- The CLIs are stand-ins. No provider, account or network was used, and no real `codex` or `claude` ran.",
              "- A restart is a second application state on the same or a copied database, not a process exit.",
              "- The 45 minute reporting bound is crossed by back-dating the saved times of a record the real code wrote.",
              "- Model routing is set aside for the reviewer's lost turn, which is a follow-up turn, not a first turn.",
              "- Claude web sessions beside these workers, the app window, and the release build are not covered.",
              "- Results are for the pinned commits only. See the README for the observations the tests record and for the full limits.", ""]
    return "\n".join(lines)


if __name__ == "__main__":
    sys.exit(main())
