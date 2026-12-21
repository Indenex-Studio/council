"""Tests for rust_cases. Offline; real cargo is used only on a generated crate with no
dependencies, and only when COUNCIL_PILOT_CARGO=1 (skipped otherwise).

    python3 -EsB -m unittest discover -s scripts/verification/council_pilot -p 'test_rust_cases.py' -v
"""
import contextlib
import io
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rust_cases as rc  # noqa: E402

OK = """
running 3 tests
test a::one ... ok
test a::two ... ok
test a::cli ... ignored
test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s
"""
FAILED = """
running 3 tests
test a::one ... ok
test council_pilot_injected::controlled_assertion_failure ... FAILED
test a::cli ... ignored
failures:
    council_pilot_injected::controlled_assertion_failure
test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s
error: test failed, to rerun pass `--lib`
"""
FAILED_AFTER_TWO = FAILED.replace("1 passed; 1 failed", "2 passed; 1 failed")
HISTORICAL_FAILED = ("test tests::negative_is_zero ... FAILED\n"
                     "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 2 filtered out\n")
OFFLINE = ("error: no matching package named `anyhow` found\nlocation searched: crates.io index\n"
           "note: offline mode (via `--frozen`) can sometimes cause surprising resolution failures\n")
SYSTEM_LIBRARY = ("error: failed to run custom build command for `glib-sys v0.19.0`\n"
                  "Package glib-2.0 was not found in the pkg-config search path.\n")
COMPILE = ("error[E0308]: mismatched types\n --> src/lib.rs:2:5\n"
           "error: could not compile `council` (lib test) due to 1 previous error\n")


class Classify(unittest.TestCase):
    def outcome(self, *args, **kwargs):
        result = rc.classify(*args, **kwargs)
        return result["outcome"], result["reason"]

    def test_pass_counts_and_names(self):
        result = rc.classify(0, OK)
        self.assertEqual(result["outcome"], rc.PASSED)
        self.assertEqual(result["counts"],
                         {"passed": 2, "failed": 0, "ignored": 1, "filtered_out": 0})
        self.assertEqual(result["passed_tests"], ["a::one", "a::two"])

    def test_detected_failure_names_the_test(self):
        result = rc.classify(101, FAILED)
        self.assertEqual(result["outcome"], rc.TEST_FAILURE)
        self.assertEqual(result["failed_tests"], [rc.INJECTED_TEST])
        self.assertEqual(result["counts"]["failed"], 1)

    def test_dependency_and_tool_failures_are_never_test_failures(self):
        self.assertEqual(self.outcome(101, OFFLINE),
                         (rc.ENVIRONMENT, "offline_dependency_unavailable"))
        self.assertEqual(self.outcome(101, SYSTEM_LIBRARY),
                         (rc.ENVIRONMENT, "system_library_missing"))
        self.assertEqual(self.outcome(101, "error: linker `cc` not found\n"),
                         (rc.ENVIRONMENT, "toolchain_unavailable"))
        self.assertEqual(self.outcome(101, "error: the lock file Cargo.lock needs to be updated "
                                           "but --frozen was passed to prevent this\n"),
                         (rc.ENVIRONMENT, "lockfile_out_of_date"))
        self.assertEqual(self.outcome(None, "", launch_error="FileNotFoundError"),
                         (rc.ENVIRONMENT, "tool_not_runnable"))

    def test_cargo_missing_behind_nice_or_ionice_is_a_tool_failure(self):
        for code, output in ((127, "nice: 'cargo': No such file or directory\n"),
                             (127, "ionice: failed to execute cargo: No such file or directory\n"),
                             (127, ""), (126, "nice: 'cargo': Permission denied\n"),
                             (1, "sh: 1: cargo: not found\n")):
            self.assertEqual(self.outcome(code, output), (rc.ENVIRONMENT, "tool_not_runnable"))
        self.assertEqual(rc.diagnostics("nice: 'cargo': No such file or directory\n"),
                         ["nice: 'cargo': No such file or directory"])

    def test_a_failing_test_wins_over_environment_words_in_its_output(self):
        noisy = FAILED + "note: offline mode\nfailed to download\n"
        self.assertEqual(self.outcome(101, noisy)[0], rc.TEST_FAILURE)

    def test_compile_error_is_its_own_outcome(self):
        self.assertEqual(self.outcome(101, COMPILE), (rc.BUILD_FAILURE, "compile_error"))

    def test_unclear_runs_are_indeterminate_not_passed(self):
        self.assertEqual(self.outcome(0, "Finished\n"),
                         (rc.INDETERMINATE, "exit_zero_without_clean_result"))
        self.assertEqual(self.outcome(0, FAILED)[0], rc.INDETERMINATE)
        self.assertEqual(self.outcome(-9, OK, timed_out=True), (rc.INDETERMINATE, "timed_out"))
        self.assertEqual(self.outcome(101, "running 3 tests\ntest a::one ... ok\n"),
                         (rc.INDETERMINATE, "test_binary_ended_without_result"))
        self.assertEqual(self.outcome(1, "something else\n"),
                         (rc.INDETERMINATE, "unrecognized_failure"))

    def test_result_lines_are_summed(self):
        self.assertEqual(rc.classify(0, OK + OK)["counts"]["passed"], 4)


