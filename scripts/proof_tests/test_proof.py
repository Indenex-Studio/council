import json
import os
import re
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


class Counting(unittest.TestCase):
    def test_reads_each_runner(self):
        cargo = "test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1.0s\n" \
                "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.0s\n"
        self.assertEqual(proof.tests_run(cargo, proof.CARGO), (15, 1))
        self.assertEqual(proof.tests_run("\x1b[2m      Tests \x1b[22m \x1b[32m490 passed\x1b[39m (490)\n", proof.VITEST), (490, 0))
        self.assertEqual(proof.tests_run("      Tests  1 passed | 3 skipped (4)\n", proof.VITEST), (1, 3))
        self.assertEqual(proof.tests_run("Ran 1 test in 0.1s\n\nOK\n", proof.UNITTEST), (1, 0))
        self.assertEqual(proof.tests_run("Ran 5 tests in 0.1s\n\nOK (skipped=2)\n", proof.UNITTEST), (3, 2))

    def test_failures_and_empty_runs_count_nothing(self):
        self.assertEqual(proof.tests_run("test result: FAILED. 12 passed; 1 failed; 0 ignored\n", proof.CARGO), (0, 0))
        self.assertEqual(proof.tests_run("test result: ok. 0 passed; 0 failed; 9 ignored; 0 measured; 0 filtered out; finished in 1.0s\n", proof.CARGO), (0, 9))
        # A filter left tests out, so this is not the suite.
        self.assertEqual(proof.tests_run("test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 900 filtered out; finished in 1.0s\n", proof.CARGO), (0, 0))
        self.assertEqual(proof.tests_run("      Tests  1 failed | 3 passed (4)\n", proof.VITEST), (0, 0))
        self.assertEqual(proof.tests_run("Ran 2 tests in 0.1s\n\nOK (skipped=2)\n", proof.UNITTEST), (0, 2))
        self.assertEqual(proof.tests_run("", proof.VITEST), (0, 0))


class Missing(unittest.TestCase):
    """Which side a Rust problem is on. `cargo` answers as told; everything else is there."""

    def lacks(self, metadata, fetch, stderr=""):
        answers = {"metadata": metadata, "fetch": fetch}

        def cargo(command, **_):
            return subprocess.CompletedProcess(command, answers.get(command[1], 0) if command[0] == "cargo" else 0, "v99", stderr)
        with mock.patch.object(proof.shutil, "which", return_value="/bin/x"), mock.patch.object(proof.subprocess, "run", cargo):
            return [m for m in proof.missing() if "crates" in m]

    def test_only_unreachable_crates_are_the_containers_fault(self):
        self.assertEqual(self.lacks(0, 0), [])
        self.assertEqual(len(self.lacks(0, 101, "failed to download")), 1)
        self.assertEqual(self.lacks(0, 101, "the lock file needs to be updated but --locked was passed"), [])
        self.assertEqual(self.lacks(101, 101, "invalid Cargo.toml"), [])


class Refusing(unittest.TestCase):
    CLOUD = {"CLAUDE_CODE_REMOTE": "true"}

    def test_never_outside_the_cloud(self):
        self.assertIn("never run on the user's computers", proof.refuse_reason({}, "", True, "origin/main"))
        self.assertIsNone(proof.refuse_reason(self.CLOUD, "", True, "origin/main"))
        self.assertIsNone(proof.refuse_reason({"COUNCIL_PROOF_CLOUD": "1"}, "", True, "origin/main"))

    def test_only_a_clean_commit_on_top_of_main(self):
        self.assertIn("Commit your changes", proof.refuse_reason(self.CLOUD, " M a", True, "origin/main"))
        self.assertIn("Merge origin/main", proof.refuse_reason(self.CLOUD, "", False, "origin/main"))


