"""`proof.py --retry`: what an author's own earlier passes may stand for after a fix, and all that must not."""
import contextlib
import hashlib
import io
import json
import os
import re
import shutil
import signal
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

# The script as it is, with its eight checks replaced by ones that do as the test tells them and say that they ran.
STAND_IN = """
def stand_in(name):
    told = ROOT / "src-tauri/target/told"

    def check(_):
        (OUT / f"{name}.log").write_text(f"{name} ran on {git('rev-parse', 'HEAD')}\\n")
        with open(told / "ran", "a") as ran:
            ran.write(name + "\\n")
        say = (told / name).read_text() if (told / name).exists() else "pass"
        if say == "wait":
            (told / "pid").write_text(str(os.getpid()))
            while (told / name).read_text() == "wait":
                time.sleep(0.02)
            say = (told / name).read_text()
        if say == "litter":
            (ROOT / "left-behind").write_text("x")
        if say == "fail":
            raise Failed("it broke")
        if name in PICTURES:
            (OUT / PICTURES[name][0]).write_text("a picture")
        return f"{name} works"
    return check
STEPS = {name: (stand_in(name), step[1]) for name, step in STEPS.items()}
missing = lambda: []
wait, time.sleep = time.sleep, lambda seconds: wait(min(seconds, 0.05))  # `follow` looks once a second
environment = lambda: "a stand-in"
root_access = lambda: []
"""
TOOL = '#!/bin/sh\n[ "$TOOL_FAILS" = "${0##*/}" ] && exit 1\necho "$0 ${TOOL_SAYS:-1.0}"\n'