class Command(unittest.TestCase):
    def test_argv_is_fixed_offline_single_job_and_low_priority(self):
        argv = rc.cargo_argv(which=lambda name: "/usr/bin/" + name)
        self.assertEqual(argv, ["nice", "-n", "19", "ionice", "-c", "3", "cargo", "test", "--lib",
                                "--frozen", "--offline", "-j", "1"])
        self.assertEqual(rc.cargo_argv(which=lambda name: None), list(rc.CARGO_TEST))
        self.assertTrue(all(isinstance(part, str) for part in argv))

    def test_ignored_tests_cannot_be_requested(self):
        for bad in ("--ignored", "--include-ignored", "a b", "x; rm", "", None):
            if bad:
                with self.assertRaises(ValueError):
                    rc.cargo_argv(bad)
        argv = rc.cargo_argv("tests::negative_is_zero", which=lambda name: None)
        self.assertEqual(argv[-3:], ["--", "--exact", "tests::negative_is_zero"])
        self.assertNotIn("--ignored", " ".join(argv))

    def test_env_is_an_allowlist(self):
        env = rc.cargo_env("/t", {"PATH": "/bin", "HTTPS_PROXY": "http://p", "GH_TOKEN": "x",
                                  "ANTHROPIC_API_KEY": "x", "CARGO_REGISTRY_TOKEN": "x"})
        self.assertEqual(set(env), {"PATH", "CARGO_TARGET_DIR", *rc.ENV_FIXED})
        self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
        self.assertEqual(env["CARGO_BUILD_JOBS"], "1")

    def test_missing_tool_is_reported_not_raised(self):
        code, output, timed_out, error = rc.run(["council-pilot-no-such-tool"], ".")
        self.assertEqual((code, output, timed_out, error), (None, "", False, "FileNotFoundError"))

    def test_timeout_kills_the_run(self):
        code, _, timed_out, error = rc.run([sys.executable, "-c", "import time; time.sleep(30)"],
                                           ".", timeout=0.2)
        self.assertTrue(timed_out)
        self.assertIsNone(error)
        self.assertNotEqual(code, 0)


class Probe(unittest.TestCase):
    def test_wrappers_report_a_missing_cargo_as_a_tool_failure(self):
        # The real thing: nice (and ionice) asked to start a cargo that is not there.
        if not shutil.which("nice"):
            self.skipTest("nice is needed")
        with tempfile.TemporaryDirectory() as empty:
            os.symlink(shutil.which("nice"), Path(empty) / "nice")
            if shutil.which("ionice"):
                os.symlink(shutil.which("ionice"), Path(empty) / "ionice")
            code, output, timed_out, error = rc.run(rc.cargo_argv(), empty, {"PATH": empty})
        result = rc.classify(code, output, timed_out, error)
        self.assertEqual((result["outcome"], result["reason"]),
                         (rc.ENVIRONMENT, "tool_not_runnable"), (code, output))

    def test_version_probes_use_the_restricted_environment(self):
        seen = []
        real = rc.run

        def spy(argv, cwd, env=None, timeout=None):
            if argv[-1] == "--version":
                seen.append((argv[0], env))
                return 0, argv[0] + " 0.0.0\n", False, None
            return real(argv, cwd, env, timeout)
        rc.run = spy
        self.addCleanup(setattr, rc, "run", real)
        root = Path(tempfile.mkdtemp(prefix="council-pilot-test-")).resolve()
        self.addCleanup(shutil.rmtree, root, True)
        (root / "scratch").mkdir()
        plan = rc.Plan("none", root / "absent-repo", "0" * 40, ".", "src/lib.rs")
        report = rc.observe(plan, root / "scratch",
                            {"PATH": "/nowhere", "HTTPS_PROXY": "http://p", "GH_TOKEN": "x"})
        self.assertEqual(report["status"], "blocked")
        self.assertEqual([tool for tool, _ in seen], ["cargo", "rustc"])
        for _, env in seen:
            self.assertEqual(set(env), {"PATH", "CARGO_TARGET_DIR", *rc.ENV_FIXED})
            self.assertEqual(env["RUSTUP_AUTO_INSTALL"], "0")
            self.assertEqual(env["CARGO_NET_OFFLINE"], "true")