class Plan(unittest.TestCase):
    def test_every_step_runs_once(self):
        planned = [n for c in proof.COLUMNS for n in c] + proof.AFTER
        self.assertEqual(sorted(planned), sorted(proof.STEPS))

    def test_report_shows_a_failure(self):
        steps = [{"title": "A", "pass": True, "detail": "1 tests passed", "seconds": 1},
                 {"title": "B", "pass": False, "detail": "exit code 1", "seconds": 2}]
        text = proof.report({"pass": False, "commit": "c", "tree": "t", "base": "origin/main", "base_commit": "b", "steps": steps})
        self.assertIn("Council proof: FAIL", text)
        self.assertIn("| B | **FAIL**: exit code 1 | 2 s |", text)

    def test_report_names_the_environment_and_earlier_runs(self):
        text = proof.report({"pass": True, "commit": "c", "tree": "t", "base": "origin/main", "base_commit": "b", "steps": [],
                             "environment": "Some Linux, rustc 1", "earlier": ["FAIL (rust)"]})
        self.assertIn("Ran with Some Linux, rustc 1.", text)
        self.assertIn("**Run 2 of this commit in this container.** Earlier: FAIL (rust).", text)


class OneLibraryTwoBuilds(unittest.TestCase):
    """The headless build repeats 1181 of the app's library tests by name. Both still run whole: nothing shows
    that a repeated test does the same in both builds (docs/proof-two-builds.md). And each program must have
    run exactly the tests compiled into it."""
    LIB = "cargo test --locked --lib"
    HEADLESS = "cargo test --manifest-path target/core/Cargo.toml --lib"
    CONTRACT = f"{sys.executable} -B scripts/orchestration-offline.py"
    SHARED = ["store::tests::opens", "chats::tests::asks", "projects::real::real_web"]
    IGNORED = ["projects::real::real_web"]
    OWN = ["orchestration_commands::command_roundtrip", "orchestration_commands::t197_followup::valid_queue"]
    PROGRAMS = {LIB: (SHARED + ["commands::tests::base64_round_trip"], IGNORED),
                "cargo test --locked --test integration": (["coordinator_runs_workers_through_mcp", "real_coordinator"], ["real_coordinator"]),
                "cargo test --locked --test devices": (["worker_runs_on_another_computer"], []),
                HEADLESS: (SHARED + OWN, IGNORED)}

    @staticmethod
    def says(ran, ignored=0, filtered=0, word="ok"):
        return (f"running {len(ran) + ignored} tests\n" + "".join(f"test {t} ... ok\n" for t in ran) +
                f"\ntest result: {word}. {len(ran)} passed; 0 failed; {ignored} ignored; 0 measured; {filtered} filtered out; finished in 1.0s\n")

    def checks(self, said=None, compiled=None, written=2):
        """Run the Rust check and then the headless one against a stand-in for cargo. `said`: what a program
        printed, or an exception, when not what its compiled tests would print. `compiled`: other lists than
        PROGRAMS. `written`: how many headless-only tests the source has. Returns (each check's answer, commands)."""
        said, compiled, commands, answers = said or {}, {**self.PROGRAMS, **(compiled or {})}, [], {}

        def run(name, command, cwd=None, env=None, timeout=None):
            record = command[command.index("--logfile") + 1] if "--logfile" in command else None
            commands.append(" ".join(c for c in command if c != record))
            program = commands[-1].split(" -- ")[0]
            if program not in compiled:
                answer = said.get(program, "")
            elif "--list" in command:
                answer = "".join(f"{t}: test\n" for t in compiled[program]["--ignored" in command]) + "\n3 tests, 0 benchmarks\n"
            else:
                listed, ignored = compiled[program]
                answer = said.get(program, self.says([t for t in listed if t not in ignored], len(ignored)))
            if isinstance(answer, Exception):
                raise answer
            if record:  # libtest's own record of the run
                Path(record).write_text("".join(f"ok {t}\n" for t in re.findall(r"^test (\S+) \.\.\. ok$", answer, re.M)) +
                                        "ignored: needs an account x::real\n")
            return answer
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        with mock.patch.multiple(proof, run=run, headless_only=lambda: written, OUT=Path(folder.name)):
            for name in ("rust", "offline"):
                try:
                    answers[name] = proof.STEPS[name][0](name)
                except proof.Failed as e:
                    answers[name] = e
        return answers, commands

    def test_both_builds_run_every_test_with_no_filter(self):
        answers, commands = self.checks()
        self.assertEqual(answers, {"rust": "5 tests passed, 2 skipped", "offline": "4 tests passed, 1 skipped"})
        runs = [c for c in commands if "--list" not in c]
        asked = " -- --logfile"  # where libtest records what it ran
        self.assertEqual(runs, [*(p + asked for p in list(self.PROGRAMS)[:3]), self.CONTRACT, self.HEADLESS + asked])
        # Nothing after a program selects tests: the only options ever passed on are that record and the two listings.
        self.assertEqual({c.split(" -- ")[1] for c in commands if " -- " in c}, {"--logfile", "--list --format terse", "--list --format terse --ignored"})
        # And each program is listed as the same build that ran, after it ran.
        for program in self.PROGRAMS:
            at = commands.index(program + asked)
            self.assertEqual(commands[at + 1:at + 3], [f"{program} -- --list --format terse", f"{program} -- --list --format terse --ignored"])

    def test_the_headless_only_tests_are_counted_in_the_source(self):
        self.assertEqual(proof.tests_run(self.says(["a"], 2), proof.CARGO), (1, 2))
        self.assertEqual(proof.headless_only(), 9)

    def test_a_program_that_did_not_run_every_compiled_test_fails(self):
        cases = {
            # One compiled test is neither reported nor ignored, though the closing line says nothing was filtered.
            "not run: chats::tests::asks": self.says(["store::tests::opens", "commands::tests::base64_round_trip"], 1),
            # A test ran that the program does not list (another build's output, or a stale binary).
            "recorded 4 as passed": self.says(["store::tests::opens", "chats::tests::asks", "commands::tests::base64_round_trip", "x::y"], 1),
            # The counts and the names disagree: a line was lost.
            "reported 3 passed and 1 ignored, recorded 2": self.says(["store::tests::opens", "chats::tests::asks"], 1).replace("2 passed", "3 passed"),
            # An ignored test that the program does not list as ignored.
            "reported 3 passed and 2 ignored": self.says(["store::tests::opens", "chats::tests::asks", "commands::tests::base64_round_trip"], 2),
        }
        for why, output in cases.items():
            answers, _ = self.checks({self.LIB: output})
            self.assertIsInstance(answers["rust"], proof.Failed, why)
            self.assertIn(why, str(answers["rust"]))
        for output in (self.says(["store::tests::opens"], 0, filtered=3), self.says([], 4), self.says(["store::tests::opens"], word="FAILED"), ""):
            for program in list(self.PROGRAMS)[:3]:
                answers, _ = self.checks({program: output})
                self.assertIn(f"`{program}` ran no tests", str(answers["rust"]))
            answers, _ = self.checks({self.HEADLESS: output})
            self.assertIn("ran no tests", str(answers["offline"]))
            self.assertEqual(answers["rust"], "5 tests passed, 2 skipped")
        # A program whose list is empty or repeats a name can't vouch for what ran.
        for listed in ([], ["a::t", "a::t"]):
            answers, _ = self.checks({self.LIB: self.says(["a::t"])}, compiled={self.LIB: (listed, [])})
            self.assertIn("recorded 1 as passed", str(answers["rust"]))

    def test_what_tests_print_into_the_result_lines_changes_nothing(self):
        # Seen in a real run: `path=test a::b ... ["review"]ok`. The names come from libtest's record instead.
        output = self.says(["store::tests::opens", "chats::tests::asks", "commands::tests::base64_round_trip"], 1)
        answers, _ = self.checks()
        self.assertEqual(answers["rust"], "5 tests passed, 2 skipped")
        record = "ok store::tests::opens\nok chats::tests::asks\nok commands::tests::base64_round_trip\nignored: local timing only projects::real::real_web\n"

        def run(name, command, cwd=None, env=None, timeout=None):
            if "--logfile" in command:
                Path(command[-1]).write_text(record)
                return output.replace("test chats::tests::asks ... ok", 'ready=["review"] path=test chats::tests::asks ... ["review"]ok')
            return "".join(f"{t}: test\n" for t in self.PROGRAMS[self.LIB]["--ignored" in command])
        with tempfile.TemporaryDirectory() as folder, mock.patch.multiple(proof, run=run, OUT=Path(folder)):
            ran, skipped = proof.libtest("rust", self.LIB.split(), None)
        self.assertEqual((sorted(ran), skipped), (sorted(["store::tests::opens", "chats::tests::asks", "commands::tests::base64_round_trip"]), 1))
        # No record at all is no evidence of what ran.
        with tempfile.TemporaryDirectory() as folder, mock.patch.multiple(proof, OUT=Path(folder), run=lambda n, c, *a, **k: output if "--logfile" in c else run(n, c)):
            with self.assertRaisesRegex(proof.Failed, "recorded 0 as passed"):
                proof.libtest("rust", self.LIB.split(), None)

    def test_a_missing_headless_only_test_fails_although_nothing_was_filtered(self):
        # The generated crate lost one of its own tests: its list and its run agree, and "0 filtered out" is true.
        lost = (self.SHARED + self.OWN[:1], self.IGNORED)
        answers, _ = self.checks(compiled={self.HEADLESS: lost})
        self.assertEqual(str(answers["offline"]), "the headless build ran 1 of the 2 tests that only it has (orchestration_commands::)")
        # All of them gone, or the source no longer has any to count: never a pass.
        answers, _ = self.checks(compiled={self.HEADLESS: (self.SHARED, self.IGNORED)})
        self.assertIn("ran 0 of the 2", str(answers["offline"]))
        answers, _ = self.checks(compiled={self.HEADLESS: (self.SHARED, self.IGNORED)}, written=0)
        self.assertIn("ran 0 of the 0", str(answers["offline"]))
        # One more than the source has is as wrong as one fewer.
        answers, _ = self.checks(written=1)
        self.assertIn("ran 2 of the 1", str(answers["offline"]))
        # The shared tests alone would have been a pass before, with the right counts.
        self.assertEqual(self.checks()[0]["offline"], "4 tests passed, 1 skipped")

    def test_tests_that_passed_in_the_apps_build_still_run_headless(self):
        # A new test in both builds, or an old one whose helper now reaches a Tauri stand-in, has the same name
        # in the Rust check as any other. What passed there must not decide what runs headless.
        answers, commands = self.checks()
        self.assertIn(self.HEADLESS + " -- --logfile", commands)
        new = (self.SHARED + ["store::tests::new"] + self.OWN, self.IGNORED)
        answers, _ = self.checks(compiled={self.HEADLESS: new})
        self.assertEqual(answers["offline"], "5 tests passed, 1 skipped")

    def test_a_failed_rust_check_does_not_shorten_the_headless_one(self):
        answers, commands = self.checks({self.LIB: proof.Failed("exit code 101")})
        self.assertEqual(str(answers["rust"]), "exit code 101")
        # The Rust check stops at its first failing program; the headless check is its own run.
        self.assertEqual([c for c in commands if "--list" not in c], [self.LIB + " -- --logfile", self.CONTRACT, self.HEADLESS + " -- --logfile"])
        self.assertEqual(answers["offline"], "4 tests passed, 1 skipped")

    def test_a_broken_queue_contract_or_headless_build_fails_before_any_count(self):
        answers, commands = self.checks({self.CONTRACT: proof.Failed("exit code 1")})
        self.assertEqual(str(answers["offline"]), "exit code 1")
        self.assertEqual(commands, [*commands[:9], self.CONTRACT])
        answers, _ = self.checks({self.HEADLESS: proof.Failed("exit code 101")})
        self.assertEqual(str(answers["offline"]), "exit code 101")