class Repo(unittest.TestCase):
    """A checkout with Council's layout, in what looks like one Claude cloud worker's container."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.home, self.root = Path(folder.name), Path(folder.name) / "repo"
        source = Path(proof.__file__).read_text().replace('\nif __name__ ==', STAND_IN + '\nif __name__ ==')
        files = {".gitignore": "target\n", "scripts/proof.py": source, "package.json": '{"version": "1.0.0"}\n',
                 "src-tauri/tauri.conf.json": '{"version": "1.0.0"}\n', "src-tauri/Cargo.toml": '[package]\nname = "x"\nversion = "1.0.0"\n',
                 "src-tauri/src/lib.rs": "", "src/main.ts": "", "docs/a.md": "Words enough for git to know this file again after a move.\n" * 3,
                 **{f"bin/{tool}": TOOL for tool in ("npm", "rustc", "cargo", "node", "cc", "pkg-config", "dpkg-query")}}
        for path, text in files.items():
            self.write(path, text)
            if path.startswith("bin/"):
                (self.root / path).chmod(0o755)
        outside = {k: v for k, v in os.environ.items() if k not in ("COUNCIL_PROOF_IMAGE", "TOOL_SAYS", "TOOL_FAILS")}
        self.env = {**outside, "HOME": folder.name, "PATH": f"{self.root / 'bin'}:{os.environ['PATH']}", "COUNCIL_PROOF_CLOUD": "1",
                    "CLAUDE_CODE_REMOTE_SESSION_ID": "the author's session", "CLAUDE_CODE_CONTAINER_ID": "the author's container"}
        self.git("init", "-q")
        self.first = self.commit("one")
        self.told = self.root / "src-tauri/target/told"
        self.told.mkdir(parents=True)

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text)

    def git(self, *args):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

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
        got = subprocess.run([sys.executable, "-B", "scripts/proof.py", "--base", self.first, *flags], cwd=self.root, env={**self.env, **env},
                             capture_output=True, text=True, timeout=120)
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

    def test_after_a_rust_fix_only_the_front_end_checks_stand(self):
        self.tell(rust="fail")
        self.assertEqual(self.prove(code=1)[0], ALL)
        self.tell(rust="pass")
        fix = self.change("src-tauri/src/lib.rs")
        ran, said = self.retry()
        self.assertEqual(ran, sorted(set(ALL) - {"frontend", "types"}))
        self.assertEqual(self.reused(), {"frontend": self.first, "types": self.first})
        # Reused and run are told apart, with the commit each reused check really passed on, in full.
        self.assertIn("**Council proof: PASS, on a retry that took 2 of 8 checks from earlier passes**", said)
        self.assertIn(f"| Front-end tests | `{self.first}` | frontend works |", said)
        self.assertIn(f"| Front-end types | `{self.first}` | types works |", said)
        self.assertEqual([s["name"] for s in self.result()["steps"]], [n for n in proof.STEPS if n not in ("frontend", "types")])
        self.assertNotIn("| Front-end tests | pass", said)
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
        for failed, runs in (("restart", ["build", "restart"]), ("sandbox", ["build", "sandbox"]), ("rust", ["build", "rust"]),
                             ("offline", ["offline"]), ("types", ["types"]), ("build", ["build"])):
            self.tell(**{failed: "fail"})
            self.assertEqual(self.prove(code=1)[0], ALL)
            self.tell(**{failed: "pass"})
            ran, said = self.retry()
            self.assertEqual(ran, runs, failed)
            if failed != "build" and "build" in runs:
                self.assertIn(f"Whole app build: {proof.STEPS[failed][1]} runs again and needs what this makes", said)
            # The app that the window checks open is only ever the one this run built.
            self.assertEqual(self.retry()[0], [])

    def test_a_reused_check_keeps_its_log_and_pictures(self):
        self.prove()
        self.change("src/main.ts")
        out = self.root / "src-tauri/target/proof"
        self.retry()
        self.assertEqual((out / "reused/offline.log").read_text(), f"offline ran on {self.first}\n")
        self.assertFalse((out / "offline.log").exists())
        self.retry()
        self.assertEqual(sorted(f.name for f in (out / "reused").iterdir()), sorted([*(f"{n}.log" for n in ALL), "window-1.png"]))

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
        # So a later change on the Rust side is held against the first commit, and the front-end checks against the third.
        self.change("src-tauri/src/lib.rs")
        ran, said = self.retry()
        self.assertEqual(ran, sorted(set(ALL) - {"frontend", "types"}))
        self.assertEqual(self.reused(), {"frontend": third, "types": third})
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
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"frontend", "types"}))

    def test_a_link_or_another_repository_among_the_changes_reaches_every_check(self):
        self.passed()
        (self.root / "src/lib").mkdir()
        (self.root / "src/lib/linked.ts").symlink_to("../../package.json")
        self.commit("a link that looks like a source file")
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("can't be compared with this commit", said)
        (self.root / "src/lib/linked.ts").unlink()
        self.write("src/lib/linked.ts", "now a file")
        self.commit("the link becomes a file")
        self.assertEqual(self.retry()[0], ALL)
        self.change("src/lib/linked.ts")
        self.assertEqual(self.retry()[0], sorted(set(ALL) - {"offline"}))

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
        self.assertEqual(ran, sorted(set(ALL) - {"frontend", "types"}))
        self.assertIn("Orchestration without the desktop: it did not pass the last time it ran here", said)

    def test_a_run_that_was_cut_off_proves_nothing_and_voids_what_it_set_out_to_run(self):
        self.passed()
        self.tell(offline="wait")
        child = subprocess.Popen([sys.executable, "-B", "scripts/proof.py", "--base", self.first], cwd=self.root, env=self.env,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while not (self.told / "pid").exists():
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
        self.assertEqual(self.retry()[0], ["build", "rust"])
        self.passed()
        self.kept("window-1.png").unlink()
        ran, said = self.retry()
        self.assertEqual(ran, ["build", "restart"])
        self.assertIn(f"Real app opens, closes and reopens: the log or pictures of its pass on `{self.first}` are gone or were changed", said)
        # A line cut off while it was written may have been a failure.
        self.passed()
        with open(runs, "a") as record:
            record.write('{"event": "end", "run": "x", "pas')
        ran, said = self.retry()
        self.assertEqual(ran, ALL)
        self.assertIn("the record of earlier runs here is damaged", said)
        # A pass that no run on record set out to make, a pass with parts missing, and no record at all.
        self.passed()
        end = json.loads([line for line in runs.read_text().splitlines() if '"end"' in line][-1])
        self.tell(rust="fail")
        self.prove(code=1)
        self.tell(rust="pass")
        with open(runs, "a") as record:
            record.write("\n" + json.dumps({**end, "run": "made-up"}) + "\n")
        self.assertEqual(self.retry()[0], ["build", "rust"])
        # Nor a second ending, with passes in it, for a run that already ended with a failure.
        self.tell(rust="fail")
        self.prove(code=1)
        self.tell(rust="pass")
        failed = json.loads([line for line in runs.read_text().splitlines() if '"start"' in line][-1])["run"]
        with open(runs, "a") as record:
            record.write("\n" + json.dumps({**end, "run": failed, "passed": {"rust": {**end["passed"]["rust"], "files": {}}}}) + "\n")
        self.assertEqual(self.retry()[0], ["build", "rust"])
        self.passed()
        text = runs.read_text()
        for without in ("identity", "surroundings", "sealed", "tree", "commit"):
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
        self.root, self.told = copy, copy / "src-tauri/target/told"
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
            self.assertIn("the tools here don't all answer, so nothing is reused", said)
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
                self.assertIn("a commit that changes the version is always proven whole", said)
                self.assertEqual(self.result()["reused"], [])
        # Also when the version can't be read, and by its name alone.
        self.change("package.json", "{}\n")
        self.assertEqual(self.retry()[0], ALL)

    def test_a_proof_and_a_retry_of_one_commit_are_not_the_same_run(self):
        self.passed()
        self.tell(offline="fail")
        self.prove(code=1)
        self.tell(offline="wait")
        first = subprocess.Popen([sys.executable, "-B", "scripts/proof.py", "--base", self.first, "--retry"], cwd=self.root, env=self.env,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while not (self.told / "pid").exists():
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
        rust_side, front = [n for n in every if n not in ("frontend", "types")], [n for n in every if n != "offline"]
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
        self.assertEqual([sorted(spared) for _, spared in proof.SOURCES], [["frontend", "types"], ["offline"]])

    def test_the_built_app_and_front_end_are_never_left_over_from_another_run(self):
        self.assertEqual(proof.NEEDS, {"rust": ["build"], "sandbox": ["build"], "restart": ["build"]})
        self.assertEqual(set(proof.NEEDS) | {"build", "offline", "frontend", "types", "tools"}, set(proof.STEPS))
        self.assertEqual(sorted(n for _, spared in proof.SOURCES for n in spared), ["frontend", "offline", "types"])

    def test_what_the_spared_checks_can_read_is_as_the_table_says(self):
        # The front-end checks: only src/, by the settings in the root, and nothing there names the Rust side.
        self.assertEqual(json.loads((REPO / "tsconfig.json").read_text())["include"], ["src/**/*.ts", "src/**/*.svelte"])
        naming = [str(f.relative_to(REPO)) for f in [*(REPO / "src").rglob("*"), *REPO.glob("*.ts"), *REPO.glob("*.js"), REPO / "index.html"]
                  if f.is_file() and f.suffix in (".ts", ".js", ".svelte", ".html", ".css") and re.search(r"src-tauri/|\.\./\.\./(docs|scripts)", f.read_text())]
        self.assertEqual(naming, [])
        # The headless build: no Tauri, and it only leaves the Rust side for the tests' fakes and the recorded samples.
        generator = (REPO / "scripts/orchestration-offline.py").read_text()
        self.assertIn('if not line.startswith(("tauri", "webkit", "whisper", "gtk"))', generator)
        self.assertEqual(re.findall(r"symlink_to\('([^']*)'\)", generator), ["../../tests", "../../docs"])
        self.assertEqual(re.findall(r"parents\[\d\][^\n]*", generator), ['parents[1] / "src-tauri"'])
        self.assertNotIn("root.parent", generator)

    def test_report_tells_reused_from_run(self):
        result = {"pass": True, "commit": "c", "tree": "t", "base": "origin/main", "base_commit": "b", "retry": True,
                  "steps": [{"name": "rust", "title": "Rust", "pass": True, "detail": "9 tests passed", "seconds": 5}],
                  "reused": [{"name": "types", "title": "Front-end types", "commit": "a" * 40, "tree": "t0", "detail": "no type errors", "seconds": 12}],
                  "why": {"rust": "it did not pass the last time it ran here"}}
        text = proof.report(result)
        self.assertIn("**Council proof: PASS, on a retry that took 1 of 2 checks from earlier passes**", text)
        run, kept = text.split("**Not run again.**")
        self.assertIn("| Rust | pass: 9 tests passed | 5 s |", run)
        self.assertNotIn("Front-end types", run)
        self.assertIn(f"| Front-end types | `{'a' * 40}` | no type errors | 12 s |", kept)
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
                return proof.release(self.first, self.git("rev-parse", "HEAD"))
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
            self.assertFalse(release())
        self.git("rm", "-q", "package.json")
        self.commit("gone")
        self.assertTrue(release())


class Telling(unittest.TestCase):
    """`identity` and `surroundings`: one value each, and none when a part is unknown."""
    NAMED = {"CLAUDE_CODE_REMOTE_SESSION_ID": "s", "CLAUDE_CODE_CONTAINER_ID": "c"}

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
        def around(environ=None, **tools):
            def answers(command, timeout=60):
                return tools.get(command[0], command[0] + " 1")
            with mock.patch.object(proof, "answers", answers), mock.patch.object(proof.shutil, "which", return_value="/bin/x"):
                return proof.surroundings(environ or {"PATH": "/bin"})
        same = around()
        self.assertRegex(same, "^[0-9a-f]{64}$")
        self.assertEqual(around(), same)
        for tool in ("rustc", "cargo", "node", "npm", "cc", "pkg-config", "dpkg-query"):
            self.assertNotIn(around(**{tool: "2"}), (same, None), tool)
            self.assertIsNone(around(**{tool: None}), tool)
        for environ in ({"PATH": "/usr/bin"}, {"PATH": "/bin", "CARGO_BUILD_JOBS": "4"}, {"PATH": "/bin", "RUSTFLAGS": "-g"}, {"PATH": "/bin", "CI": "1"},
                        {"PATH": "/bin", "NODE_OPTIONS": "x"}, {"PATH": "/bin", "npm_config_registry": "x"}, {"PATH": "/bin", "LD_LIBRARY_PATH": "x"}, {"PATH": "/bin", "CC": "clang"}, {"PATH": "/bin", "HOME": "/x"}):
            self.assertNotEqual(around(environ), same, environ)
        # What no check reads makes no difference, and nothing of a setting's value is in the result.
        self.assertEqual(around({"PATH": "/bin", "CLAUDE_CODE_SESSION_ID": "x", "TERM": "dumb", "CCR_X": "1"}), same)
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / "proof.py"
            script.write_text("one")
            with mock.patch.object(proof, "__file__", str(script)):
                one = around()
                script.write_text("two")
                self.assertNotEqual(around(), one)


if __name__ == "__main__":
    unittest.main()