class MissingDependencyProbe(unittest.TestCase):
    GOOD = {"outcome": rc.ENVIRONMENT, "reason": "offline_dependency_unavailable",
            "exit_code": 101,
            "diagnostics": [f"error: no matching package named `{rc.ABSENT_CRATE}` found"]}

    def test_only_the_offline_refusal_of_the_absent_crate_counts(self):
        self.assertTrue(rc.missing_dependency_detected(self.GOOD))
        for change in ({"reason": "tool_not_runnable", "exit_code": None,
                        "diagnostics": [rc.MISSING_CARGO]},
                       {"reason": "tool_not_runnable", "exit_code": 127, "diagnostics": []},
                       {"reason": "system_library_missing"},
                       {"reason": "toolchain_unavailable"},
                       {"reason": "lockfile_out_of_date"},
                       {"diagnostics": ["error: no matching package named `anyhow` found"]},
                       {"outcome": rc.BLOCKED, "reason": "setup_failed"},
                       {"outcome": rc.TEST_FAILURE}, {"outcome": rc.INDETERMINATE},
                       {"exit_code": 0}):
            self.assertFalse(rc.missing_dependency_detected(dict(self.GOOD, **change)), change)
        self.assertFalse(rc.missing_dependency_detected({}))

    @unittest.skipUnless(shutil.which("git"), "git is needed")
    def test_a_launch_failure_in_the_probe_makes_the_fixture_unexpected(self):
        # Every earlier case behaves; only the final cargo run cannot start.
        scratch = Path(tempfile.mkdtemp(prefix="council-pilot-test-")).resolve()
        self.addCleanup(shutil.rmtree, scratch, True)
        real = rc.Session.case

        def case(session, name, commit, prepare=None, test_filter=None):
            canned = {"reference": (0, OK), "injected": (101, FAILED_AFTER_TWO),
                      "historical": (101, HISTORICAL_FAILED)}
            code, output = canned.get(name, (None, ""))
            result = rc.classify(code, output, launch_error=None if name in canned else "OSError")
            record = dict(result, case=name, commit=commit, diagnostics=rc.diagnostics(output))
            record["_passed_tests"] = record.pop("passed_tests") + ["tests::negative_is_zero"]
            session.cases.append(record)
            checkout = session.scratch / name
            if name == "reference":
                rc.isolated_checkout(session.plan.repo, commit, checkout)
            return record, checkout
        rc.Session.case = case
        self.addCleanup(setattr, rc.Session, "case", real)
        report = rc.observe_fixture(scratch, {"PATH": os.environ["PATH"]})
        cases = {item["case"]: item for item in report["cases"]}
        self.assertTrue(cases["injected"]["detected"])
        self.assertTrue(cases["historical"]["detected"])
        self.assertEqual(cases["missing_dependency"]["reason"], "tool_not_runnable")
        self.assertFalse(cases["missing_dependency"]["detected"])
        self.assertEqual(report["status"], "unexpected")
        self.assertEqual(rc.EXIT[report["status"]], 1)