# The script as it is, with one check that waits for a file and then passes or fails as the file says.
STAND_IN = """
def only(name):
    go = ROOT / "src-tauri/target/go"
    while not go.exists():
        time.sleep(0.02)
    if go.read_text() != "pass":
        raise Failed("it broke")
    return "it works"
STEPS, COLUMNS, AFTER, HEARTBEAT = {"only": (only, "Only check")}, [["only"]], [], 0.1
missing = lambda: json.loads(os.environ.get("LACKS", "[]"))
environment = lambda: "a stand-in"
root_access = lambda: None if os.environ.get("NO_ROOT") else []
"""


class Running(unittest.TestCase):
    """The run outlives the command that started it, and its result can be read afterwards."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / "repo"
        source = Path(proof.__file__).read_text()
        for path, text in ((".gitignore", "target\n"), ("scripts/proof.py", source.replace('\nif __name__ ==', STAND_IN + '\nif __name__ ==')),
                           ("src-tauri/keep", ""), ("bin/npm", '#!/bin/sh\n[ -z "$NPM_SAYS" ] && exit 0\necho "npm error code $NPM_SAYS"\nexit 1\n')):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)
        (self.root / "bin/npm").chmod(0o755)
        # These tests also run inside the image, and as somebody who can't be root.
        outside = {k: v for k, v in os.environ.items() if k != "COUNCIL_PROOF_IMAGE"}
        self.env = {**outside, "HOME": folder.name, "COUNCIL_PROOF_CLOUD": "1", "PATH": f"{self.root / 'bin'}:{os.environ['PATH']}"}
        self.git("init", "-q")
        self.commit("one")
        self.go = self.root / "src-tauri/target/go"

    def git(self, *args):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, name):
        (self.root / "src-tauri/keep").write_text(name)
        self.git("add", ".")
        self.git("commit", "-qm", name)

    def command(self, *args):
        return [sys.executable, "-B", "scripts/proof.py", *(args or ("--base", self.git("rev-parse", "HEAD")))]

    def ask(self, *args, **env):
        return subprocess.run(self.command(*args), cwd=self.root, env={**self.env, **env}, capture_output=True, text=True, timeout=60)

    def begin(self):
        """Start a run in its own process group and return once its check is running."""
        child = subprocess.Popen(self.command(), cwd=self.root, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
        self.addCleanup(child.stdout.close)
        for line in child.stdout:
            if line.startswith("...   only"):
                return child
        self.fail("the check never started")

    def cut(self, child):
        os.killpg(child.pid, signal.SIGKILL)
        child.wait()

    def test_a_lost_connection_loses_neither_the_run_nor_its_result(self):
        self.cut(self.begin())
        self.go.write_text("pass")
        got = self.ask("--result")
        self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
        self.assertIn("Council proof: PASS", got.stdout)
        # Still there for whoever asks later.
        self.assertIn("Council proof: PASS", self.ask("--result").stdout)

    def test_asking_again_follows_the_same_run(self):
        first = self.begin()
        second = subprocess.Popen(self.command(), cwd=self.root, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.addCleanup(second.stdout.close)
        for line in second.stdout:
            if "already running" in line:
                break
        self.go.write_text("fail")
        self.assertEqual((first.wait(30), second.wait(30)), (1, 1))
        runs = (self.root / "src-tauri/target/proof-runs.jsonl").read_text().split("\n")
        self.assertEqual(len({json.loads(line)["run"] for line in runs if line}), 1)

    def test_a_second_run_says_how_the_first_went(self):
        self.go.parent.mkdir(parents=True)
        self.go.write_text("fail")
        self.assertEqual(self.ask().returncode, 1)
        self.go.write_text("pass")
        got = self.ask()
        self.assertEqual(got.returncode, 0)
        self.assertIn("Run 2 of this commit in this container.** Earlier: FAIL (only).", got.stdout)

    def test_a_run_that_was_killed_is_no_verdict(self):
        child = self.begin()
        lock = os.stat(self.root / "src-tauri/target/proof.lock").st_ino
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                if int(pid) != child.pid and b"--run" in Path(f"/proc/{pid}/cmdline").read_bytes() \
                        and any(os.stat(f).st_ino == lock for f in Path(f"/proc/{pid}/fd").iterdir()):
                    os.kill(int(pid), signal.SIGKILL)
            except OSError:
                pass
        self.assertEqual(child.wait(30), 2)
        got = self.ask("--result")
        self.assertEqual(got.returncode, 2)
        self.assertIn("ended without a result", got.stderr)
        # The next run says so, also when the record's last line was cut off.
        with open(self.root / "src-tauri/target/proof-runs.jsonl", "a") as runs:
            runs.write('{"run": "x", "comm')
        self.go.write_text("pass")
        got = self.ask()
        self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
        self.assertIn("Run 2 of this commit in this container.** Earlier: cut off.", got.stdout)

    def test_a_commit_that_cant_be_installed_failed_and_an_unreachable_registry_says_nothing(self):
        got = self.ask(NPM_SAYS="EUSAGE")
        self.assertEqual(got.returncode, 1, got.stdout + got.stderr)
        self.assertIn("| Locked npm packages | **FAIL**", got.stdout)
        self.assertEqual(self.ask(NPM_SAYS="ENOTFOUND").returncode, 2)

    def test_a_defect_in_the_script_is_not_a_failed_check(self):
        got = self.ask("--check", LACKS="not json")
        self.assertEqual(got.returncode, 2)
        self.assertIn("The proof script itself failed", got.stderr)

    def test_a_base_that_isnt_here_is_named(self):
        got = self.ask("--base", "1" * 40)
        self.assertEqual(got.returncode, 2)
        self.assertIn("doesn't have the commit 1111", got.stderr)

    def test_a_result_is_only_for_its_own_commit(self):
        self.go.parent.mkdir(parents=True)
        self.go.write_text("pass")
        self.assertEqual(self.ask().returncode, 0)
        self.commit("two")
        self.assertEqual(self.ask("--result").returncode, 2)

    def test_missing_tools_are_no_failure_of_the_commit(self):
        for args in ((), ("--check",)):
            got = self.ask(*args, LACKS='["cargo"]')
            self.assertEqual(got.returncode, 2)
            self.assertIn("NOT RUN", got.stderr)
            self.assertIn("- cargo", got.stderr)
        self.assertFalse((self.root / "src-tauri/target/proof").exists(), "nothing started")
        self.assertEqual(self.ask("--result").returncode, 2)


# Runs the script itself instead of a container, and writes down how it was called.
DOCKER = """#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/../target/docker-calls"
case "$1" in
  version) [ -z "$NO_DOCKER" ] ;;
  image) while [ $# -gt 1 ]; do shift; done
         [ -e "$here/../target/$1" ] ;;
  build) echo "config $BUILDX_CONFIG $DOCKER_CONFIG" >> "$here/../target/docker-calls"
         case "$NO_BUILD $*" in
           1*|"direct build -t "*)
             echo "#5 2.1 Get:1 something"
             echo "#5 25.2 Err:1 http://unreachable.example noble InRelease"
             echo "#5 25.2 E: Failed to fetch http://unreachable.example"
             echo "ERROR: failed to solve"
             exit 1 ;;
         esac
         while [ "$1" != -t ]; do shift; done
         cat > "$here/../target/$2" ;;
  run) case "$*" in *" stat "*) [ -z "$NO_STAT" ] && echo 0:0; exit ;;
         "run --rm --user "*" curl "*) [ -z "$NO_DIRECT" ]; exit ;; *" curl "*) exit ;; *"${DIES:-no such call}"*) exit 137 ;; esac
       while [ "$1" != python3 ]; do shift; done
       export COUNCIL_PROOF_IMAGE=1 LACKS="$INNER_LACKS"
       exec "$@" ;;
