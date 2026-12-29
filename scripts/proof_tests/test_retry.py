"""`proof.py --retry`: what an author's own earlier passes may stand for after a fix, and all that must not."""
import contextlib
import hashlib
import io
import json
import os
import re
import shutil
import signal
import site
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import proof  # noqa: E402

REPO = Path(proof.__file__).resolve().parents[1]
ALL = sorted(proof.STEPS)
APP = ["build", "restart", "rust", "sandbox"]  # the build and all that uses what it makes

# The script as it is, with its eight checks replaced by ones that do as the test tells them and say that they ran.
STAND_IN = """
def stand_in(name):
    told = ROOT.parent / "told"

    def check(_):
        (OUT / f"{name}.log").write_text(f"{name} ran on {git('rev-parse', 'HEAD')}\\n")
        with open(told / "ran", "a") as ran:
            ran.write(name + "\\n")
        say = (told / name).read_text() if (told / name).exists() else "pass"
        if say == "wait":
            (told / "pid").write_text(str(os.getpid()))
            while (told / name).read_text() in ("wait", ""):  # empty for a moment while it is written
                time.sleep(0.02)
            say = (told / name).read_text()
        if say.startswith("run "):  # a check that starts one of the tools
            if subprocess.run(say[4:].split(), capture_output=True).returncode:
                raise Failed("a tool failed")
        if say == "litter":
            (ROOT / "left-behind").write_text("x")
        if name == "build":  # like the real one, it makes the front end of this commit, also when it fails later
            for made in ("dist/index.html", "src-tauri/gen/schema.json"):
                (ROOT / made).parent.mkdir(parents=True, exist_ok=True)
                (ROOT / made).write_text((ROOT / "src/main.ts").read_text() if (ROOT / "src/main.ts").exists() else "")
        if name == "offline":  # like the real one, it writes over its own files and leaves any other
            core = ROOT / "src-tauri/target/core"
            core.mkdir(parents=True, exist_ok=True)
            (core / "lib.rs").write_text("made")
            if not (core / "tests").is_symlink():
                (core / "tests").symlink_to("../../tests")
            if (core / "build.rs").exists():
                raise Failed("a build script that isn't in the commit")
        if say.startswith("write "):  # something outside changes while this check runs
            Path(say.split(" ", 1)[1]).parent.mkdir(parents=True, exist_ok=True)
            Path(say.split(" ", 1)[1]).write_text("changed meanwhile")
        if say == "spoil":
            (ROOT / "dist/index.html").write_text("not what the build made")
        if say == "fail":
            raise Failed("it broke")
        if say == "needs dist" and "bad" in (ROOT / "dist/index.html").read_text():
            raise Failed("the front end is bad")
        for picture in PICTURES.get(name, []) if say != "no pictures" else []:
            (OUT / picture).write_text("a picture")
        if say == "no log":
            (OUT / f"{name}.log").unlink()
        return f"{name} works"
    return check

# What goes wrong around the checks: a line that can't be written, and an end at the worst moment.
def told(what):
    return (ROOT.parent / "told" / what).exists()
really_record, really_report, really_made = record, report, made_files
planted = set()
def made_files(name):
    # What `then <path>` asks for is written once the check that says it is over: after a look at what it made.
    found = really_made(name)
    for check in ("build", "offline"):
        say = (ROOT.parent / "told" / check).read_text() if told(check) else ""
        if say.startswith("then ") and (OUT / f"{check}.log").exists() and check not in planted:
            planted.add(check)
            (ROOT / "src-tauri/target" / say[5:]).parent.mkdir(parents=True, exist_ok=True)
            (ROOT / "src-tauri/target" / say[5:]).write_text("not cargo's")
    return found
def record(entry):
    if told("die before " + entry["event"]):
        os._exit(9)
    return False if told("lose " + entry["event"]) else really_record(entry)
def report(result):
    if told("die before report"):
        os._exit(9)
    return really_report(result)
STEPS = {name: (stand_in(name), step[1]) for name, step in STEPS.items()}
missing = lambda: []
wait, time.sleep = time.sleep, lambda seconds: wait(min(seconds, 0.05))  # `follow` looks once a second
environment = lambda: "a stand-in"
SYSTEM = ()  # all of /usr takes a second each time, and the tools here are the stand-ins
really_folders = tool_folders
tool_folders = lambda environ: (found := really_folders(environ)) and [f for f in found if not f.startswith("/usr")]
root_access = lambda: []
# The stand-ins for the tools answer as they are told, which no script of anybody else may. They pass for the container's own.
really_came = came_with
came_with = lambda path: (Path(path).parent == ROOT.parent.resolve() / "tools/bin" and Path(path).read_bytes().startswith((b'#!/bin/sh\\n[ "$TOOL_FAILS" =', b'#!/bin/sh\\n[ "$1" = ci ]'))
                          or really_came(path))
"""
# `npm ci` puts what the registry holds in place of what was there.
NPM = """#!/bin/sh
[ "$1" = ci ] && cd .. && [ -d registry ] && { /bin/rm -rf repo/node_modules; /bin/cp -r registry repo/node_modules; }
echo npm 1
"""
TOOL = '#!/bin/sh\n[ "$TOOL_FAILS" = NAME ] && exit 1\necho "NAME $TOOL_SAYS"\n'