class Text(unittest.TestCase):
    def test_sanitize_removes_machine_paths_everywhere(self):
        value = {"a": ["/tmp/x/s/ref/src", "/home/u/.cargo"], "b": {"c": "at /tmp/x/s"}, "n": 3}
        clean = rc.sanitize(value, [("/tmp/x/s", "<scratch>"), ("/home/u", "<home>"), ("", "!")])
        self.assertEqual(clean, {"a": ["<scratch>/ref/src", "<home>/.cargo"],
                                 "b": {"c": "at <scratch>"}, "n": 3})

    def test_diagnostics_are_short_and_relevant(self):
        lines = rc.diagnostics(OFFLINE + "Compiling x\n" + "error: y\n" * 20, limit=3)
        self.assertEqual(lines, ["error: no matching package named `anyhow` found",
                                 "note: offline mode (via `--frozen`) can sometimes cause "
                                 "surprising resolution failures", "error: y"])

    def test_splice_takes_old_production_and_new_tests(self):
        spliced = rc.splice_regression(rc.FIXTURE_V1, rc.FIXTURE_V2)
        self.assertIn("value.min(100)", spliced)
        self.assertNotIn("clamp(0, 100)", spliced)
        self.assertIn("negative_is_zero", spliced)
        self.assertIsNone(rc.splice_regression("fn a() {}\n", rc.FIXTURE_V2))
        self.assertIsNone(rc.splice_regression(rc.FIXTURE_V2, rc.FIXTURE_V2))

    def test_injection_is_test_only(self):
        self.assertIn("#[cfg(test)]", rc.INJECTED_SOURCE)
        self.assertTrue(rc.INJECTED_TEST.startswith(rc.INJECTED_MODULE + "::"))

    def test_usage_errors(self):
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(rc.main([]), 64)
            self.assertEqual(rc.main(["council", "--commit", "main"]), 64)


@unittest.skipUnless(shutil.which("git"), "git is needed")
class Checkout(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="council-pilot-test-")).resolve()
        self.addCleanup(shutil.rmtree, self.root, True)
        self.commit, self.historical = rc.write_fixture(self.root / "repo")

    def test_reference_stays_clean_and_the_source_is_untouched(self):
        before = rc.git(["status", "--porcelain", "--untracked-files=all"], self.root / "repo")
        reference, candidate = self.root / "reference", self.root / "candidate"
        rc.isolated_checkout(self.root / "repo", self.commit, reference)
        rc.isolated_checkout(self.root / "repo", self.commit, candidate)
        rc.inject_failure(candidate, "src/lib.rs")
        with self.assertRaises(RuntimeError):
            rc.inject_failure(candidate, "src/lib.rs")
        self.assertEqual(rc.clean_state(reference, self.commit)["worktree_clean"], True)
        self.assertEqual(rc.clean_state(reference, self.commit)["head_matches"], True)
        self.assertEqual(rc.clean_state(candidate, self.commit)["worktree_clean"], False)
        self.assertNotIn(rc.INJECTED_MODULE, (reference / "src/lib.rs").read_text())
        self.assertEqual(
            rc.git(["status", "--porcelain", "--untracked-files=all"], self.root / "repo"), before)
        self.assertEqual(rc.git(["worktree", "list"], self.root / "repo").count("\n"), 0)

    def test_caller_git_variables_cannot_redirect_git_at_the_source(self):
        env = rc.git_env({"PATH": "/bin", "GIT_DIR": "/x/.git", "GIT_WORK_TREE": "/x",
                          "GIT_INDEX_FILE": "/x/i", "GIT_OBJECT_DIRECTORY": "/x/o",
                          "GIT_CONFIG_GLOBAL": "/x/c", "GIT_CEILING_DIRECTORIES": "/"})
        self.assertEqual(env, {"PATH": "/bin", "GIT_TERMINAL_PROMPT": "0",
                               "GIT_OPTIONAL_LOCKS": "0"})
        # The caller's shell points git at the source repository, as inside a hook.
        repo = self.root / "repo"
        parent = rc.git(["rev-parse", "HEAD^"], repo)
        snapshot = lambda: (rc.git(["rev-parse", "HEAD"], repo),
                            rc.git(["symbolic-ref", "HEAD"], repo),
                            rc.git(["status", "--porcelain", "--untracked-files=all"], repo),
                            (repo / "src/lib.rs").read_text(),
                            sorted(p.name for p in repo.iterdir()))
        before = snapshot()
        hostile = {"GIT_DIR": str(repo / ".git"), "GIT_WORK_TREE": str(repo),
                   "GIT_INDEX_FILE": str(repo / ".git" / "index")}
        saved = {name: os.environ.get(name) for name in hostile}
        os.environ.update(hostile)
        try:
            # An older commit, so a misdirected checkout would visibly move the source.
            checkout = self.root / "isolated"
            head = rc.isolated_checkout(repo, parent, checkout)
            rc.inject_failure(checkout, "src/lib.rs")
            state = rc.clean_state(checkout, parent)
            plan = rc.Plan("fixture", repo, self.commit, ".", "src/lib.rs", self.historical)
            (self.root / "scratch").mkdir()
            (self.root / "none").mkdir()
            report = rc.observe(plan, self.root / "scratch", {"PATH": str(self.root / "none")})
        finally:
            for name, value in saved.items():
                if value is None:
                    os.environ.pop(name, None)
                else:
                    os.environ[name] = value
        self.assertEqual(head, parent)
        self.assertTrue((checkout / ".git").is_dir())
        self.assertEqual(state["worktree_clean"], False)   # the injection, seen in the clone
        self.assertEqual(report["reference_clean_after"]["head_matches"], True)
        self.assertEqual(report["reference_clean_after"]["worktree_clean"], True)
        self.assertEqual(snapshot(), before)

    def test_historical_replay_edits_only_the_disposable_copy(self):
        plan = rc.Plan("fixture", self.root / "repo", self.commit, ".", "src/lib.rs",
                       self.historical)
        checkout = self.root / "historical"
        rc.isolated_checkout(plan.repo, self.historical.fix, checkout)
        self.assertIsNone(rc.regress(plan, self.historical)(checkout))
        self.assertIn("value.min(100)", (checkout / "src/lib.rs").read_text())
        missing = rc.Historical("0" * 40, "src/lib.rs", "tests::x", "")
        self.assertEqual(rc.regress(plan, missing)(checkout), "history_unavailable")

    def test_a_blocked_reference_blocks_the_other_cases(self):
        # nice and ionice are on the run's PATH, cargo is not: a tool failure, never a test
        # failure and never indeterminate.
        tools = self.root / "tools"
        tools.mkdir()
        for name in ("nice", "ionice"):
            if shutil.which(name):
                os.symlink(shutil.which(name), tools / name)
        environ = {"PATH": str(tools), "HOME": str(self.root)}
        plan = rc.Plan("fixture", self.root / "repo", self.commit, ".", "src/lib.rs",
                       self.historical)
        scratch = self.root / "scratch"
        scratch.mkdir()
        report = rc.observe(plan, scratch, environ)
        cases = {case["case"]: case for case in report["cases"]}
        self.assertEqual(report["status"], "blocked")
        self.assertEqual(cases["reference"]["outcome"], rc.ENVIRONMENT)
        self.assertEqual(cases["reference"]["reason"], "tool_not_runnable")
        self.assertEqual(cases["reference"]["diagnostics"], [rc.MISSING_CARGO])
        self.assertEqual(rc.EXIT[report["status"]], 2)
        self.assertEqual(report["toolchain"], {"cargo": "unavailable", "rustc": "unavailable"})
        self.assertEqual(cases["injected"],
                         {"case": "injected", "outcome": rc.BLOCKED,
                          "reason": "reference_dependency_or_tool_failure"})
        self.assertEqual(cases["historical"]["outcome"], rc.BLOCKED)
        self.assertNotIn(str(self.root), json.dumps(report))