esac
"""


class InDocker(Running):
    """The same promises where nobody can be root and the checks run in the image."""

    def setUp(self):
        super().setUp()
        for name, text in (("docker", DOCKER), ("cargo", "#!/bin/sh\necho cargo 9\n")):
            (self.root / "bin" / name).write_text(text)
            (self.root / "bin" / name).chmod(0o755)
        (self.root / "target").mkdir()
        self.commit("docker")
        self.env |= {"NO_ROOT": "1", "LACKS": '["WebKitGTK"]', "INNER_LACKS": "[]"}

    def calls(self, verb):
        return [c for c in (self.root / "target/docker-calls").read_text().splitlines() if c.startswith(verb + " ")]

    def test_the_run_goes_through_the_image_and_builds_it_once(self):
        self.go.parent.mkdir(parents=True)
        self.go.write_text("pass")
        for _ in range(2):
            got = self.ask()
            self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
        self.assertIn(self.git("rev-parse", "HEAD"), got.stdout)
        self.assertEqual(len(self.calls("build")), 1)
        self.assertEqual(len([c for c in self.calls("run") if "--run" in c]), 2)
        self.assertEqual([f.read_text() for f in (self.root / "target").glob("council-proof:*")], [proof.IMAGE])

    def test_the_machines_proxy_is_only_used_when_a_direct_connection_fails(self):
        proxy = {"HTTPS_PROXY": "http://someone:se/cr@et@127.0.0.1:9", "https_proxy": "", "http_proxy": "", "HTTP_PROXY": "", "no_proxy": "", "NO_PROXY": ""}
        self.assertEqual(self.ask("--setup", **proxy).returncode, 0)
        self.assertNotIn("HTTPS_PROXY", self.calls("build")[-1] + self.calls("run")[-1])

        for image in (self.root / "target").glob("council-proof:*"):
            image.unlink()
        got = self.ask("--setup", **proxy, NO_BUILD="direct", NO_DIRECT="1")
        self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
        self.assertIn("--network host", self.calls("build")[-1])
        self.assertIn("--build-arg HTTPS_PROXY", self.calls("build")[-1])
        self.assertIn("--network host -e HTTPS_PROXY", self.calls("run")[-1])

        # A proxy with a name: the container is told its address.
        named = {**proxy, "HTTPS_PROXY": "http://someone:secret@0.0.0.7:8080"}
        self.assertEqual(self.ask("--check", **named, NO_DIRECT="1").returncode, 0)
        self.assertIn("--add-host 0.0.0.7:0.0.0.7 -e HTTPS_PROXY", self.calls("run")[-1])
        self.assertNotIn("--network host", self.calls("run")[-1])

        for image in (self.root / "target").glob("council-proof:*"):
            image.unlink()
        got = self.ask("--setup", **proxy, NO_BUILD="1")
        self.assertIn("Connecting directly:\n  Err:1 http://unreachable.example", got.stderr)
        self.assertIn("Connecting through this machine's proxy (http://127.0.0.1:9):", got.stderr)
        for part in ("someone", "se/", "et@"):
            self.assertNotIn(part, got.stdout + got.stderr)

    def test_check_and_setup_answer_from_inside_the_image(self):
        for flag in ("--setup", "--check"):
            got = self.ask(flag)
            self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
            self.assertIn("This container can run the proof", got.stdout)
            self.assertIn(f"scripts/proof.py {flag}", self.calls("run")[-1])
            self.assertEqual(self.ask(flag, INNER_LACKS='["disk space"]').returncode, 2)

    def test_nothing_is_kept_in_the_home_folder_or_the_checkout(self):
        home = self.root / "target/home"
        home.mkdir()
        self.assertEqual(self.ask("--setup", HOME=str(home)).returncode, 0)
        self.assertEqual(list(home.iterdir()), [])
        self.assertEqual(self.calls("config"), ["config {0}/buildx {0}/docker".format(self.root.parent / ".council-proof")])
        self.assertIn(f"-e HOME={self.root.parent}/.council-proof/home", self.calls("run")[-1])
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_a_container_that_dies_says_nothing_about_the_commit(self):
        for flag in ("--setup", "--check"):
            self.assertEqual(self.ask(flag, DIES=flag).returncode, 2)
        self.assertEqual(self.ask(DIES="--run").returncode, 2)

    def test_a_run_that_cant_start_leaves_the_last_result_alone(self):
        self.go.parent.mkdir(parents=True)
        self.go.write_text("pass")
        self.assertEqual(self.ask().returncode, 0)
        # Whether --check could still run or not, `start` is what finds that the container can't.
        broken = "import proof, sys; proof.check = lambda build: True; sys.argv[1:] = ['--base', 'HEAD']; proof.main()"
        got = subprocess.run([sys.executable, "-B", "-c", broken], cwd=self.root, text=True, capture_output=True, timeout=60,
                             env={**self.env, "NO_STAT": "1", "PYTHONPATH": str(self.root / "scripts")})
        self.assertEqual(got.returncode, 2, got.stdout + got.stderr)
        self.assertIn("Docker can't run a container", got.stderr)
        got = self.ask("--result")
        self.assertEqual(got.returncode, 0, got.stdout + got.stderr)

    def test_an_image_that_cant_be_built_says_nothing_about_the_commit(self):
        for args in ((), ("--setup",)):
            got = self.ask(*args, NO_BUILD="1")
            self.assertEqual(got.returncode, 2)
            self.assertIn("E: Failed to fetch http://unreachable.example", got.stderr)
            self.assertNotIn("Get:1", got.stderr)
            self.assertIn("NOT RUN", got.stderr)

    def test_check_reports_a_missing_image_and_builds_nothing(self):
        got = self.ask("--check")
        self.assertEqual(got.returncode, 2)
        self.assertIn("Run scripts/proof.py --setup to build it", got.stderr)
        self.assertEqual(self.calls("build"), [])

    def test_missing_tools_are_no_failure_of_the_commit(self):
        for args in ((), ("--check",)):
            got = self.ask(*args, NO_DOCKER="1")
            self.assertEqual(got.returncode, 2)
            self.assertIn("- WebKitGTK", got.stderr)
            self.assertIn("Docker doesn't answer", got.stderr)
        self.assertIn("neither root, sudo nor a working Docker", self.ask("--setup", NO_DOCKER="1").stderr)


if __name__ == "__main__":
    unittest.main()