class Repo(unittest.TestCase):
    """A checkout with Council's layout, in what looks like one Claude cloud worker's container."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.home, self.root = Path(folder.name), Path(folder.name) / "repo"
        source = Path(proof.__file__).read_text().replace('\nif __name__ ==', STAND_IN + '\nif __name__ ==')
        # These checkouts lie below /tmp, where a file of any other program can look like a setting.
        self.assertIn("for folder in ROOT.parents:", source)
        source = source.replace("for folder in ROOT.parents:", "for folder in ROOT.parents[:1]:")
        files = {".gitignore": "target/\nnode_modules/\ndist/\nsrc-tauri/gen/\n", "scripts/proof.py": source, "package.json": '{"version": "1.0.0"}\n',
                 "src-tauri/tauri.conf.json": '{"version": "1.0.0"}\n', "src-tauri/Cargo.toml": '[package]\nname = "x"\nversion = "1.0.0"\n',
                 "src-tauri/src/lib.rs": "", "src-tauri/tests/integration.rs": "", "src/main.ts": "", "docs/a.md": "Words enough for git to know this file again after a move.\n" * 3}
        for path, text in files.items():
            self.write(path, text)
        self.bin = self.home / "tools/bin"
        self.bin.mkdir(parents=True)
        for tool in ("npm", "rustc", "cargo", "node", "cc", "pkg-config", "dpkg-query"):
            (self.bin / tool).write_text(TOOL.replace("NAME", tool))
            (self.bin / tool).chmod(0o755)
        (self.bin / "npm").write_text(NPM)
        # Nothing else of this machine's path: every program on it, and its Node packages, would be looked at in every run.
        (self.bin / "git").symlink_to(shutil.which("git"))
        outside = {k: v for k, v in os.environ.items() if k in ("LANG", "LC_ALL", "TMPDIR")}
        self.env = {**outside, "HOME": folder.name, "PATH": str(self.bin), "TOOL_SAYS": "1.0", "TOOL_FAILS": "", "COUNCIL_PROOF_CLOUD": "1",
                    "CLAUDE_CODE_REMOTE_SESSION_ID": "the author's session", "CLAUDE_CODE_CONTAINER_ID": "the author's container"}
        self.git("init", "-q")
        self.base = self.commit("main")
        self.first = self.change("docs/b.md")  # main itself is never spared a check
        self.user = None  # who runs the proof, when that is somebody else
        self.told = self.home / "told"
        self.told.mkdir(parents=True)

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text)

    def git(self, *args):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", *args], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, message, **files):
        for path, text in files.items():
            self.write(path.replace("__", "/"), text)
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")

    def change(self, path, text=None):
        """Commit a change to one file and return the commit."""
        self.write(path, text if text is not None else f"changed {time.time_ns()}\n")
        return self.commit(f"change {path}")

    def tell(self, **says):
        for name, say in says.items():
            (self.told / name).write_text(say)

    def prove(self, *flags, code=0, **env):
        """Run the proof and return (the checks that ran, its report). `code`: the exit code it must end with."""
        (self.told / "ran").unlink(missing_ok=True)
        got = subprocess.run([sys.executable, "-B", "scripts/proof.py", "--base", self.base, *flags], cwd=self.root, env={**self.env, **env},
                             capture_output=True, text=True, timeout=120, user=self.user)
        self.assertEqual(got.returncode, code, got.stdout + got.stderr)
        ran = sorted((self.told / "ran").read_text().split()) if (self.told / "ran").exists() else []
        return ran, got.stdout + got.stderr

    def retry(self, **env):
        return self.prove("--retry", **env)

    def result(self):
        return json.loads((self.root / "src-tauri/target/proof/proof.json").read_text())

    def reused(self):
        return {s["name"]: s["commit"] for s in self.result()["reused"]}

    def kept(self, name):
        """A file that the last run kept beside its record."""
        return max((self.store() / "runs").glob("*/" + name), key=lambda f: f.stat().st_mtime_ns)

    def store(self, root=None):
        return self.home / ".cache/council-proof" / hashlib.sha256(str(root or self.root).encode()).hexdigest()[:12]


class Reuse(Repo):
    """What is not run again, and that the report says so."""

    def test_the_plain_proof_runs_every_check_every_time(self):
        for _ in range(2):
            ran, said = self.prove()
            self.assertEqual(ran, ALL)
            self.assertIn("**Council proof: PASS**", said)
            self.assertNotIn("Not run again", said)
            self.assertNotIn("reused", self.result())

    def test_front_end_tests_that_read_a_rust_file_run_after_a_rust_fix(self):
        self.prove()
        self.change("src-tauri/src/lib.rs")
        self.tell(frontend="fail")  # as when a limit changed on one side only
        ran, said = self.prove("--retry", code=1)
        self.assertIn("frontend", ran)
        self.assertEqual(self.reused(), {"types": self.first})

    def test_after_a_rust_fix_only_the_front_end_types_stand(self):
        self.tell(rust="fail")
        self.assertEqual(self.prove(code=1)[0], ALL)
        self.tell(rust="pass")
        fix = self.change("src-tauri/src/lib.rs")
        ran, said = self.retry()
        self.assertEqual(ran, sorted(set(ALL) - {"types"}))
        self.assertEqual(self.reused(), {"types": self.first})
        # Reused and run are told apart, with the commit each reused check really passed on, in full.
        self.assertIn("**Council proof: PASS, on a retry that took 1 of 8 checks from earlier passes**", said)
        self.assertIn(f"| Front-end types | `{self.first}` | types works |", said)
        self.assertEqual([s["name"] for s in self.result()["steps"]], [n for n in proof.STEPS if n != "types"])
        self.assertNotIn("| Front-end types | pass", said)
        self.assertIn("Rust, coordinator and worker, and device tests: it did not pass the last time it ran here", said)
        self.assertIn(f"Whole app build: `src-tauri/src/lib.rs` changed since its pass on `{self.first}`", said)
        self.assertEqual(self.result()["commit"], fix)

    def test_after_a_front_end_fix_only_the_headless_check_stands(self):
        self.tell(frontend="fail")
        self.prove(code=1)
        self.tell(frontend="pass")
        self.change("src/main.ts")
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))
        self.assertEqual(self.reused(), {"offline": self.first})

    def test_a_failure_on_the_same_commit_runs_again_with_what_it_needs(self):
        for failed, runs in (("restart", APP), ("sandbox", APP), ("rust", APP), ("offline", ["offline"]), ("types", ["types"]), ("build", APP)):
            self.tell(**{failed: "fail"})
            self.assertEqual(self.prove(code=1)[0], ALL if failed != "build" else sorted({*ALL} - {*APP} | {"build"}))
            self.tell(**{failed: "pass"})
            ran, said = self.retry()
            self.assertEqual(ran, runs, failed)
            # What the build makes and what uses it only ever come from the same run.
            if failed in ("restart", "sandbox", "rust"):
                self.assertIn(f"Whole app build: {proof.STEPS[failed][1]} runs again and needs what this makes", said)
                other = "rust" if failed != "rust" else "sandbox"
                self.assertIn(f"{proof.STEPS[other][1]}: Whole app build runs again, and this needs what that makes", said)
            ran, said = self.retry()
            self.assertEqual(ran, [])
            self.assertIn("Nothing had to run again.", said)
            self.assertNotIn("and why", said)

    def test_a_reused_check_keeps_its_log_and_pictures(self):
        self.prove()
        self.change("src/main.ts")
        out = self.root / "src-tauri/target/proof"
        self.retry()
        self.assertEqual((next((out / "reused").iterdir()) / "offline.log").read_text(), f"offline ran on {self.first}\n")
        self.assertFalse((out / "offline.log").exists())
        self.retry()
        # From two runs now. Each has its own report, and neither takes the other's place.
        kept = {json.loads((run / "proof.json").read_text())["commit"]: sorted(f.name for f in run.iterdir()) for run in (out / "reused").iterdir()}
        self.assertEqual(kept, {self.first: ["offline.log", "proof.json", "proof.md"], self.git("rev-parse", "HEAD"): sorted(
            [*(f"{n}.log" for n in ALL if n != "offline"), "window-1.png", "window-2.png", "proof.json", "proof.md"])})
        for check in self.result()["reused"]:
            self.assertIn(f"`reused/{check['run']}/` |", (out / "proof.md").read_text())
            self.assertEqual((out / "reused" / check["run"] / f"{check['name']}.log").read_text(), f"{check['name']} ran on {check['commit']}\n")

    def test_the_commit_a_check_passed_on_never_moves_forward(self):
        self.prove()
        second = self.change("src/main.ts")
        self.retry()
        self.assertEqual(self.reused(), {"offline": self.first})
        third = self.change("src/main.ts")
        self.retry()
        # Still the commit it ran on, not the last one it was reused on.
        self.assertEqual(self.reused(), {"offline": self.first})
        ends = [json.loads(line) for line in (self.store() / "runs.jsonl").read_text().splitlines() if '"end"' in line]
        self.assertEqual([("offline" in e["passed"], e["commit"]) for e in ends], [(True, self.first), (False, second), (False, third)])
        # So a later change on the Rust side is held against the first commit, and the front-end types against the third.
        self.change("src-tauri/src/lib.rs")
        ran, said = self.retry()
        self.assertEqual(ran, sorted(set(ALL) - {"types"}))
        self.assertEqual(self.reused(), {"types": third})
        self.assertIn(f"Orchestration without the desktop: `src-tauri/src/lib.rs` changed since its pass on `{self.first}`", said)

    def test_a_retry_with_nothing_to_go_on_is_the_whole_proof(self):
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("**Council proof: PASS**", said)
        self.assertIn("Asked to retry, but nothing could be taken from an earlier pass. Front-end tests: it has not run here before", said)


class NoReuse(Repo):
    """Everything that makes an earlier pass count for nothing."""

    def passed(self):
        self.assertEqual(self.prove()[0], ALL)

    def test_a_change_anywhere_else_reaches_every_check(self):
        self.passed()
        for path in ("docs/a.md", "package.json", "package-lock.json", "src-tauri/Cargo.lock", "src-tauri/build.rs", "vite.config.ts",
                     "scripts/orchestration-offline.py", ".github/workflows/main.yml", "README.md", "new-at-the-top", "src-tauri/src/a.test.ts"):
            self.change(path, '{"version": "1.0.0", "private": true}\n' if path == "package.json" else None)
            ran, said = self.retry()
            self.assertEqual(ran, ALL, path)
            self.assertIn(f"`{path}` changed since its pass on", said)

    def test_a_file_moved_or_deleted_counts_at_both_ends(self):
        self.passed()
        # Out of docs into src/: the new path alone would spare the headless check.
        self.git("mv", "docs/a.md", "src/a.md")
        self.commit("move")
        self.assertEqual(self.retry()[0], ALL)
        self.git("rm", "-q", "src/a.md")
        self.commit("delete what is no source file")
        self.assertEqual(self.retry()[0], ALL)
        self.change("src/lib/a.ts")
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))
        self.git("rm", "-q", "src/lib/a.ts")
        self.commit("delete a source file")
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))
        self.git("mv", "src/main.ts", "src-tauri/src/main.rs")
        self.commit("move across")
        self.assertEqual(self.retry()[0], ALL)

    def test_a_manifest_lock_file_or_setting_inside_the_source_folders_reaches_every_check(self):
        self.passed()
        nested = ("src/package-lock.json", "src/lib/package.json", "src-tauri/tests/fixture/Cargo.lock", "src-tauri/src/x/Cargo.toml",
                  "src-tauri/src/build.rs", "src/vite.config.ts", "src/lib/vitest.setup.ts", "src-tauri/src/.cargo/config.toml", "src/.npmrc")
        for path in nested:  # added, then changed
            for _ in range(2):
                self.change(path)
                ran, said = self.retry()
                self.assertEqual(ran, ALL, path)
                self.assertIn(f"`{path}` changed since its pass on", said)
        # Moved to where it would be a source file, and a source file moved to where it is one of these.
        for before, after in (("src-tauri/src/build.rs", "src-tauri/src/built.rs"), ("src-tauri/src/built.rs", "src-tauri/src/x/build.rs"),
                              ("src/vite.config.ts", "src/vite.ts"), ("src/vite.ts", "src/lib/setup.ts"), ("src/main.ts", "src/package.json"),
                              ("src-tauri/tests/fixture/Cargo.lock", "src-tauri/tests/fixture/lock.rs")):
            self.git("mv", before, after)
            self.commit(f"move {before}")
            self.assertEqual(self.retry()[0], ALL, before)
        # Deleted.
        for path in ("src/package-lock.json", "src/lib/package.json", "src-tauri/src/x/Cargo.toml", "src-tauri/src/x/build.rs", "src/lib/setup.ts",
                     "src-tauri/src/.cargo/config.toml", "src/.npmrc"):
            self.git("rm", "-q", path)
            self.commit(f"delete {path}")
            self.assertEqual(self.retry()[0], ALL, path)
        # With all of that behind, a plain source file is still told apart.
        self.change("src-tauri/src/lib.rs")
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"types"}))

    def test_a_link_or_another_repository_among_the_changes_reaches_every_check(self):
        self.passed()
        (self.root / "src/lib").mkdir()
        (self.root / "src/lib/linked.ts").symlink_to("../../package.json")
        self.commit("a link that looks like a source file")
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("files here are not as committed, or can't be told apart", said)
        (self.root / "src/lib/linked.ts").unlink()
        self.write("src/lib/linked.ts", "now a file")
        self.commit("the link becomes a file")
        for _ in range(2):  # the passes from before the link, and those from while it was there
            self.assertEqual(self.retry()[0], ALL)
            self.write("src/lib/linked.ts", "another")
            self.commit("the file changes")
            self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))
            self.git("rm", "-q", "src/lib/linked.ts")
            (self.root / "src/lib").mkdir(exist_ok=True)
            (self.root / "src/lib/linked.ts").symlink_to("../../package.json")
            self.commit("a link again")
            self.assertEqual(self.retry()[0], ALL)
            (self.root / "src/lib/linked.ts").unlink()
            self.write("src/lib/linked.ts", "a file again")
            self.commit("a file again")

    def test_a_link_in_the_commit_never_lets_a_check_stand(self):
        # The commit only holds the link's words. What it points to can change with nothing in the checkout changing.
        outside = self.home / "outside.ts"
        outside.write_text("good")
        (self.root / "src/linked.ts").symlink_to(outside)
        self.commit("a link to outside")
        self.passed()
        self.assertEqual(self.retry()[0], ALL)
        outside.write_text("evil")
        self.tell(types="fail")
        self.assertEqual(self.retry(code=1)[0], ALL)

    def test_an_older_pass_is_stale_once_the_check_failed_since(self):
        self.passed()
        self.tell(offline="fail")
        self.change("src-tauri/src/lib.rs", "broken")
        self.retry(code=1)
        # Back to the very tree that passed. The last run of the headless check still failed.
        self.tell(offline="pass")
        self.change("src-tauri/src/lib.rs", "")
        self.assertEqual(self.git("rev-parse", "HEAD^{tree}"), self.git("rev-parse", f"{self.first}^{{tree}}"))
        ran, said = self.retry()
        self.assertEqual(ran, sorted(set(ALL) - {"types"}))
        self.assertIn("Orchestration without the desktop: it did not pass the last time it ran here", said)

    def test_a_run_that_was_cut_off_proves_nothing_and_voids_what_it_set_out_to_run(self):
        self.passed()
        self.tell(offline="wait")
        child = subprocess.Popen([sys.executable, "-B", "scripts/proof.py", "--base", self.base], cwd=self.root, env=self.env,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while not (self.told / "pid").exists() or not (self.told / "pid").read_text():
            time.sleep(0.02)
        os.kill(int((self.told / "pid").read_text()), signal.SIGKILL)
        self.assertEqual(child.wait(30), 2)
        self.tell(offline="pass")
        # The checks it finished passed, and the ones before them passed in a whole run. None of that is on record as a pass.
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("Front-end tests: its last run here was cut off", said)

    def test_a_pass_while_the_checkout_changed_doesnt_count(self):
        self.tell(types="litter")
        ran, said = self.prove(code=1)
        self.assertIn("files or the commit changed while the checks ran", said)
        (self.root / "left-behind").unlink()
        self.tell(types="pass")
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("Whole app build: the checkout or the tools changed while it last ran", said)

    def test_evidence_that_isnt_whole_is_no_evidence(self):
        self.passed()
        runs = self.store() / "runs.jsonl"
        log = self.kept("rust.log")
        whole = log.read_text()
        log.write_text("rust ran on something else\n")
        self.assertEqual(self.retry()[0], APP)
        self.passed()
        self.kept("window-1.png").unlink()
        ran, said = self.retry()
        self.assertEqual(ran, APP)
        self.assertIn(f"Real app opens, closes and reopens: the report, log or pictures of its pass on `{self.first}` are gone or were changed", said)
        # A line cut off while it was written may have been a failure.
        self.passed()
        with open(runs, "a") as record:
            record.write('{"event": "end", "run": "x", "pas')
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("the record of earlier runs here is damaged or not whole", said)
        # A pass that no run on record set out to make, a pass with parts missing, and no record at all.
        self.passed()
        end = json.loads([line for line in runs.read_text().splitlines() if '"end"' in line][-1])
        self.tell(rust="fail")
        self.prove(code=1)
        self.tell(rust="pass")
        with open(runs, "a") as record:
            record.write("\n" + json.dumps({**end, "run": "made-up"}) + "\n")
        self.assertEqual(self.retry()[0], ALL)
        # Nor a second ending, with passes in it, for a run that already ended with a failure.
        self.tell(rust="fail")
        self.prove(code=1)
        self.tell(rust="pass")
        failed = json.loads([line for line in runs.read_text().splitlines() if '"start"' in line][-1])["run"]
        with open(runs, "a") as record:
            record.write("\n" + json.dumps({**end, "run": failed, "passed": {"rust": {**end["passed"]["rust"], "files": {}}}}) + "\n")
        self.assertEqual(self.retry()[0], ALL)
        self.passed()
        text = runs.read_text()
        for without in ("identity", "surroundings", "sealed", "tree", "commit", "other", "left", "after"):
            runs.write_text(re.sub(rf', "{without}": ("[^"]*"|true)', "", text) if without != "commit" else text.replace('"commit"', '"comit"'))
            self.assertEqual(self.retry()[0], ALL, without)
            self.passed()
        self.assertEqual(whole, f"rust ran on {self.first}\n")
        shutil.rmtree(self.store())
        self.assertEqual(self.retry()[0], ALL)

    def test_only_this_worker_in_this_container_on_this_checkout(self):
        self.passed()
        for other in ({"CLAUDE_CODE_REMOTE_SESSION_ID": "a reviewer's session"}, {"CLAUDE_CODE_CONTAINER_ID": "a reviewer's container"}):
            ran, said = self.retry(**other)
            self.assertEqual(ran, ALL)
            self.assertIn("its last pass is not this worker's, in this container, on this checkout", said)
            self.passed()
        # Where the worker or the container has no name (Codex cloud, or inside the Docker image), nobody's passes are used.
        for unknown in ({"CLAUDE_CODE_REMOTE_SESSION_ID": ""}, {"CLAUDE_CODE_CONTAINER_ID": ""}, {"COUNCIL_PROOF_IMAGE": "1"}):
            ran, said = self.retry(**unknown)
            self.assertEqual(ran, ALL)
            self.assertIn("this worker and container can't be told from any other, so nothing is reused", said)
            self.passed()
        self.assertEqual(self.retry()[0], [])

    def test_a_copied_checkout_brings_no_passes_along(self):
        self.passed()
        self.assertEqual(self.retry()[0], [])
        # The checkout with all that it built, and the record under the name the copy would look for.
        copy = self.home / "copy"
        shutil.copytree(self.root, copy, symlinks=True)
        shutil.copytree(self.store(), self.store(copy))
        self.root = copy
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("its last pass is not this worker's, in this container, on this checkout", said)
        # The same folder with another repository in it: the checkout that passed was replaced.
        self.passed()
        git = self.root / ".git"
        shutil.copytree(git, self.home / "git")
        shutil.rmtree(git)
        (self.home / "git").rename(git)
        self.assertEqual(self.retry()[0], ALL)

    def test_changed_tools_packages_or_settings_run_everything(self):
        self.passed()
        for other in ({"TOOL_SAYS": "2.0"}, {"CARGO_BUILD_JOBS": "2"}, {"RUSTFLAGS": "-C debuginfo=0"}, {"NODE_OPTIONS": "--no-warnings"}):
            ran, said = self.retry(**other)
            self.assertEqual(ran, ALL, other)
            self.assertIn("the tools, system packages, settings or this script changed since its last pass", said)
            self.passed()
        for tool in ("rustc", "cargo", "node", "cc", "pkg-config", "dpkg-query"):  # without npm, no run gets this far
            ran, said = self.retry(TOOL_FAILS=tool)
            self.assertEqual(ran, ALL, tool)
            self.assertIn("the tools here don't all answer, or something they use can't be looked at, so nothing is reused", said)
        # The script that decides all this is one of them.
        self.passed()
        self.change("scripts/proof.py", (self.root / "scripts/proof.py").read_text() + "\n# changed\n")
        self.assertEqual(self.retry()[0], ALL)

    def test_a_pass_on_a_commit_this_one_isnt_built_on_doesnt_count(self):
        self.passed()
        second = self.change("src/main.ts")
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))
        self.assertEqual(self.retry()[0], [])
        # The same files, written again as another commit: the commit that passed is no longer underneath, though
        # not a byte differs. The headless check's pass on the first commit, which still is, stands as before.
        self.git("commit", "-q", "--amend", "-m", "the same again")
        ran, said = self.retry()
        self.assertEqual(ran, sorted(set(ALL) - {"offline"}))
        self.assertIn(f"Front-end tests: its pass on `{second}` can't be compared with this commit", said)
        self.assertEqual(self.reused(), {"offline": self.first})
        # And a pass on a branch beside this one.
        self.git("checkout", "-q", "-b", "side", self.first)
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))

    def test_a_commit_that_changes_the_version_is_always_proven_whole(self):
        self.passed()
        for path, text in (("package.json", '{"version": "1.0.1"}\n'), ("src-tauri/tauri.conf.json", '{"version": "1.0.1"}\n'),
                           ("src-tauri/Cargo.toml", '[package]\nname = "x"\nversion = "1.0.1"\n')):
            self.change(path, text)
            for _ in range(2):  # also when this very commit passed a moment ago
                ran, said = self.retry()
                self.assertEqual(ran, ALL)
                self.assertIn("a commit that changes the version, are always proven whole", said)
                self.assertEqual(self.result()["reused"], [])
        # Also when the version can't be read, and by its name alone.
        self.change("package.json", "{}\n")
        self.assertEqual(self.retry()[0], ALL)

    def test_nothing_that_needs_the_build_runs_or_passes_when_the_build_failed(self):
        self.tell(rust="needs dist")
        self.passed()
        # A build stopped halfway leaves the front end of the commit before it, which passes. The new one would not.
        self.change("src/main.ts", "bad")
        self.tell(build="fail")
        for flags in ((), ("--retry",), ("--retry",)):
            ran, said = self.prove(*flags, code=1)
            self.assertFalse({"rust", "sandbox", "restart"} & {*ran})
            for name in ("rust", "sandbox", "restart"):
                self.assertIn(f"| {proof.STEPS[name][1]} | **FAIL**: not run, because it needs Whole app build, which failed |", said)
        self.tell(build="pass")
        ran, said = self.retry(code=1)
        self.assertEqual(ran, APP)
        self.assertIn("**FAIL**: the front end is bad", said)
        self.assertEqual(self.retry(code=1)[0], APP)
        self.change("src/main.ts", "good")
        self.assertEqual(self.retry()[0], sorted({*ALL} - {"offline"}))

    def test_a_record_that_says_a_check_passed_without_its_build_doesnt_count(self):
        self.passed()
        runs = self.store() / "runs.jsonl"
        end = json.loads(runs.read_text().splitlines()[-1])
        text = runs.read_text().replace(json.dumps(end), json.dumps({**end, "passed": {k: v for k, v in end["passed"].items() if k != "build"}}))
        runs.write_text(text)
        ran, said = self.retry()
        self.assertEqual(ran, ALL)  # its own report says something else
        self.assertIn("the record of earlier runs here is damaged or not whole", said)
        # Nor one that doesn't name the whole report.
        self.passed()
        end = json.loads(runs.read_text().splitlines()[-1])
        runs.write_text(runs.read_text().replace(json.dumps(end), json.dumps({**end, "report": {"proof.md": end["report"]["proof.md"]}})))
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("the record of earlier runs here is damaged or not whole", said)

    def test_a_record_that_differs_from_the_reports_proves_nothing(self):
        self.passed()
        runs, listed = self.store() / "runs.jsonl", self.root / "src-tauri/target/proof-runs.jsonl"
        self.tell(types="fail")
        self.prove(code=1)
        self.tell(types="pass")
        record, listing, report = [line for line in runs.read_text().splitlines() if line], listed.read_text(), self.kept("proof.json")
        start, end = map(json.loads, record[-2:])

        def told(start, end, report_text=None):
            runs.write_text("\n".join([*record[:-2], json.dumps(start), json.dumps(end)]) + "\n")
            text = report_text or whole
            report.write_text(text)
        whole = report.read_text()
        self.assertEqual(sorted(self.planned(-1)), sorted({*ALL} - {"types"}))
        fake = json.loads(whole)
        for s in fake["steps"]:
            s["pass"] = True
        fake = json.dumps(fake | {"pass": True})
        other_tree = self.git("rev-parse", f"{self.base}^{{tree}}")
        sealed_in = {**end, "report": {**end["report"], "proof.json": hashlib.sha256(fake.encode()).hexdigest()}}
        fresh = [n for n in start["fresh"] if n != "types"]
        for n, args in enumerate((
                ({**start, "fresh": fresh}, end),  # the failed check isn't named, so the older pass would stand
                ({**start, "fresh": []}, {**end, "passed": {}}), ({**start, "fresh": [*start["fresh"], "x"]}, end),
                (start, {**end, "passed": {**end["passed"], "types": end["passed"]["rust"]}}),
                (start, {**end, "passed": {k: v for k, v in end["passed"].items() if k != "rust"}}),
                (start, {**end, "commit": self.base}), (start, {**end, "tree": self.base}),
                # The same run on two commits, or on a commit with another's files.
                ({**start, "commit": self.base}, end), ({**start, "commit": self.base}, {**end, "commit": self.base}), ({k: v for k, v in start.items() if k != "commit"}, end),
                *((start_too, {**end, **what, "report": {**end["report"], "proof.json": hashlib.sha256(text.encode()).hexdigest()}}, text) for start_too, what, text in (
                    ({**start, "commit": self.base}, {"commit": self.base}, whole.replace(end["commit"], self.base)),
                    (start, {"tree": other_tree}, whole.replace(end["tree"], other_tree)), (start, {}, whole.replace(end["run"], "1-1")))), (start, end, fake), (start, sealed_in, fake), (start, end, "{}"))):
            told(*args)
            with self.subTest(n):
                self.assertEqual(self.planned(-1), {})
        told(start, end)
        for outcome in ('"PASS"', '"FAIL (rust)"', '"FAIL (types, rust)"', '"FAIL ()"'):  # the checkout's list says something else
            listed.write_text(listing.replace('"FAIL (types)"', outcome))
            with self.subTest(outcome):
                self.assertEqual(self.planned(-1), {})
        for n in range(len(listing.split(end["commit"])) - 1):  # each of its lines in turn names another commit
            parts = listing.split(end["commit"])
            listed.write_text("".join(part + (self.base if i == n else end["commit"]) for i, part in enumerate(parts[:-1])) + parts[-1])
            with self.subTest(f"line {n}"):
                # The run before says nothing any more about what ran again since, so its lines (the first two) don't matter.
                self.assertEqual(sorted(self.planned(-1)), sorted({*ALL} - {"types"}) if n < 2 else [])
        listed.write_text(listing.replace(end["commit"], self.base))
        self.assertEqual(self.planned(-1), {})
        listed.write_text(listing)
        # The words of the report, which are what a reader sees, say something else than its other half.
        words = self.kept("proof.md")
        read = words.read_text()
        words.write_text(read.replace(end["commit"], self.base))
        self.assertEqual(self.planned(-1), {})
        words.write_text(read)
        self.assertEqual(self.retry()[0], ["types"])
        # A retry whose report took a pass from another commit than the one that run was on.
        record_now, report_now = runs.read_text(), self.kept("proof.json")
        text, last = report_now.read_text(), json.loads(record_now.splitlines()[-1])
        taken = json.loads(text)
        taken["reused"][0]["commit"] = self.base
        taken = json.dumps(taken)
        report_now.write_text(taken)
        words = self.kept("proof.md")
        read = words.read_text()
        words.write_text(proof.report(json.loads(taken)))
        now = {name: hashlib.sha256(f.read_bytes()).hexdigest() for name, f in (("proof.json", report_now), ("proof.md", words))}
        runs.write_text(record_now.replace(json.dumps(last), json.dumps({**last, "report": now})))
        self.assertEqual(self.planned(-1), {})
        for file, was in ((report_now, text), (words, read), (runs, record_now)):
            file.write_text(was)
        # A retry's report names what it reused. A record that says it ran less than that is none either.
        self.assertEqual(sorted(self.planned(-1)), ALL)
        runs.write_text(runs.read_text().replace('"fresh": ["types"]', '"fresh": []'))
        self.assertEqual(self.retry()[0], ALL)

    def test_a_report_that_tells_of_a_check_twice_or_not_at_all_proves_nothing(self):
        self.passed()
        self.tell(types="fail")
        self.change("src/main.ts", "// changed")
        self.prove("--retry", code=1)
        runs = self.store() / "runs.jsonl"
        self.assertEqual(sorted(self.planned(-1)), sorted({*ALL} - {"types"}))
        lines = runs.read_text().splitlines()
        *before, start, end = [line for line in lines if line]
        start, end = json.loads(start), json.loads(end)
        first, words = json.loads(before[1])["run"], self.kept("proof.md")
        saved, read = self.kept("proof.json").read_text(), words.read_text()
        result = json.loads(saved)
        types, one = next(s for s in result["steps"] if s["name"] == "types"), next(s for s in result["steps"] if s["name"] == "frontend")
        old = {**{k: v for k, v in one.items() if k != "pass"}, "name": "types", "run": first, "commit": self.first, "tree": self.git("rev-parse", f"{self.first}^{{tree}}"),
               "detail": "types works", "seconds": json.loads(before[1])["passed"]["types"]["seconds"]}
        without = [s for s in result["steps"] if s["name"] != "types"]
        offline = result["reused"][0]
        self.assertEqual(offline["name"], "offline")
        fresh = [n for n in start["fresh"] if n != "types"]
        kept = {k: v for k, v in end["passed"].items() if k != "types"}

        def told(steps, reused, fresh, passed, **more):
            # As if the run had said this in all of its places: only what it says is wrong, not how it was written.
            said = {**result, "steps": steps, "reused": reused, "pass": all(s["pass"] for s in steps), **more}
            text = json.dumps(said)
            self.kept("proof.json").write_text(text)
            try:
                words.write_text(proof.report(said))
            except KeyError:
                pass
            files = {n: hashlib.sha256(self.kept(n).read_bytes()).hexdigest() for n in ("proof.json", "proof.md")}
            runs.write_text("\n".join([*before, json.dumps({**start, "fresh": fresh}), json.dumps({**end, "passed": passed, "report": files})]) + "\n")
            listed = self.root / "src-tauri/target/proof-runs.jsonl"
            failed = ", ".join(s["name"] for s in steps if not s["pass"])
            outcome = f"FAIL ({failed})" if failed else "PASS"
            others = [line for line in listing.splitlines() if line and "then cut off" not in line]
            listed.write_text("\n".join([*others[:-1], json.dumps({**json.loads(others[-1]), "outcome": outcome})]) + "\n")
        listing = (self.root / "src-tauri/target/proof-runs.jsonl").read_text()
        told(result["steps"], result["reused"], start["fresh"], end["passed"])
        self.assertEqual(sorted(self.planned(-1)), sorted({*ALL} - {"types"}))  # as it was
        for n, args in enumerate((
                (result["steps"], [offline, old], fresh, kept),  # it failed, and the older pass is said to be reused
                (without, [offline, old], fresh, kept),  # the failure is gone, and the pass from before it is back
                (without, [offline, old], fresh, kept, {"why": {k: v for k, v in result["why"].items() if k != "types"}}),  # also in its reasons
                (without, [offline], fresh, kept), (without, [offline], start["fresh"], kept),  # it isn't told of at all
                ([*result["steps"], one], [offline], start["fresh"], end["passed"]), (result["steps"], [offline, offline], start["fresh"], end["passed"]),
                (result["steps"], [], start["fresh"], end["passed"]), (result["steps"], [offline], [*start["fresh"], "offline"], end["passed"]),
                ([*result["steps"], {**types, "name": "a check that isn't one"}], [offline], start["fresh"], end["passed"]),
                ([*without, {**types, "pass": None}], [offline], start["fresh"], end["passed"]), ([*without, {**types, "pass": "true"}], [offline], start["fresh"], end["passed"]),
                ([{**types, "name": "packages"}], [offline], start["fresh"], {}), ([], result["reused"], start["fresh"], {}),
                (result["steps"], [{**offline, "run": "1-1"}], start["fresh"], end["passed"]), (result["steps"], [{**offline, "seconds": 999}], start["fresh"], end["passed"]))):
            told(*args[:4], **(args[4] if args[4:] else {}))
            with self.subTest(n):
                self.assertEqual(self.planned(-1), {})
        told(without, [offline, old], fresh, kept)
        self.assertEqual(self.prove("--retry", code=1)[0], ALL)  # as a fresh proof does

    def test_a_failure_that_cant_be_written_down_voids_what_came_before(self):
        for lost in (["lose start"], ["lose end"], ["lose start", "lose end"]):
            self.passed()
            self.assertEqual(self.retry()[0], [])
            self.tell(rust="fail", **dict.fromkeys(lost, ""))
            self.prove(code=1)
            for what in lost:
                (self.told / what).unlink()
            self.tell(rust="pass")
            self.assertEqual(self.retry()[0], ALL, lost)
            self.assertEqual(self.retry()[0], [], lost)
        # The same with the real write: a folder where the record should be. Also when that run was itself a retry.
        runs, aside = self.store() / "runs.jsonl", self.store() / "aside"
        for flags in ((), ("--retry",)):
            self.passed()
            runs.rename(aside)
            runs.mkdir()
            self.tell(rust="fail")
            self.assertEqual(self.prove(*flags, code=1)[0], ALL)
            runs.rmdir()
            aside.rename(runs)
            self.tell(rust="pass")
            ran, said = self.retry()
            self.assertEqual(ran, ALL)
            self.assertIn("the record of earlier runs here is damaged or not whole", said)

    def test_nothing_runs_when_the_checkouts_own_list_cant_be_written(self):
        self.passed()
        listed = self.root / "src-tauri/target/proof-runs.jsonl"
        listed.unlink()
        listed.mkdir()
        self.assertEqual(self.prove(code=2)[0], [])
        listed.rmdir()
        # And a pass that this list doesn't know, or knows as failed or cut off, or from before a damaged line, is none.
        self.assertEqual(self.retry()[0], ALL)
        for n, spoil in enumerate((lambda whole: whole.replace('"PASS"', '"cut off"'), lambda whole: whole.replace('"PASS"', '"FAIL (rust), then cut off"'),
                                   lambda whole: whole + '\n{"run": "x', lambda whole: "",
                                   lambda whole: whole + "\n" + json.dumps({"run": "unknown", "commit": "x", "outcome": "PASS"}) + "\n")):
            self.assertEqual(self.retry()[0], [], n)
            listed.write_text(spoil(listed.read_text()))
            self.assertEqual(self.retry()[0], ALL, n)
        self.passed()
        text = listed.read_text()
        listed.write_text(text[:text.rindex('"PASS"')] + '"FAIL (types)"}\n')
        self.assertEqual(self.retry()[0], ALL)

    def test_a_run_that_left_no_report_supplies_nothing(self):
        for moment, code in (("die before report", 2), ("die before end", 0)):
            self.passed()
            self.tell(**{moment: ""})
            self.prove(code=code)
            (self.told / moment).unlink()
            ran, said = self.retry()
            self.assertEqual(ran, ALL, moment)
            self.assertIn("its last run here was cut off", said)
        # Its report has to stay, too, as it was.
        for file in proof.REPORTS:
            for spoil in (Path.unlink, lambda f: f.write_text("{}")):
                self.passed()
                spoil(self.kept(file))
                ran, said = self.retry()
                self.assertEqual(ran, ALL, file)
                self.assertRegex(said, "the record of earlier runs here is damaged or not whole|the report, log or pictures of its pass on")

    def test_a_pass_that_left_only_some_of_its_files_doesnt_count(self):
        for say, name, runs in (("no pictures", "restart", APP), ("no log", "types", ["types"])):
            self.tell(**{name: say})
            self.passed()
            self.tell(**{name: "pass"})
            ran, said = self.retry()
            self.assertEqual(ran, runs)
            self.assertIn("its last run here left no whole report, log or pictures", said)

    def test_settings_run_everything_and_are_never_shown(self):
        self.passed()
        for name in ("TAURI_CONFIG", "VITE_X", "PYTHONPATH", "TZ", "MAKEFLAGS", "BINDGEN_EXTRA_CLANG_ARGS", "UNHEARD_OF"):
            ran, said = self.retry(**{name: "hush-hush"})
            self.assertEqual(ran, ALL, name)
            self.assertNotIn("hush-hush", said)
            self.passed()
        self.assertEqual(self.retry(OLDPWD="/", SHLVL="9")[0], [])
        kept = [f for f in [*self.store().rglob("*"), *(self.root / "src-tauri/target").rglob("*")] if f.is_file()]
        self.assertFalse([f for f in kept if b"hush-hush" in f.read_bytes()])

    def test_files_that_git_doesnt_report_run_everything(self):
        self.passed()
        (self.root / ".git/info").mkdir(exist_ok=True)
        (self.root / ".git/info/exclude").write_text("hidden.ts\n")
        self.passed()
        for path in ("src/lib/node_modules/x/index.js", "src-tauri/node_modules/x/index.js", "src-tauri/gen/other.json", "dist/other.js", "dist/index.html",
                     "src/hidden.ts", "scripts/target/x", "docs/dist/x"):
            for text in ("added", "changed"):
                self.write(path, text)
                self.assertEqual(self.git("status", "--porcelain"), "")
                ran, said = self.retry()
                self.assertEqual(ran, ALL, path)
                self.assertRegex(said, "files that aren't part of the commit changed|what the runs here made isn't as the last one left it")
                self.assertEqual(self.retry()[0], [], path)
            if path != "dist/index.html":
                (self.root / path).unlink()
                self.assertEqual(self.retry()[0], ALL, path)
        # A link can stand for a file that changes elsewhere, so while one is there nothing counts.
        for path in ("src/hidden.ts", "dist/linked.js"):
            (self.root / path).symlink_to(self.home / "elsewhere")
            for _ in range(2):
                self.assertEqual(self.retry()[0], ALL, path)
            (self.root / path).unlink()
            self.assertEqual(self.retry()[0], ALL, path)

    def test_installed_packages_have_to_be_the_same_and_to_stay_so(self):
        for name in ("mermaid", "vite"):
            (self.home / "registry" / name).mkdir(parents=True)
            (self.home / "registry" / name / "index.js").write_text("one")
        installed = self.root / "node_modules/mermaid/index.js"
        self.passed()
        # What lies there before each run is replaced, and what the front-end checks keep there is theirs.
        installed.write_text("changed before")
        self.tell(tools=f"write {self.root}/node_modules/.vite/results.json")
        self.assertEqual(self.retry()[0], [])
        self.passed()
        self.assertEqual(self.retry()[0], [])
        # Something changes a package while a retry runs, one that only the checks left out have read.
        for path in (installed, self.root / "node_modules/mermaid/new.js", self.root / "node_modules/extra/index.js"):
            self.tell(types="fail", tools="pass")
            self.prove(code=1)
            self.tell(types=f"write {path}")
            ran, said = self.retry(code=1)
            self.assertEqual(ran, ["types"], path)
            self.assertIn("| What the reused checks rely on | **FAIL**", said)
            self.tell(types="pass")
            self.assertEqual(self.retry()[0], ALL, path)
        # Also while a whole proof runs: its passes don't count then.
        self.tell(types=f"write {installed}")
        self.passed()
        self.tell(types="pass")
        self.assertEqual(self.retry()[0], ALL)
        self.assertEqual(self.retry()[0], [])
        # The install itself brings something else, or a link to what nobody compares.
        (self.home / "registry/mermaid/index.js").write_text("two")
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        with mock.patch.multiple(proof, ROOT=self.root, STORE=self.store(), EARLIER=self.root / "src-tauri/target/proof-runs.jsonl"):
            entry = json.loads((self.store() / "runs.jsonl").read_text().splitlines()[-1])
            last = proof.last_runs("now", entry["identity"], entry["surroundings"], entry["other"], entry["left"], ("others", "marks"))
        self.assertEqual({*last.values()}, {"the installed npm packages aren't the ones it last passed with"})
        self.assertEqual(self.retry()[0], [])
        (self.home / "registry/linked").symlink_to(self.home / "elsewhere")
        for _ in range(2):
            self.assertEqual(self.retry()[0], ALL)

    def test_settings_for_cargo_leave_nothing_out(self):
        wrapper = self.home / "wrapper"
        wrapper.write_text("one")
        (self.root / ".git/info").mkdir(exist_ok=True)
        (self.root / ".git/info/exclude").write_text(".cargo/\n")
        self.passed()
        self.assertEqual(self.retry()[0], [])
        for n, folder in enumerate((self.root / ".cargo", self.root / "src-tauri/.cargo", self.home / ".cargo", self.home / "other-cargo")):
            for name in ("config.toml", "config"):
                env = {"CARGO_HOME": str(folder)} if folder.name == "other-cargo" else {}
                folder.mkdir(exist_ok=True)
                (folder / name).write_text(f'[build]\nrustc-wrapper = "{wrapper}"\n')
                self.prove(**env)
                for text in ("two", "three"):
                    wrapper.write_text(f"{text} {n} {name}")
                    ran, said = self.retry(**env)
                    self.assertEqual(ran, ALL, folder / name)
                    self.assertIn("something they use can't be looked at, so nothing is reused", said)
                (folder / name).unlink()
        # The same when it is in the commit. Once it is gone, passes count again.
        self.git("config", "core.excludesFile", "/dev/null")
        (self.root / ".git/info/exclude").write_text("")
        (self.root / ".cargo").mkdir(exist_ok=True)
        self.change(".cargo/config.toml", '[build]\nrustc-wrapper = "wrapper-by-name"\n')
        for _ in range(2):
            self.assertEqual(self.retry()[0], ALL)
        self.git("rm", "-q", ".cargo/config.toml")
        self.commit("without it")
        self.assertEqual(self.retry()[0], ALL)
        self.assertEqual(self.retry()[0], [])

    def test_what_the_checkouts_settings_and_a_named_script_name_counts(self):
        plugin, program, shell = self.home / "plugin.js", self.home / "program", self.home / "shell"
        wrapper = self.home / "wrapper"
        for file in (plugin, program, shell):
            file.write_text("# one")
        wrapper.write_text(f"#!/bin/sh\nexec {program} \"$@\"\n")
        self.write("vite.config.ts", f'// a comment\nimport x from "{plugin}";\n')
        self.write("src-tauri/.npmrc", f"script-shell={shell}\n")
        self.commit("settings that name files outside")
        env = {"SOME_WRAPPER": str(wrapper)}
        self.prove(**env)
        for file in (plugin, program, shell):
            self.assertEqual(self.retry(**env)[0], [], file)
            file.write_text("# two")
            self.assertEqual(self.retry(**env)[0], ALL, file)

    def reaches(self, files, **env):
        """Each of these files counts for every check: one that changes runs them all, once."""
        self.prove(**env)
        for file in files:
            self.assertEqual(self.retry(**env)[0], [], file)
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(file.read_bytes() + b"\n# changed\n" if file.exists() else b"new")
            self.assertEqual(self.retry(**env)[0], ALL, file)
        self.assertEqual(self.retry(**env)[0], [])

    def place(self, path, text="# one\n", mode=0o755):
        file = self.home / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        file.chmod(mode)
        return file

    def test_what_a_wrapper_on_the_path_starts_counts(self):
        real, other, deep = self.place("real/bin/cc"), self.place("other/linker"), self.place("deep/last")
        middle = self.place("middle/step", f"exec {deep}\n")  # no script by its first line, but it is run like one
        self.place("tools/bin/ar", f"#!/bin/bash\n\t'{self.home}/wrapped/bin/ld'  -x --mode=fast\nexit 0\n")
        beside = self.place("wrapped/bin/ld", "#!/usr/bin/env python3\n")
        self.place("tools/bin/cc", f"""#!/bin/sh