@unittest.skipUnless(os.environ.get("COUNCIL_PILOT_CARGO") == "1" and shutil.which("cargo"),
                     "set COUNCIL_PILOT_CARGO=1 to run cargo on the generated fixture crate")
class RealCargoFixture(unittest.TestCase):
    def test_fixture_separates_pass_failure_and_missing_dependency(self):
        scratch = Path(tempfile.mkdtemp(prefix="council-pilot-test-")).resolve()
        self.addCleanup(shutil.rmtree, scratch, True)
        report = rc.observe_fixture(scratch)
        cases = {case["case"]: case for case in report["cases"]}
        self.assertEqual(report["status"], "expected", report)
        self.assertEqual(cases["reference"]["counts"],
                         {"passed": 2, "failed": 0, "ignored": 1, "filtered_out": 0})
        self.assertEqual(cases["injected"]["failed_tests"], [rc.INJECTED_TEST])
        self.assertEqual(cases["historical"]["failed_tests"], ["tests::negative_is_zero"])
        self.assertTrue(cases["historical"]["reference_passes_regression_test"])
        self.assertEqual(cases["missing_dependency"]["outcome"], rc.ENVIRONMENT)
        self.assertTrue(report["reference_clean_after"]["worktree_clean"])
        self.assertNotIn(str(scratch), json.dumps(report))
        self.assertGreater(report["wall_seconds_including_setup"], 0)


if __name__ == "__main__":
    unittest.main()