# It's a comment with a $(command) in it, and it ends in a \\
{middle}
echo "done"
exec "{real}" -l {other} "$@"
""")
        self.assertEqual(self.retry_after_pass(), [])
        self.reaches([real, other, middle, deep, beside, self.home / "real/lib/new.so"])

    def retry_after_pass(self, **env):
        self.prove(**env)
        return self.retry(**env)[0]

    def reuses_nothing_that_fails(self, name, hidden, env, wrapper=None):
        """A check passes, and then the file that it comes to in the end fails. A fresh proof sees it, and so must a retry."""
        hidden.write_text("#!/bin/sh\nexit 0\n")
        hidden.chmod(0o755)
        self.tell(rust=f"run {wrapper or self.bin / 'wrapper'}")
        with self.subTest(name):
            self.prove(**env)
            hidden.write_text("#!/bin/sh\nexit 7\n")
            for _ in range(2):
                self.assertEqual(self.prove("--retry", code=1, **env)[0], ALL)
            self.prove(code=1, **env)  # the fresh one
            hidden.write_text("#!/bin/sh\nexit 0\n")
        self.tell(rust="pass")

    def test_shell_that_could_be_read_in_another_way_runs_everything(self):
        home = self.home
        hidden, decoy = self.place("sdk-arm/tool"), self.place("sdk/tool", "#!/bin/sh\nexit 0\n")
        self.place("sdk_ARCH/tool", "#!/bin/sh\nexit 0\n")
        self.place("sets", "SDK=sdk-arm\n")
        spaced = self.place("a b/tool")
        (home / "a").mkdir()
        (home / "arm").mkdir()
        shutil.copy(shutil.which("flock"), home / "arm/flock")
        lock, line = self.place("lock"), "#!/bin/sh\n"
        sdk = {"SDK": "sdk", "SDK_ARCH": "sdk-arm"}
        for name, text, found, env in (
                ("one variable's name begins another's", f'{line}exec {home}/$SDK/../$SDK_ARCH/tool "$@"\n', hidden, sdk),
                ("a comment that ends in a backslash", f"{line}echo x # a comment \\\n{hidden} || exit 1\n", hidden, {}),
                ("a backslash that is escaped", f"{line}echo x\\\\\n{hidden} || exit 1\n", hidden, {}),
                ("cd without a folder", f"{line}cd\nexec ./sdk-arm/tool\n", hidden, {}),
                ("a wrapper sets what the next one uses", f"{line}export SDK=sdk-arm\nexec {self.place('next', line + f'exec {home}/$SDK/tool')}\n", hidden, sdk),
                ("a script that is loaded sets it", f"{line}. {home}/sets\nexec {home}/$SDK/tool\n", hidden, sdk),
                ("a shell for a login", "#!/bin/sh -l\nexit 0\n", self.home / ".profile", {}),
                ("text for another shell", f"{line}exec {home}/arm/flock {lock} -c '{home}/a\\ b/tool'\n", spaced, {})):
            self.place("tools/bin/wrapper", text)
            self.reuses_nothing_that_fails(name, found, env)
        # Every other place where such text can be.
        flags = {"SOME_WRAPPER": f"flock {lock} -c '{home}/a\\ b/tool'"}
        self.place("tools/bin/wrapper", line)
        self.assertEqual(self.retry_after_pass(), [])
        self.assertIsNone(self.around(**flags))
        self.assertIsNone(self.around(**{"BASH_FUNC_cc%%": "() { true; }"}))
        for text in (f"timeout 5 {hidden}", f"{hidden} -c 'a b'", f"{hidden} --run={hidden}", f"{hidden} -I{hidden}", f"{home}/sdk/../sdk-arm/tool", f"X=1 {hidden}", f"{hidden}; true", f"{hidden} &", "tool",
                     f"{hidden} \r", f"/bin/sh {hidden}", f"/usr/bin/env {hidden}", f"/usr/bin/flock {lock} -c true", f"{home}/arm/flock {lock} -c '\"{home}/a b/tool\"'", f"{hidden} $1", f"{hidden} > {lock}", f"{hidden} x/y", "set -e", "if true", "~/tool", f"{hidden} # x"):
            self.place("tools/bin/wrapper", line + text + "\n")
            self.assertIsNone(self.around(), text)
        for first in ("#!/bin/bash -l", "#!/bin/bash --login", "#!/bin/sh -e", "#!/usr/bin/env -S sh -l", f"#!{shutil.copy('/bin/sh', home / 'sh')}", "#!/bin/zsh", "#!"):
            self.place("tools/bin/wrapper", first + "\nexit 0\n")
            self.assertIsNone(self.around(), first)
        # The same tool by its whole path is followed, so it still saves what it can.
        self.place("tools/bin/wrapper", f'{line}# plain\nexec {hidden} --arch=arm "$@"\n')
        self.reaches([hidden, self.home / "sdk-arm/part"], **sdk)

    def test_a_setting_that_names_a_file_from_its_own_folder_runs_everything(self):
        """Whoever reads the settings may look for the name beside them. The stand-in for such a program does."""
        reader = self.place("tools/bin/reader", "#!/bin/sh\nexit 0\n")
        hidden = {"parts/driver": self.place("conf/parts/driver"), "driver.txt": self.place("conf/driver.txt"), "driver": self.place("conf/driver")}
        settings = self.home / "conf/settings"
        env = {"SOME_SETTINGS": str(settings)}
        for name, file in hidden.items():
            settings.write_text(f"tool = {name}\n")
            # As a check would that has its program read the settings: only what it comes to is told to it.
            self.reuses_nothing_that_fails(name, file, env, wrapper=file)
        for text in ("tool = {}\n", 'tool: "{}"\n', '{{"tool": ["{}"]}}\n', "{}\n", "[tools]\nfast = yes, {}\n"):
            for name, file in hidden.items():
                settings.write_text(text.format(name))
                self.assertIsNone(self.around(**env), settings.read_text())
        (self.home / "folder").mkdir()
        self.place("folder/other", "x")
        for text in (f"dir = {self.home}/folder\ntool = other\n", f"tool = {self.home}/a b\n", f"tools = {self.home}/x:{self.home}/y\n", "tool = ../x\n", "tool = ~/x\n", "tool = %h/x\n",
                     "tool = gone.txt\n", f"tool = {self.home}/conf/../x\n", f"tool = -I{self.home}/x\n", "tool = .hidden\n", '{"tool": "\\u002fx"}\n'):
            settings.write_text(text)
            self.assertIsNone(self.around(**env), text)
        # One with whole paths and plain values is followed.
        tool = self.place("far/tool", f"#!/bin/sh\nexec {self.place('further/tool')}\n")
        settings.write_text(f'[tools]\nfast = yes\nlevel = 1.5\ntool = "{tool}"\n')
        self.reaches([settings, tool, self.home / "further/tool", self.home / "far/new"], **env)

    def test_a_wrapper_that_puts_a_name_together_runs_everything(self):
        """Each of these starts the same program, which then fails. A fresh proof sees that, and so must a retry."""
        real = self.place("some where/real/tool", "#!/bin/sh\nexit 0\n")
        (self.home / "short").symlink_to(self.home / "some where")
        home = self.home
        self.place("list", str(real) + "\n")
        self.place("beside/part.sh", f'"{real}"\n')
        for tool in ("dirname", "cat", "xargs", "sh", "env"):
            (self.bin / tool).symlink_to(shutil.which(tool))
        tried = []
        for line in (
                f'd={home}/short; exec "$d/real/tool"', f'd="{home}/some where" e=real; "$d/$e/tool"', f"{home}/short/*/tool", f"{home}/shor?/real/tool", f"{home}/shor[t]/real/tool",
                f'"$(echo {home}/short)/real/tool"', f"`echo {home}/short/real/tool`", f'x={home}/short/none/x; "${{x%/none/x}}/real/tool"', f'"${{NOT_SET:-{home}/short/real/tool}}"',
                f'"$(dirname "{home}/short/x")/real/tool"', '"$(dirname "$0")/../../short/real/tool"', '"${0%/*}/../../short/real/tool"', f"{home}/short/{{real,x}}/tool",
                f'eval "{home}/sho""rt/re"al/tool', f"set -- {home}/short real; \"$1/$2/tool\"", f'read -r x < {home}/list; "$x"', f'while read -r x; do "$x"; done < {home}/list',
                f"echo {home}/short/real/tool | sh", f"cat {home}/list | xargs", f"sh -c '{home}/sho''rt/real/tool'", f"sh <<X\n{home}/short/real/tool\nX", f"HOME={home}/short; \"$HOME/real/tool\"",
                f'cd {home}; for x in short; do "./$x/real/tool"; done', f"IFS=:; x={home}:short; . {home}/beside/part.sh", "~/shor*/real/tool", f"env -C {home} short/real/tool",
                f"PATH=$HOME/short/real:$PATH; for x in tool-not-here; do tool=$x; done; {home}/shor*/real/tool", f"/usr/bin/perl -e 'exec \"{home}/sho\" . \"rt/real/tool\"'",
                f"f() {{ \"{home}/$1/real/tool\"; }}; f short", f"trap '{home}/sho''rt/real/tool || exit 1' EXIT; exit 0", f"alias x={home}/short/real/tool", f"$'{home}/short/real/tool'",
                f"true # it's\n{home}/short/real/tool || exit 1\ntrue # it's"):
            real.write_text("#!/bin/sh\nexit 0\n")
            self.place("tools/bin/wrapper", "#!/bin/bash\n" + line + "\n")
            self.tell(rust="run wrapper")
            with self.subTest(line):
                if self.prove_any() != 0:
                    continue  # this machine's shell has no such thing
                real.write_text("#!/bin/sh\nexit 7\n")
                if not self.fails("wrapper"):
                    continue
                tried.append(line)
                ran, _ = self.prove("--retry", code=1)
                self.assertEqual(ran, ALL)
        self.assertGreater(len(tried), 27, tried)

    def fails(self, tool):
        return subprocess.run([str(self.bin / tool)], cwd=self.root, env=self.env, capture_output=True).returncode != 0

    def prove_any(self):
        return subprocess.run([sys.executable, "-B", "scripts/proof.py", "--base", self.base], cwd=self.root, env=self.env, capture_output=True).returncode

    def test_a_script_that_is_no_shell_script_runs_everything(self):
        for first, body in (("/usr/bin/env python3", "import os; os.execv('/ext' + 'ra/tool', ['x'])"), ("/usr/bin/perl", "exec '/x'"), ("/usr/bin/env node", "require('/x')"), ("/usr/bin/env -S sh -e", "true")):
            self.place("tools/bin/wrapper", f"#!{first}\n{body}\n")
            self.assertEqual(self.retry_after_pass(), ALL, first)
        self.place("tools/bin/wrapper", "#!/usr/bin/env python3\n# -*- coding: utf-8 -*-\nimport re\nimport sys\nfrom black import main\nif __name__ == '__main__':\n    sys.exit(main())\n")
        self.assertEqual(self.retry_after_pass(), [])
        self.env["PATH"] += ":"  # the folder that a check is in, whichever that is
        self.assertEqual(self.retry_after_pass(), ALL)

    def test_settings_that_load_files_beside_them_run_everything(self):
        part = self.place("cmake/part.cmake", "")
        for name, text, setting in (
                ("cmake/tools.cmake", "include(${CMAKE_CURRENT_LIST_DIR}/part.cmake)\n", "CMAKE_TOOLCHAIN_FILE"), ("cmake/tools.cmake", 'include("part.cmake")\n', "CMAKE_TOOLCHAIN_FILE"),
                ("cmake/tools.cmake", "set(X ${CMAKE_CURRENT_LIST_FILE})\n", "CMAKE_PROJECT_TOP_LEVEL_INCLUDES"),
                ("shell/start", '. "$(dirname "${BASH_SOURCE[0]}")/../cmake/part.cmake"\n', "BASH_ENV"), ("shell/start", '. "${BASH_SOURCE%/*}/../cmake/part.cmake"\n', "BASH_ENV"),
                ("shell/start", f"x={self.home}/cmake; . $x/part.cmake\n", "BASH_ENV"), ("shell/start", ". part.cmake\n", "ENV"),
                ("a/config", "[include]\npath = ../cmake/part.cmake\n", "GIT_CONFIG_GLOBAL"), ("a/start.js", 'require("../cmake/part.cmake")\n', "SOME_START")):
            env = {setting: str(self.place(name, text))}
            with self.subTest(text):
                self.assertEqual(self.retry_after_pass(**env), ALL)
                part.write_text(part.read_text() + "#\n")
                self.assertEqual(self.retry(**env)[0], ALL)
        # One that holds only values stays as it was. What a shell reads first can change all that follows, so it never does.
        self.reaches([self.home / "values/list"], SOME_VALUES=str(self.place("values/list", "one=1\ntwo=2\n")))
        self.assertIsNone(self.around(BASH_ENV=str(self.place("shell/start", "# nothing\n"))))

    def test_what_lies_beside_a_tool_that_a_link_leads_to_counts(self):
        self.place("one/bin/tool")
        self.place("two/tool-1/run")
        self.place("three/package/dist/cli.js", "#!/usr/bin/env node\n")
        self.place("three/package/package.json", "{}")
        self.place("four/bin/last")
        self.place("five/bin/tool")
        for name, to in (("a", "one/bin/tool"), ("b", "two/tool-1/run"), ("c", "three/package/dist/cli.js"), ("d", "hop")):
            (self.bin / name).symlink_to(self.home / to)
        (self.home / "hop").symlink_to(self.home / "four/bin/last")
        (self.home / "one/bin/helper").symlink_to(self.home / "five/bin/tool")  # beside it, and a link in its turn
        self.reaches([self.place(f) for f in ("one/lib/libtool.so", "one/share/data", "two/tool-1/lib/libtool.so", "three/package/lib/index.js",
                                               "three/node_modules/other/index.js", "four/lib/libtool.so", "five/lib/libtool.so")] + [self.home / "one/lib/new.so"])

    def test_a_program_that_a_setting_names_is_followed_like_one_on_the_path(self):
        real, wrapper = self.place("ext/bin/real"), self.place("wrap/bin/sccache")
        wrapper.write_text(f"#!/bin/sh\n{self.home}/more/bin/helper\nexec {real} \"$@\"\n")
        deep = self.place("deep/last")
        self.place("more/bin/helper", f"#!/bin/sh\nexec {deep}\n")
        env = {"RUSTC_WRAPPER": str(wrapper)}
        self.reaches([real, self.home / "ext/lib/part.so", self.home / "wrap/lib/part.so", self.home / "more/bin/new", deep], **env)
        wrapper.write_text('#!/bin/sh\nexec "$HOME/$TOOL" "$@"\n')
        self.prove(**env)
        for _ in range(2):
            self.assertEqual(self.retry(**env)[0], ALL)

    def test_the_libraries_a_program_is_linked_with_count(self):
        program = self.home / "loose"  # right in the home folder, so nothing beside it can be compared
        shutil.copy(os.path.realpath("/bin/true"), program)
        library = self.place("far/libs/libc.so.6")
        shutil.copy(os.path.realpath(next(line for line in subprocess.run(["ldd", "/bin/true"], capture_output=True, text=True).stdout.split() if "libc.so" in line and line[0] == "/")), library)
        (self.bin / "tool").symlink_to(program)
        env = {"LD_LIBRARY_PATH": str(library.parent)}
        found, said = proof.libraries("/bin/true", {})
        self.assertIn("libc.so", said)
        self.assertNotIn("0x", said)  # where they are loaded differs each time
        self.assertIn(str(library), proof.libraries(str(program), env)[0])
        self.reaches([program, self.home / "far/libs/new.so"], **env)

    def test_npm_settings_under_any_name_are_read(self):
        shell, more, by_name, shared = self.place("shells/shell"), self.place("more/program"), self.place("named/x"), self.place("shared/ca.pem")
        shell.write_text(f"#!/bin/sh\nexec {more}\n")
        user, everyone = self.place("settings/mine", f"script-shell={shell}\ncafile={shared}\nregistry=https://registry.example/npm/\n//registry.example/:_authToken=a/b+c\n"), self.place("settings/everyone", f"editor={by_name}\n")
        prefix = self.place("prefix/etc/npmrc", f"git={self.place('git/tool')}\n")
        self.reaches([user, shell, more, shared, everyone, by_name, prefix, self.home / "git/tool"], NPM_CONFIG_USERCONFIG=str(user),
                     npm_config_globalconfig=str(everyone), npm_config_prefix=str(self.home / "prefix"))
        for line in ("script-shell=shells/shell", "script-shell=${HOME}/shells/shell", "cafile=ca.pem", "globalconfig=everyone"):
            self.assertIsNone(self.around(NPM_CONFIG_USERCONFIG=str(self.place("settings/other", line + "\n"))), line)
        # npm hands these on to every Node program that it starts.
        user.write_text(f"node-options=--require {self.place('preload.js')}\n")
        for _ in range(2):
            self.assertEqual(self.retry(NPM_CONFIG_USERCONFIG=str(user))[0], ALL)

    def test_files_that_node_loads_first_leave_nothing_out(self):
        last = self.place("c/last.js")
        self.passed()
        self.place("b/next.js", f'require("{self.home}/c/last")\n')
        first = self.place("a/first.js", 'require("../b/next"); require("package")\n')
        self.place("a/node_modules/package/index.js")
        for options in (f"--require {first}", f"-r {first}", f"-r={first}", f"--import={first}", f"--import 'data:text/javascript,import \"{first}\"'", f"--loader {first}", "--require package",
                        f"--max-old-space-size=100 --experimental-loader={first}", f"--env-file={first}", f"--openssl-config={first}", "--not-known-here"):
            for name in ("NODE_OPTIONS", "npm_config_node_options", "NPM_CONFIG_NODE_OPTIONS", "npm_config_node-options", "NPM_CONFIG_NODE-OPTIONS", "Npm_Config_node-Options"):
                env = {name: options}
                self.assertIsNone(self.around(**env), options)
        env = {"NODE_OPTIONS": f"--require {first}"}
        self.prove(**env)
        last.write_text("changed")
        for _ in range(2):
            ran, said = self.retry(**env)
            self.assertEqual(ran, ALL)
            self.assertIn("something they use can't be looked at, so nothing is reused", said)
        # Under the name with a dash, npm hands it on in the same way, and the file loads another one, which fails.
        env = {"npm_config_node-options": f"--require {first}"}
        self.prove(**env)
        last.write_text("process.exit(1)")
        self.tell(types="fail")
        self.assertEqual(self.prove("--retry", code=1, **env)[0], ALL)
        self.tell(types="pass")
        # A program on the path that hands them on is no way around that.
        self.place("tools/bin/tool", f'#!/bin/sh\nNODE_OPTIONS="--require {first}" exec node "$@"\n')
        for _ in range(2):
            self.assertEqual(self.retry()[0], ALL)
        (self.bin / "tool").unlink()
        # Options that load nothing are compared like any other setting.
        env = {"NODE_OPTIONS": "--use-openssl-ca --max-old-space-size=8192"}
        self.prove(**env)
        self.assertEqual(self.retry(**env)[0], [])
        self.assertEqual(self.retry(NODE_OPTIONS="--max-old-space-size=4096")[0], ALL)

    def around(self, **env):
        """What the script in this checkout makes of its surroundings."""
        code = "import os, sys; sys.path.insert(0, 'scripts'); import proof; print(proof.surroundings(os.environ))"
        said = subprocess.run([sys.executable, "-B", "-c", code], cwd=self.root, env={**self.env, **env}, check=True, capture_output=True, text=True).stdout.strip()
        return None if said == "None" else said

    def test_files_left_in_cargos_folder_run_everything(self):
        self.passed()
        target = self.root / "src-tauri/target"
        for path in ("core/x.rs", "core/lib.rs", "core/target/debug/x", "debug/x", "debug/deps/libx.rlib", "x"):
            for text in ("added", "edited"):  # of the same length
                self.write(f"src-tauri/target/{path}", text)
                ran, said = self.retry()
                self.assertEqual(ran, ALL, path)
                self.assertIn("what the runs here made isn't as the last one left it", said)
                self.assertEqual(self.retry()[0], [], path)
                if text == "added" and path != "core/lib.rs":  # the same size and date, but another file
                    before = (target / path).stat()
                    (target / path).write_text("other")
                    os.utime(target / path, ns=(before.st_atime_ns, before.st_mtime_ns))
                    self.assertEqual(self.retry()[0], ALL, path)
        # Cargo would run a build script there, and a whole proof fails on it. So must the retry.
        self.write("src-tauri/target/core/build.rs", "fn main() { panic!() }")
        for flags in (("--retry",), ("--retry",), ()):
            ran, said = self.prove(*flags, code=1)
            self.assertIn("offline", ran)
            self.assertIn("a build script that isn't in the commit", said)
        (target / "core/build.rs").unlink()
        self.assertEqual(self.retry()[0], ALL)
        # Put there after the check that would have seen it, while the same run still goes on.
        self.tell(restart=f"write {target}/core/build.rs")
        self.passed()
        self.tell(restart="pass")
        self.assertEqual(self.retry(code=1)[0], ALL)

    def test_what_changes_during_a_retry_takes_the_reused_checks_with_it(self):
        named = self.home / "named"
        named.write_text("before")
        (self.root / ".git/info").mkdir(exist_ok=True)
        (self.root / ".git/info/exclude").write_text("hidden.ts\n")
        for n, path in enumerate((named, self.bin / "helper", self.root / "src/hidden.ts", self.root / "dist/x.js", self.root / "src-tauri/gen/x",
                                  self.root / "src-tauri/target/core/x.rs", self.root / "src-tauri/target/debug/x", self.root / "src-tauri/target/core/target/x", "kept")):
            self.tell(types="fail", offline="pass")
            self.prove(code=1, SOME_SETTINGS=str(named))
            self.tell(types=f"write {self.kept('offline.log') if path == 'kept' else path}")
            ran, said = self.retry(code=1, SOME_SETTINGS=str(named))
            self.assertEqual(ran, ["types"], path)
            self.assertIn("**Council proof: FAIL, on a retry that took 7 of ", said)
            self.assertIn("| What the reused checks rely on | **FAIL**: files, settings or tools changed while the other checks ran", said)
            # Nor can the next one rely on any of it, or on what ran meanwhile.
            self.tell(types="pass")
            self.assertEqual(self.retry(SOME_SETTINGS=str(named))[0], ALL, path)
        # Without anything reused there is nothing to take back, and a plain proof is as before.
        self.tell(types=f"write {named}")
        self.assertNotIn("rely on", self.prove(SOME_SETTINGS=str(named))[1])

    def test_tools_and_named_files_replaced_by_others_of_the_same_version_run_everything(self):
        def replace(path, text):
            before = path.stat()
            new = path.with_name("new")
            new.write_text(text)
            new.chmod(before.st_mode)
            os.utime(new, ns=(before.st_atime_ns, before.st_mtime_ns))
            new.rename(path)
            self.assertEqual((path.stat().st_size, path.stat().st_mtime_ns), (before.st_size, before.st_mtime_ns))
        library, named, folder = self.home / "tools/lib/deep/part.js", self.home / "named", self.home / "folder/deep/part"
        for f in (library, folder):
            f.parent.mkdir(parents=True)
        for f in (library, named, folder):
            f.write_text("one")
        env = {"SOME_FILE": str(named), "SOME_FLAGS": f"-I{self.home}/folder -x"}
        self.prove(**env)
        for path, text in ((self.bin / "cc", TOOL.replace("NAME", "cc").replace("exit 1", "exit 2")), (library, "two"), (named, "two"), (folder, "two")):
            self.assertEqual(self.retry(**env)[0], [], path)
            replace(path, text)
            ran, said = self.retry(**env)
            self.assertEqual(ran, ALL, path)
            self.assertIn("the tools, system packages, settings or this script changed since its last pass", said)

    def test_python_packages_run_everything(self):
        # Python runs these before the first test, wherever it looks for packages.
        user = subprocess.run([sys.executable, "-c", "import site; print(site.getusersitepackages())"], env=self.env, capture_output=True, text=True).stdout.strip()
        self.assertTrue(user.startswith(str(self.home)))
        self.passed()
        self.assertEqual(self.retry()[0], [])
        for name, text in (("usercustomize.py", "one = 1"), ("usercustomize.py", "two = 2"), ("x.pth", "import os"), ("package/__init__.py", "")):
            Path(user, name).parent.mkdir(parents=True, exist_ok=True)
            Path(user, name).write_text(text)
            ran, said = self.retry()
            self.assertEqual(ran, ALL, name)
            self.assertIn("the tools, system packages, settings or this script changed since its last pass", said)
            self.assertEqual(self.retry()[0], [], name)
        # A real failure that only such a file makes isn't hidden behind the pass from before it.
        Path(user, "usercustomize.py").write_text("raise SystemExit")
        self.tell(tools="fail")
        self.assertEqual(self.prove("--retry", code=1, PYTHONNOUSERSITE="1")[0], ALL)

    def test_an_interpreter_outside_the_system_is_looked_at_whole(self):
        venv = self.home / "a venv"
        subprocess.run([sys.executable, "-m", "venv", "--without-pip", str(venv)], check=True)
        packages = next(venv.glob("lib/python*/site-packages"))
        self.env["PATH"] = f"{venv}/bin:{self.env['PATH']}"
        self.passed()
        self.assertEqual(self.retry()[0], [])
        (packages / "sitecustomize.py").write_text("x = 1")
        self.assertEqual(self.retry()[0], ALL)

    def test_links_inside_a_named_folder_are_followed(self):
        modules, tools, deeper = self.home / "modules", self.home / "node-tools/pkg", self.home / "deeper"
        for folder in (modules, tools, deeper):
            folder.mkdir(parents=True)
        (tools / "index.js").write_text("one")
        (deeper / "part.js").write_text("one")
        (modules / "pkg").symlink_to(tools)
        (tools / "deeper").symlink_to(deeper)
        (deeper / "back").symlink_to(modules)  # a circle
        (modules / "self").symlink_to(".")
        (modules / "nowhere").symlink_to("gone")
        self.prove(NODE_PATH=str(modules))
        self.assertEqual(self.retry(NODE_PATH=str(modules))[0], [])
        for path in (tools / "index.js", deeper / "part.js", tools / "new.js", modules / "gone"):
            path.write_text("two")
            self.assertEqual(self.retry(NODE_PATH=str(modules))[0], ALL, path)
            self.assertEqual(self.retry(NODE_PATH=str(modules))[0], [], path)
        # A package can load the ones that lie beside it, whether a link leads to its folder or to one of its files.
        for n, link in enumerate((modules / "linked", self.bin / "linked", modules / "part.js")):
            beside = self.home / f"other-tools-{n}/node_modules"
            (beside / "one").mkdir(parents=True)
            (beside / "one/main.js").write_text("one")
            link.symlink_to(beside / ("one" if n == 0 else "one/main.js"))
            self.assertEqual(self.retry(NODE_PATH=str(modules))[0], ALL, link)
            (beside / "two").mkdir()
            (beside / "two/index.js").write_text("one")
            self.assertEqual(self.retry(NODE_PATH=str(modules))[0], ALL, link)
            self.assertEqual(self.retry(NODE_PATH=str(modules))[0], [], link)
        # One that leads to a folder that everything uses can't be looked at whole.
        (deeper / "home").symlink_to(self.home)
        for _ in range(2):
            self.assertEqual(self.retry(NODE_PATH=str(modules))[0], ALL)

    def test_names_with_spaces_in_a_list_are_found(self):
        folders = [self.home / name for name in ("with a space", "plain", "one more: yes", "x")]
        for folder in folders:
            folder.mkdir()
            (folder / "index.js").write_text("one")
        for value, named in ((":".join(map(str, folders)), folders), (f"-I{folders[0]} -L {folders[1]} --x='{folders[2]}'", folders[:3]),
                             (f"{folders[3]} {folders[0]}", [folders[3], folders[0]])):
            self.prove(SOME_PATHS=value)
            self.assertEqual(self.retry(SOME_PATHS=value)[0], [])
            for folder in named:
                (folder / "index.js").write_text(str(time.time_ns()))
                self.assertEqual(self.retry(SOME_PATHS=value)[0], ALL, folder)

    def test_who_may_run_or_read_a_file_counts(self):
        wrapper, linker, part = self.home / "wrapper", self.home / "linker", self.home / "folder/deep/part"
        part.parent.mkdir(parents=True)
        for file in (wrapper, linker, part):
            file.write_text("#!/bin/sh\n")
            file.chmod(0o755)
        (self.home / ".npmrc").write_text(f"script-shell={linker}\n")
        (self.root / ".git/info").mkdir(exist_ok=True)
        (self.root / ".git/info/exclude").write_text("hidden.sh\n")
        self.write("hidden.sh", "x")
        env = {"RUSTC_WRAPPER": str(wrapper), "SOME_FOLDER": str(self.home / "folder")}
        self.prove(**env)
        for path, mode in ((wrapper, 0o644), (wrapper, 0o755), (linker, 0o644), (part, 0o644), (part.parent, 0o700), (self.home / "folder", 0o700),
                           (self.bin / "cc", 0o700), (self.root / "hidden.sh", 0o400), (self.root / "src/main.ts", 0o444), (self.root / "dist", 0o700)):
            self.assertEqual(self.retry(**env)[0], [], path)
            self.assertNotEqual(path.stat().st_mode & 0o777, mode)
            path.chmod(mode)
            self.assertEqual(self.retry(**env)[0], ALL, path)
        self.assertEqual(self.git("status", "--porcelain"), "")
        # What the settings file names counts by what it holds, too. So does where a link leads, to a file just like it.
        linker.write_text("#!/bin/bash\n")
        self.assertEqual(self.retry(**env)[0], ALL)
        other = self.home / "elsewhere/wrapper"
        other.parent.mkdir()
        shutil.move(wrapper, other)
        wrapper.symlink_to(other)
        self.assertEqual(self.retry(**env)[0], ALL)
        self.assertEqual(self.retry(**env)[0], [])

    def test_a_folder_that_cant_be_listed_runs_everything(self):
        closed = self.home / "folder/closed"
        closed.mkdir(parents=True)
        (closed / "part.js").write_text("one")
        if os.geteuid() == 0:  # root can list everything
            self.user = 65534
            for path in (self.home, *self.home.rglob("*")):
                os.chown(path, self.user, self.user, follow_symlinks=False)
        env = {"SOME_FOLDER": str(self.home / "folder")}
        self.prove(**env)
        self.assertEqual(self.retry(**env)[0], [])
        closed.chmod(0o311)  # no list of what is in it, but part.js can be read by its name
        self.addCleanup(closed.chmod, 0o755)
        self.assertEqual(self.retry(**env)[0], ALL)
        for text in ("two", "three"):
            (closed / "part.js").write_text(text)
            ran, said = self.retry(**env)
            self.assertEqual(ran, ALL)
            self.assertIn("something they use can't be looked at, so nothing is reused", said)
        closed.chmod(0o755)
        self.assertEqual(self.retry(**env)[0], ALL)
        self.assertEqual(self.retry(**env)[0], [])

    def test_a_history_that_lost_a_failure_or_is_out_of_order_proves_nothing(self):
        runs, listed = self.store() / "runs.jsonl", self.root / "src-tauri/target/proof-runs.jsonl"

        def lines(path):
            return [line for line in path.read_text().splitlines() if line]

        def write(path, kept):
            path.write_text("".join(f"\n{line}\n" for line in kept))
        self.passed()
        self.tell(types="fail")
        self.prove(code=1)
        self.tell(types="pass")
        pass_start, pass_end, fail_start, fail_end = record = lines(runs)
        cut, passed, cut2, then_cut, failed = listing = lines(listed)
        self.assertEqual(self.retry()[0], ["types"])
        for n, (a, b) in enumerate((
                ([pass_start, fail_start, fail_end, pass_end], listing), ([fail_start, fail_end, pass_start, pass_end], listing),
                ([fail_start, fail_end, pass_start, pass_end], [cut2, then_cut, failed, cut, passed]), ([pass_start, fail_start, pass_end], listing),
                ([pass_start, pass_end], listing), ([pass_start, pass_end, fail_end], listing), ([pass_start, pass_end, pass_end], [cut, passed]),
                ([pass_start, pass_end, pass_start, pass_end], [cut, passed]), (record, [cut, passed]), (record, [cut2, then_cut, failed, cut, passed]),
                (record, [cut, cut2, then_cut, failed, passed]), (record, [cut, passed, then_cut, failed]), ([pass_start, pass_end], [passed]),
                ([pass_start, pass_end], [cut, passed, passed]), ([pass_start, pass_end], [cut, then_cut.replace(json.loads(cut2)["run"], json.loads(cut)["run"]), passed]),
                ([pass_start, pass_end], [cut, passed, "[]"]), ([pass_start, pass_end, "[]"], [cut, passed]), ([pass_start, pass_end], [cut, passed, cut2]))):
            write(runs, a)
            write(listed, b)
            with self.subTest(n):
                # The files that the runs made are as they were, so only the history can say it.
                self.assertEqual(self.planned(), {}, n)
        # Told apart from one that is whole.
        write(runs, [pass_start, pass_end])
        write(listed, [cut, passed])
        self.assertEqual(sorted(self.planned()), ALL)
        # A run that is gone from both, when another one after it still knows of it.
        write(runs, record)
        write(listed, listing)
        self.assertEqual(self.retry()[0], ["types"])
        write(runs, [pass_start, pass_end, *lines(runs)[4:]])
        write(listed, [cut, passed, *lines(listed)[5:]])
        # It took passes from before the gap, so what it says can't be checked.
        self.assertEqual(self.retry()[0], ALL)

    def planned(self, end=0):
        """What a retry would reuse now. Nothing runs and nothing is written down. Files the checks made don't count."""
        with mock.patch.multiple(proof, ROOT=self.root, STORE=self.store(), EARLIER=self.root / "src-tauri/target/proof-runs.jsonl"):
            entry = [json.loads(line) for line in (self.store() / "runs.jsonl").read_text().splitlines() if '"end"' in line][end]
            last = proof.last_runs("now", entry["identity"], entry["surroundings"], entry["other"], entry["left"], (entry["packages"], "marks"))
        return {name: how for name, how in last.items() if not isinstance(how, str)}

    def test_names_that_are_no_text_run_everything_and_can_be_reported(self):
        self.change("src/lib/a.ts")
        self.passed()
        for folder in ("src/lib", "docs"):
            name = os.fsencode(self.root / folder) + b"/odd\xff|`\n.ts"
            for act in ("add", "change", "delete"):
                if act == "delete":
                    os.unlink(name)
                else:
                    with open(name, "a") as f:
                        f.write(act)
                self.commit(act)
                ran, said = self.retry()
                self.assertEqual(ran, ALL, act)
                self.assertIn(f"`{folder}/odd\\udcff??\\n.ts` changed since its pass on", said)
                self.assertIn("\\udcff", (self.root / "src-tauri/target/proof/proof.md").read_text())
        # Git can be told to write such names as they are, also about files that aren't committed.
        self.git("config", "core.quotePath", "false")
        with open(name, "w"):
            pass
        self.assertIn("Commit your changes first", self.retry(code=2)[1])
        os.unlink(name)
        # And in what git ignores, or in a setting.
        self.passed()
        (self.root / "dist").mkdir(exist_ok=True)
        with open(os.fsencode(self.root / "dist") + b"/\xff", "w"):
            pass
        self.assertEqual(self.retry()[0], ALL)
        self.assertEqual(self.retry()[0], [])
        self.assertEqual(self.retry(ODD=os.fsdecode(b"\xff"))[0], ALL)

    def test_edits_that_git_was_told_not_to_look_at_run_everything(self):
        for flag, undo in (("--assume-unchanged", "--no-assume-unchanged"), ("--skip-worktree", "--no-skip-worktree")):
            self.passed()
            self.git("update-index", flag, "src/main.ts")
            self.assertEqual(self.retry()[0], [])  # the flag alone changes no file
            self.write("src/main.ts", "edited")
            self.assertEqual(self.git("status", "--porcelain"), "")
            for _ in range(2):  # nor do passes with such an edit in place count for anything
                ran, said = self.retry()
                self.assertEqual(ran, ALL, flag)
                self.assertIn("files here are not as committed", said)
            self.git("update-index", undo, "src/main.ts")
            self.git("checkout", "-q", "--", "src/main.ts")
            self.assertEqual(self.retry()[0], ALL)
            # A file that git was told not to miss.
            self.git("update-index", flag, "docs/a.md")
            (self.root / "docs/a.md").unlink()
            self.assertEqual(self.git("status", "--porcelain"), "")
            self.assertEqual(self.retry()[0], ALL)
            self.git("update-index", undo, "docs/a.md")
            self.git("checkout", "-q", "--", "docs/a.md")

    def test_built_files_that_something_else_changed_meanwhile_prove_nothing(self):
        self.tell(rust="spoil")
        self.passed()
        self.tell(rust="pass")
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("the checkout or the tools changed while it last ran", said)

    def test_cargos_files_changed_between_two_checks_are_not_taken_for_theirs(self):
        # While a check works, nothing can tell its files from others. Once it is over, and before the next one, all can.
        for path, says in (("debug/x", {"build": "then debug/x"}), ("core/x.rs", {"offline": "then core/x.rs"})):
            self.passed()
            self.tell(**says)
            self.passed()
            self.tell(**dict.fromkeys(says, "pass"))
            ran, said = self.retry()
            self.assertEqual(ran, ALL, path)
            self.assertIn("the checkout or the tools changed while it last ran", said)
            self.assertEqual(self.retry()[0], [], path)

    def test_a_merged_release_is_proven_whole_every_time(self):
        self.git("branch", "-m", "work")
        self.change("package.json", '{"version": "1.0.1"}\n')
        self.commit("release: v1.0.1")
        self.passed()
        self.git("checkout", "-q", "-b", "merged", self.base)
        self.git("merge", "-q", "--no-ff", "-m", "Merge pull request #9 from x/y", "work")
        self.base = self.git("rev-parse", "HEAD")  # main is now this very commit
        for _ in range(3):
            ran, said = self.retry()
            self.assertEqual(ran, ALL)
            self.assertIn("main itself, and a commit that changes the version, are always proven whole", said)
            self.assertEqual(self.result()["reused"], [])

    def test_a_proof_and_a_retry_of_one_commit_are_not_the_same_run(self):
        self.passed()
        self.tell(offline="fail")
        self.prove(code=1)
        self.tell(offline="wait")
        first = subprocess.Popen([sys.executable, "-B", "scripts/proof.py", "--base", self.base, "--retry"], cwd=self.root, env=self.env,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while not (self.told / "pid").exists() or not (self.told / "pid").read_text():
            time.sleep(0.02)
        # Whoever asks for the whole proof now must not be handed the retry's report.
        ran, said = self.prove(code=2)
        self.assertIn("Another proof is running in this container", said)
        self.tell(offline="pass")
        self.assertEqual(first.wait(30), 0)
        self.assertEqual(self.reused().keys(), set(ALL) - {"offline"})

    def test_a_retry_is_refused_like_any_proof(self):
        self.passed()
        self.write("src/main.ts", "not committed")
        self.assertIn("Commit your changes first", self.retry(code=2)[1])
        self.git("checkout", "-q", "--", "src")
        outside = {"COUNCIL_PROOF_CLOUD": "", "CLAUDE_CODE_REMOTE": ""}
        self.assertIn("never run on the user's computers", self.retry(code=2, **outside)[1])
        got = subprocess.run([sys.executable, "-B", "scripts/proof.py", "--retry", "--result"], cwd=self.root, env=self.env, capture_output=True, text=True)
        self.assertEqual(got.returncode, 2)

    def test_a_container_that_cant_keep_a_record_reuses_nothing(self):
        self.passed()
        self.assertEqual(self.retry(HOME="/dev/null/nowhere")[0], ALL)


class Deciding(unittest.TestCase):
    """The parts, one at a time."""

    def test_which_checks_a_path_reaches(self):
        every = list(proof.STEPS)
        rust_side, front = [n for n in every if n != "types"], [n for n in every if n != "offline"]
        for path in ("src-tauri/src/lib.rs", "src-tauri/src/projects/mod.rs", "src-tauri/src/projects/worker/disconnect/tests.rs",
                     "src-tauri/tests/integration.rs", "src-tauri/src/orchestration/handler_tests.rs"):
            self.assertEqual(proof.reaches(path), rust_side, path)
        for path in ("src/main.ts", "src/lib/api.svelte.ts", "src/App.svelte", "src/app.css", "src/vite-env.d.ts", "src/lib/chat.mounted.test.ts",
                     "src/views/Settings.svelte", "src/lib/optimization/types.ts"):
            self.assertEqual(proof.reaches(path), front, path)

    def test_everything_else_reaches_every_check(self):
        for path in (
                # Manifests, lock files and build scripts, also deep inside the source folders and under other names.
                "src/package-lock.json", "src/package.json", "src/lib/package.json", "src/lib/x/package-lock.json", "src/yarn.lock", "src/pnpm-lock.yaml",
                "src-tauri/tests/fixture/Cargo.lock", "src-tauri/tests/fixture/Cargo.toml", "src-tauri/src/Cargo.toml", "src-tauri/src/x/Cargo.lock",
                "src-tauri/src/build.rs", "src-tauri/src/x/build.rs", "src-tauri/tests/build.rs", "src-tauri/src/BUILD.RS", "src-tauri/tests/cargo.LOCK",
                "src-tauri/src/Build.rs", "src-tauri/src/Cargo.rs", "src/Config.ts", "src/lib/Setup.ts", "src/lib/viteConfig.ts", "src/Package.json",
                "src-tauri/Cargo.toml", "src-tauri/Cargo.lock", "src-tauri/build.rs", "package.json", "package-lock.json",
                # Settings for tools, and tools.
                "src/vite.config.ts", "src/lib/vitest.config.ts", "src/svelte.config.ts", "src/tsconfig.ts", "src/lib/setup.ts", "src/vitest.setup.ts",
                "src/vitest.workspace.ts", "src/lib/config/a.ts", "src-tauri/src/config.rs", "src-tauri/tests/config/a.rs", "src/tsconfig.json",
                "src-tauri/src/rust-toolchain.rs", "src-tauri/src/x/rust-toolchain.toml", "src-tauri/src/clippy.toml", "src-tauri/tauri.conf.json",
                "src-tauri/capabilities/default.json", "tsconfig.json", "vite.config.ts", "vitest.config.ts", "svelte.config.js", "rust-toolchain.toml",
                # Hidden files and folders, and folders of installed or built things.
                "src/.npmrc", "src/lib/.env.ts", "src/.hidden/a.ts", "src-tauri/src/.cargo/config.toml", "src-tauri/src/.cargo/a.rs", "src-tauri/tests/.a.rs",
                "src/node_modules/x/index.ts", "src/lib/dist/a.ts", "src-tauri/src/target/a.rs", "src-tauri/src/gen/a.rs", ".cargo/config.toml", ".gitignore",
                ".github/workflows/main.yml",
                # A kind of file the table doesn't name, where it does name the folder.
                "src-tauri/src/optimization/routing.snapshot.json", "src-tauri/tests/fakes/fake_gh.sh", "src-tauri/tests/fakes/fake_routed.py",
                "src-tauri/src/x.test.ts", "src-tauri/tests/x.spec.mjs", "src-tauri/src/a.svelte", "src-tauri/src/a.rs.bak", "src-tauri/src/a.test.rs",
                "src-tauri/src/a", "src/a.rs", "src/a.js", "src/a.json", "src/a.md", "src/lib/a.html", "src/lib/a.tsx", "src/a.ts.orig", "src/a", "src/a.wasm",
                "src/a b/c.ts", "src/lib/x.y/a.ts", "src-tauri/src/a b/c.rs", "src-tauri/src/x.y/a.rs", "src/lib/a b.ts", "src/lib/a\n.ts", "src-tauri/src/a\nb.rs", "src/lib/../../package.ts",
                # A folder the table doesn't name, also when it only looks like one that it does.
                "src-tauri/srcs/a.rs", "src-tauri/src", "src-tauri/a.rs", "src-tauri/icons/a.rs", "srcs/a.ts", "src", "src/", "x/src/a.ts", "x/src-tauri/src/a.rs",
                "docs/src/a.rs", "docs/src-tauri/src/a.rs", "/src/a.ts", "./src/a.ts", "Src/a.ts", "src-tauri/SRC/a.rs", "",
                "index.html", "public/sw.js", "scripts/proof.py", "scripts/proof_tests/test_retry.py", "scripts/orchestration-offline.py",
                "docs/samples/claude-chat.jsonl", "docs/proof.md", "AGENTS.md", "README.md", "new-at-the-top"):
            self.assertEqual(proof.reaches(path), list(proof.STEPS), path)
        # Each rule is there, and looked at before any folder is.
        for path in ("src/lib/.a.ts", "src/node_modules/a.ts", "src-tauri/src/target/a.rs", "src-tauri/src/build.rs", "src/cargo.ts",
                     "src/package.json", "src-tauri/src/rust-toolchain.rs", "src/a.lock", "src/a.toml", "src/config.ts", "src/setup.ts", "src/workspace.ts"):
            self.assertTrue(re.search(proof.GLOBAL, path), path)
        self.assertEqual([sorted(spared) for _, spared in proof.SOURCES], [["types"], ["offline"]])

    def test_the_built_app_and_front_end_are_never_left_over_from_another_run(self):
        self.assertEqual(proof.NEEDS, {"rust": ["build"], "sandbox": ["build"], "restart": ["build"]})
        self.assertEqual(set(proof.NEEDS) | {"build", "offline", "frontend", "types", "tools"}, set(proof.STEPS))
        self.assertEqual(sorted(n for _, spared in proof.SOURCES for n in spared), ["offline", "types"])

    def test_what_the_spared_checks_can_read_is_as_the_table_says(self):
        # The front-end types: only src/, by the settings in the root, and those name nothing on the Rust side. TypeScript
        # can't open a Rust file: one that is imported counts as text ("?raw"), whatever it says.
        self.assertEqual(json.loads((REPO / "tsconfig.json").read_text())["include"], ["src/**/*.ts", "src/**/*.svelte"])
        self.assertEqual([f.name for f in [*REPO.glob("*.ts"), *REPO.glob("*.js"), *REPO.glob("tsconfig*.json")] if "src-tauri/src" in f.read_text()], [])
        code = {f: f.read_text() for f in (REPO / "src").rglob("*") if f.is_file() and f.suffix in (".ts", ".svelte")}
        self.assertEqual([str(f) for f, text in code.items() if re.search(r"""(from|import)\s*\(?\s*["'][^"']*\.rs["']""", text)], [])
        # The front-end tests can read all of it, and some do. So no kind of change spares them.
        self.assertFalse(any("frontend" in spared for _, spared in proof.SOURCES))
        # The headless build: no Tauri, and it only leaves the Rust side for the tests' fakes and the recorded samples.
        generator = (REPO / "scripts/orchestration-offline.py").read_text()
        self.assertIn('if not line.startswith(("tauri", "webkit", "whisper", "gtk"))', generator)
        self.assertEqual(re.findall(r"symlink_to\('([^']*)'\)", generator), ["../../tests", "../../docs"])
        self.assertEqual(re.findall(r"parents\[\d\][^\n]*", generator), ['parents[1] / "src-tauri"'])
        self.assertNotIn("root.parent", generator)

    def test_report_tells_reused_from_run(self):
        result = {"pass": True, "commit": "c", "tree": "t", "base": "origin/main", "base_commit": "b", "retry": True,
                  "steps": [{"name": "rust", "title": "Rust", "pass": True, "detail": "9 tests passed", "seconds": 5}],
                  "reused": [{"name": "types", "title": "Front-end types", "run": "r1", "commit": "a" * 40, "tree": "t0", "detail": "no type errors", "seconds": 12}],
                  "why": {"rust": "it did not pass the last time it ran here"}}
        text = proof.report(result)
        self.assertIn("**Council proof: PASS, on a retry that took 1 of 2 checks from earlier passes**", text)
        run, kept = text.split("**Not run again.**")
        self.assertIn("| Rust | pass: 9 tests passed | 5 s |", run)
        self.assertNotIn("Front-end types", run)
        self.assertIn(f"| Front-end types | `{'a' * 40}` | no type errors | 12 s | `reused/r1/` |", kept)
        self.assertIn("Run again, and why. Rust: it did not pass the last time it ran here.", kept)
        self.assertIn("**Council proof: FAIL, on a retry that took 1 of 2", proof.report({**result, "pass": False}))

    def test_a_proof_with_reused_checks_is_not_what_landed_asks_for(self):
        with tempfile.TemporaryDirectory() as folder:
            Path(folder, "proof.json").write_text(json.dumps({"pass": True, "tree": "t", "reused": [{"name": "types"}]}))
            with mock.patch.multiple(proof, OUT=Path(folder), git=lambda *a: "t"):
                with self.assertRaises(SystemExit) as refused:
                    proof.landed("origin/main")
                self.assertIn("NOT PROVEN: the proof here took 1 checks from earlier passes", str(refused.exception))
                Path(folder, "proof.json").write_text(json.dumps({"pass": True, "tree": "t", "retry": True, "reused": []}))
                with contextlib.redirect_stdout(io.StringIO()) as said:
                    proof.landed("origin/main")
                self.assertIn("PROVEN: origin/main is exactly the proven tree t", said.getvalue())


class Comparing(Repo):
    """`changed`: every path between a pass and now, or no answer at all."""

    def changed(self, passed, tree=None, commit="HEAD"):
        with mock.patch.object(proof, "ROOT", self.root):
            return proof.changed(passed, tree or self.git("rev-parse", f"{self.first}^{{tree}}"), self.git("rev-parse", commit))

    def test_names_both_ends_of_a_move_and_what_was_deleted(self):
        self.assertEqual(self.changed(self.first), [])
        self.git("mv", "docs/a.md", "src/b.md")
        self.git("rm", "-q", "src/main.ts")
        self.commit("move and delete", **{"src-tauri__src__lib.rs": "x", "a b\n\"c": "odd name"})
        self.assertEqual(sorted(self.changed(self.first)), sorted(['a b\n"c', "docs/a.md", "src-tauri/src/lib.rs", "src/b.md", "src/main.ts"]))
        # A file made runnable, with not a byte changed.
        before = self.git("rev-parse", "HEAD")
        (self.root / "src-tauri/src/lib.rs").chmod(0o755)
        self.commit("mode")
        self.assertEqual(self.changed(before, self.git("rev-parse", f"{before}^{{tree}}")), ["src-tauri/src/lib.rs"])
        # A link, or another repository, can stand for any path: added, changed, replaced by a file, or removed.
        for step, (make, undo) in enumerate(((lambda: (self.root / "src/a.ts").symlink_to("main.ts"), lambda: (self.root / "src/a.ts").unlink()),
                                             (lambda: self.git("update-index", "--add", "--cacheinfo", f"160000,{self.first},src/sub"),
                                              lambda: self.git("rm", "-q", "--cached", "src/sub")))):
            before = self.git("rev-parse", "HEAD")
            make()
            there = self.commit(f"special {step}") if step == 0 else (self.git("commit", "-qm", "sub"), self.git("rev-parse", "HEAD"))[1]
            self.assertIsNone(self.changed(before, self.git("rev-parse", f"{before}^{{tree}}")), step)
            undo()
            gone = self.commit(f"gone {step}") if step == 0 else (self.git("commit", "-qm", "sub gone"), self.git("rev-parse", "HEAD"))[1]
            self.assertIsNone(self.changed(there, self.git("rev-parse", f"{there}^{{tree}}")), step)
            self.assertEqual(self.changed(gone, self.git("rev-parse", f"{gone}^{{tree}}")), [])

    def test_gives_no_answer_when_the_pass_cant_be_placed(self):
        second = self.change("src/main.ts")
        tree = self.git("rev-parse", f"{self.first}^{{tree}}")
        self.assertEqual(self.changed(self.first), ["src/main.ts"])
        # Not named in full, or by a name that could come to mean another commit.
        for unclear in (self.first[:12], "HEAD~1", "main", "master", "", self.first + "^", "--all", "-" + self.first[1:]):
            self.assertIsNone(self.changed(unclear), unclear)
        self.git("branch", self.first[:10] + "aaaa", second)
        self.assertEqual(self.changed(self.first), ["src/main.ts"])
        # A commit that isn't here, one that is a tree, and one whose tree is not the tree that passed.
        self.assertIsNone(self.changed("1" * 40))
        self.assertIsNone(self.changed(tree, tree))
        self.assertIsNone(self.changed(self.first, self.git("rev-parse", "HEAD^{tree}")))
        # A pass on a commit beside this one, or after it.
        self.git("checkout", "-q", "-b", "side", self.first)
        side = self.change("docs/a.md")
        self.assertIsNone(self.changed(second, self.git("rev-parse", f"{second}^{{tree}}")))
        self.assertIsNone(self.changed(side, self.git("rev-parse", "HEAD^{tree}"), self.first))
        # Something standing in for the commit that passed.
        self.git("replace", self.first, second)
        self.assertEqual(self.changed(self.first, tree, side), ["docs/a.md"])
        self.git("replace", "-d", self.first)
        # Files that aren't committed.
        self.write("src/main.ts", "dirty")
        self.assertIsNone(self.changed(self.first))
        self.git("checkout", "-q", "--", "src")
        self.write("untracked", "")
        self.assertIsNone(self.changed(self.first))

    def test_a_version_change_is_seen_in_each_file_and_assumed_when_unknown(self):
        def release():
            with mock.patch.object(proof, "ROOT", self.root):
                return proof.release(self.base, self.git("rev-parse", "HEAD"))
        self.assertFalse(release())
        self.change("src/main.ts")
        self.assertFalse(release())
        self.commit("release: v1.0.0")
        self.assertTrue(release())
        self.commit("after it")
        self.assertFalse(release())
        for path, text in (("src-tauri/Cargo.toml", '[package]\nname = "x"\nversion = "1.0.1"\n'), ("src-tauri/Cargo.toml", "[package]\n"),
                           ("package.json", "not json"), ("src-tauri/tauri.conf.json", "[]")):
            before = (self.root / path).read_text()
            self.change(path, text)
            self.assertTrue(release(), text)
            self.change(path, before)
            self.assertTrue(release())  # back again, which is a change of version too
            self.change("src/main.ts")
            self.assertFalse(release())
        self.git("rm", "-q", "package.json")
        self.commit("gone")
        self.assertTrue(release())

    def test_main_itself_is_a_release_whatever_it_is_called(self):
        def release(base):
            with mock.patch.object(proof, "ROOT", self.root):
                return proof.release(base, self.git("rev-parse", "HEAD"))
        self.assertTrue(release(self.first))
        self.commit("the same files under another commit")
        self.assertTrue(release(self.first))
        self.change("src/main.ts")
        self.assertFalse(release(self.first))
        # A release merged here, where main already has its version: only the merge's first parent still has the old one.
        self.git("checkout", "-q", "-b", "release", self.first)
        version = self.change("package.json", '{"version": "1.0.1"}\n')
        self.git("checkout", "-q", "-")
        self.git("merge", "-q", "--no-ff", "-m", "Merge pull request #9", "release")
        self.assertTrue(release(version))
        self.change("src/main.ts")
        self.assertFalse(release(version))


class Telling(unittest.TestCase):
    """`identity` and `surroundings`: one value each, and none when a part is unknown."""
    NAMED = {"CLAUDE_CODE_REMOTE_SESSION_ID": "s", "CLAUDE_CODE_CONTAINER_ID": "c"}

    def setUp(self):
        # These tests also run inside Council's Docker image, where nothing has an identity. That is asked for below.
        outside = mock.patch.object(proof, "INSIDE", False)
        outside.start()
        self.addCleanup(outside.stop)

    def test_inside_the_docker_image_nothing_has_an_identity(self):
        script = "import os, sys; sys.path.insert(0, sys.argv[1]); import proof; print(proof.INSIDE, proof.identity(os.environ))"
        for image, inside in (("1", True), ("", False)):
            said = subprocess.run([sys.executable, "-B", "-c", script, str(REPO / "scripts")], capture_output=True, text=True, check=True,
                                  env={**os.environ, **self.NAMED, "COUNCIL_PROOF_IMAGE": image}).stdout.split()
            self.assertEqual((said[0], said[1] == "None"), (str(inside), inside))

    def test_identity_needs_every_part_and_changes_with_each(self):
        mine = proof.identity(self.NAMED)
        self.assertRegex(mine, "^[0-9a-f]{64}$")
        self.assertEqual(proof.identity(dict(self.NAMED)), mine)
        self.assertNotIn("s", {mine})
        for other in ({**self.NAMED, "CLAUDE_CODE_REMOTE_SESSION_ID": "t"}, {**self.NAMED, "CLAUDE_CODE_CONTAINER_ID": "d"}):
            self.assertNotIn(proof.identity(other), (mine, None))
        for unknown in ({}, {"CLAUDE_CODE_REMOTE_SESSION_ID": "s"}, {"CLAUDE_CODE_CONTAINER_ID": "c"}, {**self.NAMED, "CLAUDE_CODE_CONTAINER_ID": ""}):
            self.assertIsNone(proof.identity(unknown))
        with mock.patch.object(proof, "INSIDE", True):
            self.assertIsNone(proof.identity(self.NAMED))
        with mock.patch.object(proof.socket, "gethostname", return_value="another"):
            self.assertNotIn(proof.identity(self.NAMED), (mine, None))
        with mock.patch.object(proof.socket, "gethostname", return_value=""):
            self.assertIsNone(proof.identity(self.NAMED))
        with mock.patch.object(proof.os, "getuid", return_value=12345):
            self.assertNotIn(proof.identity(self.NAMED), (mine, None))
        real = Path.read_text

        def boot(path, *args, **kwargs):
            if str(path) == "/proc/sys/kernel/random/boot_id":
                return boot.says() if callable(boot.says) else boot.says
            return real(path, *args, **kwargs)
        with mock.patch.object(proof.Path, "read_text", boot):
            boot.says = "another boot\n"
            self.assertNotIn(proof.identity(self.NAMED), (mine, None))
            boot.says = "\n"
            self.assertIsNone(proof.identity(self.NAMED))
            boot.says = mock.Mock(side_effect=OSError("no /proc"))
            self.assertIsNone(proof.identity(self.NAMED))
        with tempfile.TemporaryDirectory() as folder:  # not a checkout
            with mock.patch.object(proof, "ROOT", Path(folder)):
                self.assertIsNone(proof.identity(self.NAMED))

    def test_surroundings_take_in_tools_packages_settings_and_the_script(self):
        # Folders of its own: this machine's hold a thousand programs, and all of them would be looked at each time.
        tools_folder = tempfile.TemporaryDirectory()
        self.addCleanup(tools_folder.cleanup)
        few, more = Path(tools_folder.name) / "few/bin", Path(tools_folder.name) / "more/bin"
        for place, names in ((few, ["x"]), (more, ["x", "y"])):
            place.mkdir(parents=True)
            for name in names:
                (place / name).write_text("#!/bin/sh\n")
        def around(environ=None, **tools):
            def answers(command, timeout=60):
                return tools.get(command[0], command[0] + " 1")
            with mock.patch.object(proof, "answers", answers), mock.patch.object(proof.shutil, "which", return_value=str(few / "x")), \
                    mock.patch.object(proof, "tool_folders", return_value=[]), mock.patch.object(proof, "ABOVE", "(?!)"):  # wherever this checkout lies
                return proof.surroundings(environ or {"PATH": str(few)})
        same = around()
        self.assertRegex(same, "^[0-9a-f]{64}$")
        self.assertEqual(around(), same)
        for tool in ("rustc", "cargo", "node", "npm", "cc", "pkg-config", "dpkg-query"):
            self.assertNotIn(around(**{tool: "2"}), (same, None), tool)
            self.assertIsNone(around(**{tool: None}), tool)
        # Every setting counts, also one that nobody thought of. Only what differs from shell to shell doesn't.
        for name in ("TAURI_CONFIG", "VITE_X", "VITEST", "PYTHONPATH", "CMAKE_GENERATOR", "LIBCLANG_PATH", "BINDGEN_EXTRA_CLANG_ARGS", "OPENSSL_DIR", "CPATH",
                     "LIBRARY_PATH", "LD_LIBRARY_PATH", "AR", "CC", "CC_x86_64_unknown_linux_gnu", "MAKEFLAGS", "GIT_CONFIG_GLOBAL", "SHELL", "TZ", "LANG",
                     "CI", "HOME", "RUSTFLAGS", "CARGO_BUILD_JOBS", "CARGO_PROFILE_DEV_DEBUG", "npm_config_registry", "TERM", "UNHEARD_OF"):
            one, two = around({"PATH": str(few), name: "/one"}), around({"PATH": str(few), name: "/two"})
            self.assertEqual(len({same, one, two}), 3, name)
        one, two = (around({"PATH": str(few), "NODE_OPTIONS": f"--max-old-space-size={size}"}) for size in (1000, 2000))
        self.assertEqual(len({same, one, two, None}), 4)
        self.assertNotEqual(around({"PATH": str(more)}), same)
        self.assertEqual(around({"PATH": str(few), "OLDPWD": "/x", "SHLVL": "7", "_": "/bin/x", "TRACEPARENT": "0"}), same)
        self.assertEqual(proof.HARMLESS, ("_", "SHLVL", "OLDPWD", "TRACEPARENT"))
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / "proof.py"
            script.write_text("one")
            with mock.patch.object(proof, "__file__", str(script)):
                one = around()
                script.write_text("two")
                self.assertNotEqual(around(), one)

    def test_the_folders_of_the_tools_are_looked_at_whole(self):
        folders = proof.tool_folders(os.environ)
        self.assertEqual(proof.SYSTEM, ("/usr", "/etc"))
        self.assertEqual(folders[:2], ["/usr", "/etc"])
        self.assertTrue(Path(folders[2], "lib").is_dir())  # Rust's own, not rustup's stand-ins on the path
        self.assertTrue(any(Path(folders[3]).rglob("node_modules/npm/package.json")))
        self.assertEqual([Path(f).parts[-2:] for f in folders[4:6]], [("registry", "src"), ("git", "checkouts")])
        # Node's last resort, and where Python keeps its library and packages, the user's own among them.
        self.assertEqual(folders[6:8], [str(Path.home() / ".node_modules"), str(Path.home() / ".node_libraries")])
        self.assertLessEqual({sys.prefix, sys.base_prefix, site.getusersitepackages(), *site.getsitepackages()}, set(folders))
        with mock.patch.object(proof, "answers", return_value=None):
            self.assertIsNone(proof.tool_folders(os.environ))
        with mock.patch.object(proof.shutil, "which", return_value=None):
            self.assertIsNone(proof.tool_folders(os.environ))

    def test_surroundings_take_in_files_that_settings_name_and_that_lie_above(self):
        class Near(type(Path())):
            """Has only its own folder above it: in /tmp, a file of any other program can look like a setting."""
            parents = property(lambda self: (self.parent,))
        with tempfile.TemporaryDirectory() as folder:
            root = Near(folder) / "above/repo"
            root.mkdir(parents=True)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            named, tools = Path(folder) / "named", Path(folder) / "tools"
            named.write_text("one")
            tools.mkdir()
            few = Path(folder) / "few/bin"  # not all of this machine's programs, which would be looked at each time
            few.mkdir(parents=True)
            for tool in ("rustc", "cargo", "node", "npm", "cc", "pkg-config", "dpkg-query", "git", "env", "sh"):
                if shutil.which(tool):
                    (few / tool).symlink_to(shutil.which(tool))

            def around():
                with mock.patch.multiple(proof, ROOT=root, tool_folders=lambda environ: []):
                    return proof.surroundings({"PATH": str(few), "HOME": os.environ["HOME"], "SOME_SETTINGS": str(named), "NODE_PATH": str(tools)})
            seen = [around()]
            self.assertIsNotNone(seen[0])
            self.assertEqual(around(), seen[0])
            subprocess.run(["git", "-C", str(root), "config", "branch.x.remote", "origin"], check=True)
            self.assertEqual(around(), seen[0])  # what a push writes
            for change in (lambda: named.write_text("two"), lambda: (tools / "tool").write_text("x"), lambda: (tools / "tool").write_text("longer"),
                           lambda: (root.parent / ".npmrc").write_text("x"), lambda: (root.parent / "postcss.config.js").write_text("x"), lambda: (root.parent / ".postcssrc.json").write_text("x"),
                           lambda: subprocess.run(["git", "-C", str(root), "config", "core.autocrlf", "true"], check=True),
                           lambda: (root / ".git/info/attributes").write_text("* text")):
                change()
                now = around()
                self.assertIsNotNone(now)
                self.assertNotIn(now, seen)
                seen.append(now)
            # Other programs' passing files, seen in /tmp while the checks ran, only look like settings by chance.
            (root.parent / ".hiddenrc").mkdir()
            for chance in (".git_signing_buffer_tmpOunTRC", ".tmpz6dNRc", "tmpab12xyrc"):
                (root.parent / chance).write_text("x")
            self.assertEqual(around(), seen[-1])
            for folder in (root.parent / ".cargo", root / ".cargo", root / "src-tauri/.cargo"):
                folder.mkdir(parents=True)
                (folder / "config.toml").write_text("")
                self.assertIsNone(around(), folder)
                (folder / "config.toml").unlink()
                self.assertEqual(around(), seen[-1])
            (root.parent / "node_modules").mkdir()
            self.assertIsNone(around())


if __name__ == "__main__":
    unittest.main()
