"""Offline tests for the pilot driver, on a tiny throwaway git repository.

The sibling modules written here are test doubles with real logic; the driver's
real checks (git, subprocesses, exit codes) run for real.
"""
import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import run  # noqa: E402

PY = sys.executable
PASSING = "import unittest\n\n\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n"
FAILING = "import unittest\n\n\nclass P(unittest.TestCase):\n    def test_no(self):\n        self.fail('deliberate')\n"


def recipe(folder, tool=PY):
    return {"dir": "", "timeout_s": 60, "needs": [], "tools": {"python": [tool, "--version"]},
            "pass_evidence": r"^OK\b", "fail_evidence": r"^FAILED \(",
            "inconclusive_evidence": run.RECIPES["environment"]["inconclusive_evidence"],
            "argv": [tool, "-EsB", "-m", "unittest", "discover", "-s", folder, "-p", "test_*.py"]}


TABLE = {"alpha": recipe("a"), "beta": recipe("b")}
FAILURES = {"alpha": ("a/test_probe.py", "create", FAILING, "deliberate"),
            "beta": ("b/test_b.py", "append", "\n\nclass P(unittest.TestCase):\n    def test_no(self):\n        self.fail('deliberate')\n", "deliberate")}
UNRELATED = ("docs/probe.md", "create", "probe\n")
RELEVANT = {"alpha": ("a/test_a.py", "append", "\n# harmless\n"), "beta": ("b/extra.py", "create", "X = 1\n")}

INPUTS = """
def affected(paths):
    out = set()
    for p in paths:
        if p.startswith("a/"):
            out.add("alpha")
        elif p.startswith("b/"):
            out.add("beta")
        elif not p.startswith("docs/"):
            return {"alpha", "beta"}
    return out
"""
EVIDENCE = """
KEYS = ("recipe", "revision", "tree", "toolchain", "environment", "command", "policy", "producer", "reviewer", "run_id")
def reusable(expected, record, now_ms):
    if not isinstance(record, dict) or record.get("status") != "pass":
        return False
    if any(expected.get(k) is None or record.get(k) != expected[k] for k in KEYS):
        return False
    if not expected["producer"] or expected["producer"] == expected["reviewer"]:
        return False
    return record["completed_ms"] <= now_ms < record["expires_ms"]
"""
COMPARISON = """
def assess(rows):
    return {"status": "assessed", "rows": len(rows), "keys": sorted({k for r in rows for k in r})}
"""
GOOD = {"inputs": INPUTS, "evidence": EVIDENCE, "comparison": COMPARISON}


class PilotCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        cls.root = Path(cls.tmp.name)
        cls.repo = cls.root / "repo"
        for path, text in (("a/test_a.py", PASSING), ("b/test_b.py", PASSING), ("docs/readme.md", "hi\n"),
                           ("evidence.json", '{"status": "pass"}\n')):
            (cls.repo / path).parent.mkdir(parents=True, exist_ok=True)
            (cls.repo / path).write_text(text)
        env = {"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
               "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t",
               "GIT_COMMITTER_EMAIL": "t@invalid"}
        for args in (["init", "-q"], ["add", "-A"], ["commit", "-q", "-m", "base"]):
            subprocess.run(["git", "-C", str(cls.repo), *args], env=env, check=True, capture_output=True)
        cls.sha = subprocess.run(["git", "-C", str(cls.repo), "rev-parse", "HEAD"], env=env, check=True,
                                 capture_output=True, text=True).stdout.strip()
        cls.count = 0

    def pilot(self, modules=GOOD, **kw):
        type(self).count += 1
        folder = self.root / f"case{self.count}"
        mods = folder / "modules"
        mods.mkdir(parents=True)
        for name, text in (modules or {}).items():
            (mods / f"{name}.py").write_text(text)
        # Stands in for a trusted host's identity source. The command line has no such thing.
        names = (kw.pop("producer", "host-known-worker"), kw.pop("reviewer", "host-assigned-reviewer"))
        kw.setdefault("host_identity_source", lambda: names)
        kw.setdefault("table", TABLE)
        return run.Pilot(self.repo, kw.pop("revision", self.sha), folder / "work", failures=FAILURES,
                         unrelated=UNRELATED, relevant=RELEVANT, modules_dir=mods, **kw)

    def rows(self, report, case, recipe=None):
        return [r for r, d in zip(report["rows"], report["details"])
                if d["phase"] == case and recipe in (None, r["recipe"])]


class FullRun(PilotCase):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.report = cls.pilot(cls("test_rows_have_exactly_the_agreed_fields")).run()

    def test_rows_have_exactly_the_agreed_fields(self):
        self.assertEqual(len(self.report["rows"]), 20)
        self.assertEqual(len(self.report["details"]), 20)
        for row in self.report["rows"]:
            self.assertEqual(tuple(row), run.ROW_KEYS)
            self.assertIn(row["baseline_status"], ("pass", "fail", "unknown"))
            self.assertIs(type(row["baseline_ms"]), int)
            self.assertIs(type(row["candidate_ms"]), int)
            self.assertIs(type(row["reused"]), bool)
        self.assertEqual(self.report["assessment"]["keys"], sorted(run.ROW_KEYS))
        self.assertEqual({r["case"] for r in self.rows(self.report, "cold") + self.rows(self.report, "repeat")},
                         {"unchanged"})

    def test_cold_runs_everything(self):
        cold = self.rows(self.report, "cold")
        self.assertEqual([(r["baseline_status"], r["candidate_status"], r["reused"]) for r in cold],
                         [("pass", "pass", False)] * 2)
        self.assertIn("no_trusted_evidence:alpha", self.report["details"][0]["forced"])
        self.assertEqual(self.report["details"][0]["baseline"]["tests_ran"], 1)
        self.assertEqual(self.report["details"][0]["baseline"]["exit_code"], 0)

    def test_repeat_and_unrelated_change_reuse(self):
        for case, n in (("repeat", 4), ("unrelated_change", 2)):
            got = self.rows(self.report, case)
            self.assertEqual(len(got), n)
            for row in got:
                self.assertEqual((row["baseline_status"], row["candidate_status"], row["reused"]),
                                 ("pass", "pass", True), case)
        self.assertNotEqual(self.rows(self.report, "unrelated_change")[0]["revision"], self.sha)
        basis = {d["phase"]: d["selection_basis"] for d in self.report["details"]}
        self.assertEqual((basis["repeat"], basis["unrelated_change"], basis["dirty"]), ("identical_tree", "inputs", None))

    def test_a_relevant_change_runs_its_recipe_and_reuses_the_other(self):
        for target, other in (("alpha", "beta"), ("beta", "alpha")):
            ran = self.rows(self.report, f"relevant_{target}", target)[0]
            kept = self.rows(self.report, f"relevant_{target}", other)[0]
            self.assertEqual((ran["baseline_status"], ran["candidate_status"], ran["reused"]), ("pass", "pass", False))
            self.assertEqual((kept["baseline_status"], kept["candidate_status"], kept["reused"]), ("pass", "pass", True))
            detail = next(d for d in self.report["details"] if d["case"] == f"relevant_{target}")
            self.assertEqual((detail["affected"], detail["forced"]), ([target], []))

    def test_pair_timings_cover_every_pair_and_both_orders(self):
        pairs, timing = self.report["pairs"], self.report["summary"]["timing"]
        self.assertEqual(len(pairs), 10)
        for pair in pairs:
            parts = pair["prepare_ms"] + pair["baseline_lane_ms"] + pair["candidate_lane_ms"]
            self.assertLessEqual(abs(pair["pair_wall_ms"] - parts), 2, pair)
        self.assertEqual(timing["first_lane"]["baseline"] + timing["first_lane"]["candidate"], 10)
        self.assertGreaterEqual(min(timing["first_lane"].values()), 4)
        self.assertGreaterEqual(timing["process_wall_ms"], timing["setup_ms"] + timing["pair_wall_ms"])
        slower = [i for i, r in enumerate(self.report["rows"]) if r["candidate_ms"] > r["baseline_ms"]]
        self.assertEqual(timing["unfavorable"]["rows_candidate_slower"], slower)
        self.assertEqual({d["pair"] for d in self.report["details"]}, set(range(10)))

    def test_dirty_and_expired_force_everything(self):
        for case, why in (("dirty", "dirty_tree"), ("expired", "not_reusable:alpha")):
            for row in self.rows(self.report, case):
                self.assertEqual((row["baseline_status"], row["candidate_status"], row["reused"]),
                                 ("pass", "pass", False), case)
            detail = next(d for d in self.report["details"] if d["phase"] == case)
            self.assertIn(why, detail["forced"])
        self.assertTrue(next(d for d in self.report["details"] if d["case"] == "dirty")["dirty"])

    def test_deliberate_failure_fails_both_sides_and_forces_the_rest(self):
        for target, other in (("alpha", "beta"), ("beta", "alpha")):
            bad = self.rows(self.report, f"fail_{target}", target)[0]
            self.assertEqual((bad["baseline_status"], bad["candidate_status"], bad["reused"]),
                             ("fail", "fail", False))
            rest = self.rows(self.report, f"fail_{target}", other)[0]
            self.assertEqual((rest["baseline_status"], rest["candidate_status"], rest["reused"]),
                             ("pass", "pass", False))
            detail = next(d for d in self.report["details"] if d["case"] == f"fail_{target}")
            # The first deliberate failure invalidates all evidence, so the second case has none left.
            self.assertEqual(detail["forced"], ["failure_forces_all"] if target == "alpha" else ["no_trusted_evidence:alpha"])
            self.assertEqual(detail["affected"], [target])
            self.assertTrue(detail["evidence_invalidated"])
        self.assertEqual(self.report["summary"]["deliberate_failures"],
                         [{"case": "fail_alpha", "recipe": "alpha", "baseline_detected": True, "candidate_detected": True},
                          {"case": "fail_beta", "recipe": "beta", "baseline_detected": True, "candidate_detected": True}])

    def test_summary_and_exit_code(self):
        summary = self.report["summary"]
        self.assertTrue(summary["complete"], summary)
        self.assertEqual(summary["mismatched_rows"], [])
        self.assertEqual(summary["reused_rows"], 8)
        self.assertEqual(summary["baseline"], {"pass": 18, "fail": 2, "unknown": 0})
        self.assertEqual(run.exit_code(self.report), 0)
        self.assertTrue(self.report["observation_only"])
        self.assertNotIn("simulation", self.report)
        self.assertEqual(self.report["identity_basis"], "host_identity_source")
        # This script authenticates nobody, so nothing it produces can qualify.
        self.assertEqual(self.report["qualification"]["blocked_by"], ["no_authenticated_identity_source", "limited_scope"])
        self.assertFalse(self.report["qualification"]["qualifies"])
        self.assertFalse(self.report["qualification"]["authorizes_activation"])

    def test_report_has_no_machine_paths_and_never_touches_the_source(self):
        text = json.dumps(self.report)
        self.assertNotIn(str(self.root), text)
        self.assertNotIn(str(Path.home()), text)
        done = subprocess.run(["git", "-C", str(self.repo), "status", "--porcelain"], capture_output=True, text=True)
        self.assertEqual(done.stdout, "")
        self.assertFalse((self.repo / "docs" / "probe.md").exists())


class Forcing(PilotCase):
    SHORT = dict(cases=("cold", "repeat"), repeats=1)

    def assert_never_reused(self, report, reason):
        self.assertTrue(report["rows"])
        self.assertFalse(any(r["reused"] for r in report["rows"]))
        self.assertTrue(all(r["candidate_status"] == "pass" for r in report["rows"]))
        self.assertIn(reason, report["details"][-1]["forced"])

    def test_impossible_reuse_skips_selection_but_runs_every_check(self):
        """Fallback regression: no identities means full execution, no reuse and no selector or proof work."""
        calls = self.root / f"calls{self.count}.txt"
        note = f"open({str(calls)!r}, 'a').write('called\\n')"
        modules = {**GOOD,
                   "inputs": f"def affected(paths):\n    {note}\n    return set()\n",
                   "evidence": f"def reusable(expected, record, now_ms):\n    {note}\n    return True\n"}
        pilot = self.pilot(modules=modules, producer=None, reviewer=None, repeats=2)
        probes = []
        real_facts, real_tree = pilot.facts, pilot.tree_of
        pilot.facts = lambda recipe, lane, *a: probes.append(lane) or real_facts(recipe, lane, *a)
        trees = []
        pilot.tree_of = lambda lane: trees.append(lane) or real_tree(lane)
        report = pilot.run()
        self.assertFalse(calls.exists(), "a sibling module was asked although reuse was impossible")
        self.assertNotIn("candidate", probes)
        self.assertEqual(len(report["rows"]), 20)
        for row, detail in zip(report["rows"], report["details"]):
            self.assertFalse(row["reused"])
            self.assertEqual(row["candidate_status"], row["baseline_status"])
            self.assertIn("no_independent_identities", detail["forced"])
            self.assertEqual(detail["selection_basis"], "skipped_upfront")
            # Mandatory execution and telemetry: a real process ran and its result was recorded.
            self.assertIn(detail["candidate"]["exit_code"], (0, 1))
            self.assertEqual(len(detail["candidate"]["log_sha256"]), 64)
            self.assertIsNotNone(detail["candidate"]["tests_ran"])
            self.assertIs(detail["candidate"]["tree_changed"], False)
            self.assertEqual("dirty_tree" in detail["forced"], detail["phase"] == "dirty")
        # Per pair: one identity check in prepare and one check after each of the two recipes ran.
        self.assertEqual(trees.count("candidate"), 3 * len(report["pairs"]))
        self.assertEqual(report["summary"]["candidate"], {"pass": 18, "fail": 2, "unknown": 0})
        self.assertEqual(report["summary"]["mismatched_rows"], [])
        self.assertEqual(report["summary"]["deliberate_failures"][0]["candidate_detected"], True)

    def test_missing_evidence_needs_no_proof_work(self):
        pilot = self.pilot(cases=("cold",))
        probes, real_facts = [], pilot.facts
        pilot.facts = lambda recipe, lane, *a: probes.append(lane) or real_facts(recipe, lane, *a)
        report = pilot.run()
        self.assertNotIn("candidate", probes)
        self.assertEqual(report["details"][0]["forced"], ["no_trusted_evidence:alpha", "no_trusted_evidence:beta"])
        self.assertFalse(any(r["reused"] for r in report["rows"]))

    def test_missing_components_force_all_and_leave_the_run_incomplete(self):
        report = self.pilot(modules={}, **self.SHORT).run()
        self.assert_never_reused(report, "missing_component:evidence")
        self.assertEqual(report["assessment"], {"status": "incomplete", "reason": "missing_component:comparison"})
        self.assertFalse(report["summary"]["complete"])
        self.assertEqual(run.exit_code(report), 1)
        self.assertEqual(report["harness"]["components_sha256"], {"inputs": None, "evidence": None, "comparison": None})

    def test_one_missing_or_broken_component_forces_all(self):
        for name, text in (("inputs", None), ("evidence", "raise RuntimeError('broken')\n"), ("comparison", "assess = 3\n")):
            with self.subTest(component=name):
                modules = {k: v for k, v in GOOD.items() if k != name}
                if text:
                    modules[name] = text
                report = self.pilot(modules=modules, **self.SHORT).run()
                self.assert_never_reused(report, f"missing_component:{name}")
                self.assertFalse(report["summary"]["complete"])

    def test_identities_must_be_known_and_distinct(self):
        for producer, reviewer in ((None, None), ("same", "Same "), ("someone", "unknown"), ("someone", "")):
            with self.subTest(producer=producer, reviewer=reviewer):
                report = self.pilot(producer=producer, reviewer=reviewer, **self.SHORT).run()
                self.assert_never_reused(report, "no_independent_identities")
                self.assertIn("reuse was never allowed", " ".join(report["summary"]["notes"]))
                self.assertEqual(report["identity_basis"], "none")
                self.assertIn("no_independent_identities", report["qualification"]["blocked_by"])

    def test_uncertain_selection_forces_all(self):
        for body in ("return ['alpha']", "return {'gamma'}", "raise RuntimeError('x')", "return None"):
            with self.subTest(body=body):
                modules = {**GOOD, "inputs": f"def affected(paths):\n    {body}\n"}
                report = self.pilot(modules=modules, cases=("cold", "unrelated_change")).run()
                self.assert_never_reused(report, "uncertain:affected")

    def test_an_empty_diff_away_from_the_pinned_commit_is_uncertain(self):
        pilot = self.pilot(cases=("cold", "unrelated_change"))
        pilot.unrelated = ("docs/readme.md", "append", "")
        pilot.fixture = lambda name, spec: self.empty_commit(pilot)
        self.assert_never_reused(pilot.run(), "uncertain:empty_diff")

    def empty_commit(self, pilot):
        pilot.checkout("baseline", pilot.base)
        pilot.git("baseline", "commit", "--quiet", "--allow-empty", "-m", "empty")
        pilot.git("baseline", "branch", "-f", "pilot-empty", "HEAD")
        pilot.git("candidate", "fetch", "--quiet", str(pilot.ws("baseline")), "pilot-empty")
        return pilot.git("baseline", "rev-parse", "HEAD")

    def test_the_command_line_cannot_supply_or_simulate_identities(self):
        for flag in (["--producer", "a", "--reviewer", "b"], ["--simulate-identities"]):
            with self.assertRaises(SystemExit) as stop, contextlib.redirect_stderr(io.StringIO()):
                run.main(["--repo", str(self.repo), "--revision", self.sha, "--work-parent", str(self.root), *flag])
            self.assertEqual(stop.exception.code, 2)
        self.assertFalse(hasattr(run, "SIMULATED"))
        pilot = run.Pilot(self.repo, self.sha, self.root / "none", table=TABLE)
        self.assertEqual((pilot.producer, pilot.reviewer, pilot.identity_basis), (None, None, "none"))

    def test_a_failing_identity_source_means_no_identities(self):
        def broken():
            raise RuntimeError("host unavailable")
        report = self.pilot(host_identity_source=broken, **self.SHORT).run()
        self.assert_never_reused(report, "no_independent_identities")

    def test_only_an_exact_true_allows_reuse(self):
        for body, reason in (("return 1", "not_reusable:alpha"), ("return None", "not_reusable:alpha"),
                             ("raise RuntimeError('x')", "uncertain:evidence:alpha")):
            with self.subTest(body=body):
                modules = {**GOOD, "evidence": f"def reusable(expected, record, now_ms):\n    {body}\n"}
                self.assert_never_reused(self.pilot(modules=modules, **self.SHORT).run(), reason)

    def test_driver_blocks_a_permissive_evidence_module(self):
        modules = {**GOOD, "evidence": "def reusable(expected, record, now_ms):\n    return True\n"}
        report = self.pilot(modules=modules, cases=("cold", "expired")).run()
        self.assert_never_reused(report, "evidence_disagreement:alpha")

    def test_evidence_expires_on_the_clock(self):
        clock = iter(range(1000, 10_000_000, 400))
        report = self.pilot(clock=lambda: next(clock), ttl_ms=1, **self.SHORT).run()
        self.assert_never_reused(report, "not_reusable:alpha")

    def test_evidence_does_not_cross_trials(self):
        report = self.pilot(cases=("repeat",), repeats=2, trials=2).run()
        self.assertEqual([r["reused"] for r in report["rows"]], [False, False, True, True] * 2)
        self.assertEqual([d["trial"] for d in report["details"]], [1] * 4 + [2] * 4)

    def test_a_selector_that_misses_a_failure_is_reported_as_a_mismatch(self):
        modules = {**GOOD, "inputs": "def affected(paths):\n    return set()\n"}
        report = self.pilot(modules=modules, cases=("cold", "fail"), recipes=["alpha"]).run()
        bad = self.rows(report, "fail_alpha")[0]
        self.assertEqual((bad["baseline_status"], bad["candidate_status"], bad["reused"]), ("fail", "pass", True))
        self.assertEqual(report["summary"]["mismatched_rows"], [1])
        self.assertEqual(run.exit_code(report), 1)
        self.assertFalse(report["summary"]["deliberate_failures"][0]["candidate_detected"])

    def test_missing_runtime_is_incomplete_never_pass(self):
        table = {**TABLE, "gamma": recipe("a", tool="council-pilot-no-such-tool")}
        table["delta"] = {**recipe("a"), "needs": ["node_modules/.bin/vitest"]}
        report = self.pilot(table=table, **self.SHORT).run()
        for name, reason in (("gamma", "missing_runtime:council-pilot-no-such-tool"), ("delta", "missing_runtime:node_modules/.bin/vitest")):
            for row in (r for r in report["rows"] if r["recipe"] == name):
                self.assertEqual((row["baseline_status"], row["candidate_status"], row["reused"]),
                                 ("unknown", "unknown", False))
            self.assertIn(reason, report["summary"]["incomplete_reasons"])
        self.assertFalse(any(r["reused"] for r in report["rows"]))
        self.assertEqual(report["summary"]["unknown_rows"], 4)
        self.assertFalse(report["summary"]["complete"])
        self.assertEqual(run.exit_code(report), 1)
        self.assertIsNone(report["recipes"]["gamma"]["tools"]["python"])

    def test_timeout_is_unknown(self):
        slow = {"dir": "", "timeout_s": 0.2, "needs": [], "tools": {"python": [PY, "--version"]},
                "argv": [PY, "-c", "import time; time.sleep(30)"], "pass_evidence": "^OK", "fail_evidence": "^FAILED"}
        report = self.pilot(table={"slow": slow}, cases=("cold",)).run()
        self.assertEqual(report["rows"][0]["baseline_status"], "unknown")
        self.assertEqual(report["details"][0]["baseline"]["reason"], "timeout")

    def test_a_check_that_changes_the_tree_leaves_no_evidence(self):
        messy = {**recipe("a"), "argv": [PY, "-c", "open('left-behind.txt', 'w').write('x'); print('OK')"]}
        report = self.pilot(table={"messy": messy}, **self.SHORT).run()
        self.assertTrue(report["details"][0]["baseline"]["tree_changed"])
        self.assertEqual([r["baseline_status"] for r in report["rows"]], ["pass", "pass"])
        self.assertFalse(any(r["reused"] for r in report["rows"]))
        self.assertIn("tree_changed", report["summary"]["incomplete_reasons"])
        self.assertEqual(run.exit_code(report), 1)

    # ---- regressions for the independent review of 91a9a73 ----

    def test_exit_127_and_unrecognised_output_are_unknown_not_detected_failures(self):
        def spec(code, text=""):
            return {**recipe("a"), "argv": [PY, "-c", f"import sys; print({text!r}); sys.exit({code})"]}
        table = {"notfound": spec(127, "sh: 1: vitest: not found"), "noexec": spec(126), "silent": spec(1),
                 "liar": spec(0, "FAILED (failures=1)"), "quiet_pass": spec(0), "real": spec(1, "FAILED (failures=1)")}
        failures = {name: ("docs/x.md", "create", "x\n", "deliberate") for name in table}
        pilot = self.pilot(table=table, cases=("cold", "fail"))
        pilot.failures = failures
        report = pilot.run()
        status = {d["recipe"]: (r["baseline_status"], d["baseline"]["reason"]) for r, d in zip(report["rows"], report["details"])}
        self.assertEqual(status, {"notfound": ("unknown", "infrastructure:exit_127"), "noexec": ("unknown", "infrastructure:exit_126"),
                                  "silent": ("unknown", "unrecognised_result:exit_1"), "liar": ("unknown", "unrecognised_result:exit_0"),
                                  "quiet_pass": ("unknown", "unrecognised_result:exit_0"), "real": ("fail", None)})
        # A failure only counts as the deliberate one when its marker is in the output.
        self.assertFalse(any(f["baseline_detected"] or f["candidate_detected"] for f in report["summary"]["deliberate_failures"]))
        self.assertIn("deliberate_failure_not_detected_by_reference", report["summary"]["incomplete_reasons"])
        self.assertFalse(report["summary"]["complete"])
        self.assertEqual(run.exit_code(report), 1)

    def test_an_empty_node_modules_is_a_missing_runtime(self):
        empty = self.root / f"empty{self.count}" / "node_modules"
        empty.mkdir(parents=True)
        table = {name: {**run.RECIPES[name], "tools": {"python": [PY, "--version"]}, "argv": [PY, "-c", "import sys; sys.exit(127)"]}
                 for name in ("frontend", "types")}
        report = self.pilot(table=table, cases=("cold", "fail"), node_modules=empty).run()
        self.assertTrue(all((r["baseline_status"], r["candidate_status"]) == ("unknown", "unknown") for r in report["rows"]))
        self.assertEqual({d["baseline"]["reason"] for d in report["details"]}, {"missing_runtime:node_modules/.package-lock.json"})
        self.assertEqual({d["baseline"]["exit_code"] for d in report["details"]}, {None})
        self.assertFalse(any(f["baseline_detected"] for f in report["summary"]["deliberate_failures"]))
        self.assertEqual(run.exit_code(report), 1)

    def test_a_recipe_that_dirties_the_tree_forces_the_rest_and_drops_evidence(self):
        code = "import os\nif os.path.exists('a/dirty.flag'): open('left-behind.txt', 'w').write('x')\nprint('OK')"
        table = {"alpha": {**recipe("a"), "argv": [PY, "-c", code]}, "beta": recipe("b")}
        pilot = self.pilot(table=table, cases=("cold", "relevant", "repeat"), repeats=1)
        pilot.relevant = {"alpha": ("a/dirty.flag", "create", "x\n")}
        pilot.plan = lambda: [("cold", None), ("relevant_alpha", None), ("repeat", None)]
        report = pilot.run()
        by = {(d["phase"], d["recipe"]): (r, d) for r, d in zip(report["rows"], report["details"])}
        row, detail = by[("relevant_alpha", "beta")]
        self.assertFalse(row["reused"])
        self.assertIn("tree_changed_forces_all", detail["forced"])
        self.assertEqual(len(detail["candidate"]["log_sha256"]), 64)
        self.assertTrue(detail["evidence_invalidated"])
        # The pass recorded before the tree was dirtied is gone: the next unchanged pair runs everything.
        for name in ("alpha", "beta"):
            self.assertFalse(by[("repeat", name)][0]["reused"])
            self.assertIn(f"no_trusted_evidence:{name}", by[("repeat", name)][1]["forced"])
        self.assertIn("tree_changed", report["summary"]["incomplete_reasons"])

    def test_evidence_expiring_during_restore_reuses_nothing(self):
        state = {"calls": None}
        def clock():
            if state["calls"] is None:
                return 1_000
            state["calls"] += 1
            return 1_000 if state["calls"] <= 2 else 9_999_999  # two plan checks, then the restore
        pilot = self.pilot(clock=clock, ttl_ms=5_000, cases=("cold", "repeat"), repeats=1)
        real = pilot.candidate
        def candidate(*a):
            state["calls"] = 0
            try:
                return real(*a)
            finally:
                state["calls"] = None
        pilot.candidate = candidate
        report = pilot.run()
        repeat = [(r, d) for r, d in zip(report["rows"], report["details"]) if d["phase"] == "repeat"]
        self.assertEqual(len(repeat), 2)
        for row, detail in repeat:
            self.assertEqual((row["candidate_status"], row["reused"]), ("pass", False))
            self.assertIn("restore_failed_forces_all", detail["forced"])
            self.assertEqual(detail["candidate"]["exit_code"], 0)

    def test_a_fresh_failure_invalidates_the_earlier_pass(self):
        counter = self.root / f"counter{self.count}.txt"
        code = ("import sys, pathlib\np = pathlib.Path(sys.argv[1])\nn = int(p.read_text()) + 1 if p.exists() else 1\n"
                "p.write_text(str(n))\nprint('FAILED (failures=1)' if n == 3 else 'OK')\nsys.exit(n == 3)")
        table = {"alpha": recipe("a"), "flaky": {**recipe("a"), "argv": [PY, "-c", code, str(counter)]}}
        report = self.pilot(table=table, cases=("cold", "repeat"), repeats=2).run()
        got = [(d["phase"], d["recipe"], r["baseline_status"], r["candidate_status"], r["reused"])
               for r, d in zip(report["rows"], report["details"])]
        first = report["details"][2]["first_lane"]
        self.assertEqual(got[:2], [("cold", "alpha", "pass", "pass", False), ("cold", "flaky", "pass", "pass", False)])
        # In the first repeat the reference's third run of "flaky" fails while the candidate reuses: reported as a mismatch.
        self.assertEqual(got[2:4], [("repeat", "alpha", "pass", "pass", True), ("repeat", "flaky", "fail", "pass", True)], first)
        self.assertIn(3, report["summary"]["mismatched_rows"])
        self.assertTrue(report["details"][3]["evidence_invalidated"])
        # After that failure no earlier pass may be reused: everything runs again.
        self.assertEqual(got[4:], [("repeat", "alpha", "pass", "pass", False), ("repeat", "flaky", "pass", "pass", False)])
        self.assertIn("no_trusted_evidence:flaky", report["details"][5]["forced"])

    # ---- regressions for the independent review of 1e0044c ----

    def deps(self, **files):
        """A stand-in for an installed node_modules folder."""
        folder = self.root / f"deps{self.count}" / "node_modules"
        for name, text in files.items():
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            (folder / name).write_text(text)
        return folder

    def after_pair(self, pilot, index, action):
        real, seen = pilot.pair, []
        def pair(*a):
            if len(seen) == index:
                action()
            seen.append(1)
            return real(*a)
        pilot.pair = pair

    def test_a_dependency_removed_after_the_cold_run_is_never_reused(self):
        source = self.deps(**{".bin/vitest": "tool v1\n"})
        table = {"alpha": {**recipe("a"), "needs": ["node_modules/.bin/vitest"]}, "beta": recipe("b")}
        pilot = self.pilot(table=table, node_modules=source, cases=("cold", "repeat"), repeats=2)
        def remove():
            for lane in run.LANES:
                (pilot.work / "deps" / lane / "node_modules" / ".bin" / "vitest").unlink()
        self.after_pair(pilot, 1, remove)
        report = pilot.run()
        got = [(d["phase"], d["recipe"], r["baseline_status"], r["candidate_status"], r["reused"])
               for r, d in zip(report["rows"], report["details"])]
        self.assertEqual(got[:2], [("cold", "alpha", "pass", "pass", False), ("cold", "beta", "pass", "pass", False)])
        # The program is gone: both sides are unknown, and nothing at all is reused, then or later.
        self.assertEqual(got[2:], [("repeat", "alpha", "unknown", "unknown", False), ("repeat", "beta", "pass", "pass", False)] * 2)
        self.assertEqual(report["details"][2]["baseline"]["reason"], "missing_runtime:node_modules/.bin/vitest")
        self.assertEqual(report["summary"]["mismatched_rows"], [])
        self.assertEqual(run.exit_code(report), 1)
        self.assertEqual((source / ".bin" / "vitest").read_text(), "tool v1\n")  # the source is only read

    def test_changed_dependency_contents_are_never_reused(self):
        source = self.deps(**{"mermaid/dist/mermaid.min.js": "v1"})
        table = {"alpha": {**recipe("a"), "needs": ["node_modules/mermaid/dist/mermaid.min.js"]}}
        pilot = self.pilot(table=table, node_modules=source, cases=("cold", "repeat"), repeats=2)
        def change():
            for lane in run.LANES:
                (pilot.work / "deps" / lane / "node_modules/mermaid/dist/mermaid.min.js").write_text("v2")
        self.after_pair(pilot, 2, change)
        report = pilot.run()
        self.assertEqual([(r["baseline_status"], r["candidate_status"], r["reused"]) for r in report["rows"]],
                         [("pass", "pass", False), ("pass", "pass", True), ("pass", "pass", False)])
        self.assertEqual(report["details"][2]["forced"], ["not_reusable:alpha"])
        self.assertEqual(run.RECIPES["rust"]["needs"], ["node_modules/mermaid/dist/mermaid.min.js"])

    def test_lanes_get_private_dependency_copies_and_caches(self):
        source = self.deps(**{".bin/vitest": "tool\n"})
        code = ("import os, pathlib\n"
                "pathlib.Path('node_modules/.cache-written').write_text(os.environ['TMPDIR'])\n"
                "pathlib.Path(os.environ['npm_config_cache']).mkdir(parents=True, exist_ok=True)\nprint('OK')")
        table = {"alpha": {**recipe("a"), "argv": [PY, "-c", code], "needs": ["node_modules/.bin/vitest"]}}
        pilot = self.pilot(table=table, node_modules=source, cases=("cold",))
        report = pilot.run()
        self.assertEqual(report["rows"][0]["baseline_status"], "pass")
        written = {lane: (pilot.work / "deps" / lane / "node_modules" / ".cache-written").read_text() for lane in run.LANES}
        self.assertNotEqual(written["baseline"], written["candidate"])
        for lane in run.LANES:
            self.assertIn(f"/cache/{lane}/", written[lane] + "/")
            self.assertTrue((pilot.work / "cache" / lane / "npm").is_dir())
        self.assertFalse((source / ".cache-written").exists())

    def test_a_transient_toolchain_mismatch_clears_evidence(self):
        state = self.root / f"state{self.count}.txt"
        state.write_text("same")
        code = "import os, sys; print(os.path.basename(os.getcwd()) if open(sys.argv[1]).read() == 'split' else 'same')"
        table = {"alpha": {**recipe("a"), "tools": {"python": [PY, "-c", code, str(state)]}}}
        pilot = self.pilot(table=table, cases=("cold", "repeat"), repeats=3)
        self.after_pair(pilot, 2, lambda: state.write_text("split"))
        self.after_pair(pilot, 3, lambda: state.write_text("same"))
        report = pilot.run()
        got = [(r["baseline_status"], r["candidate_status"], r["reused"]) for r in report["rows"]]
        self.assertEqual(got, [("pass", "pass", False), ("pass", "pass", True),
                               ("unknown", "unknown", False), ("pass", "pass", False)])
        self.assertEqual(report["details"][2]["reason"], "uncertain:toolchain_mismatch")
        self.assertTrue(report["details"][2]["evidence_invalidated"])
        self.assertEqual(report["details"][3]["forced"], ["no_trusted_evidence:alpha"])

    def test_toolchains_that_cannot_be_identified_are_unknown_not_a_pass(self):
        table = {"alpha": {**recipe("a"), "tools": {"python": [PY, "-c", "import sys; sys.exit(1)"]}}, "beta": recipe("b")}
        report = self.pilot(table=table, **self.SHORT).run()
        for row, detail in zip(report["rows"], report["details"]):
            if row["recipe"] == "alpha":
                self.assertEqual((row["baseline_status"], row["candidate_status"], row["reused"]), ("unknown", "unknown", False))
                self.assertEqual(detail["baseline"]["reason"], "uncertain:toolchain_unknown")
                self.assertIsNone(detail["baseline"]["exit_code"])
            self.assertFalse(row["reused"])
        self.assertFalse(report["summary"]["complete"])
        self.assertEqual(run.exit_code(report), 1)

    def test_expiry_during_restore_probing_reuses_nothing_and_its_cost_is_counted(self):
        state = {"now": 1_000, "calls": None}
        pilot = self.pilot(clock=lambda: state["now"], ttl_ms=5_000, cases=("cold", "repeat"), repeats=1)
        real_candidate, real_facts = pilot.candidate, pilot.facts
        def facts(recipe, lane, *a):
            if lane == "candidate" and state["calls"] is not None:
                state["calls"] += 1
                if state["calls"] > 2:      # two plan checks, then the restore's probes
                    time.sleep(0.25)
                    state["now"] = 9_999_999  # the evidence expires while the restore is probing
            return real_facts(recipe, lane, *a)
        def candidate(*a):
            state["calls"] = 0
            try:
                return real_candidate(*a)
            finally:
                state["calls"], state["now"] = None, 1_000
        pilot.facts, pilot.candidate = facts, candidate
        report = pilot.run()
        repeat = [(r, d) for r, d in zip(report["rows"], report["details"]) if d["phase"] == "repeat"]
        self.assertEqual(len(repeat), 2)
        for row, detail in repeat:
            self.assertEqual((row["candidate_status"], row["reused"]), ("pass", False))
            self.assertIn("restore_failed_forces_all", detail["forced"])
            self.assertEqual(detail["candidate"]["exit_code"], 0)
            # Two probes of 250 ms each were spent on the failed restore and are in the candidate's time.
            self.assertGreaterEqual(detail["candidate"]["selection_ms"], 500)
            self.assertGreaterEqual(row["candidate_ms"], row["baseline_ms"] + 400)

    def test_an_experiment_with_no_pairs_is_refused(self):
        with self.assertRaises(run.SetupError):
            self.pilot(cases=("repeat",), repeats=0).run()
        with self.assertRaises(run.SetupError):
            run.Pilot(self.repo, self.sha, self.root / "nofail", table={"alpha": recipe("a")}, failures={},
                      cases=("fail",)).run()
        code = run.main(["--repo", str(self.repo), "--revision", self.sha, "--work-parent", str(self.root),
                         "--cases", "repeat", "--repeats", "0"])
        self.assertEqual(code, 2)
        self.assertEqual([p.name for p in self.root.glob("council-pilot-*")], [])

    def test_both_sides_must_show_the_injected_failure(self):
        code = ("import os\nif os.path.exists('a/broken.flag'):\n"
                "    print('FAILED (failures=1)' + (' deliberate' if 'baseline' in os.getcwd() else ''))\n    raise SystemExit(1)\nprint('OK')")
        table = {"alpha": {**recipe("a"), "argv": [PY, "-c", code]}}
        pilot = self.pilot(table=table, cases=("cold", "fail"))
        pilot.failures = {"alpha": ("a/broken.flag", "create", "x\n", "deliberate")}
        report = pilot.run()
        self.assertEqual((report["rows"][1]["baseline_status"], report["rows"][1]["candidate_status"]), ("fail", "fail"))
        self.assertEqual(report["summary"]["deliberate_failures"],
                         [{"case": "fail_alpha", "recipe": "alpha", "baseline_detected": True, "candidate_detected": False}])
        self.assertIn("deliberate_failure_not_detected_by_candidate", report["summary"]["incomplete_reasons"])
        self.assertEqual(report["summary"]["mismatched_rows"], [])
        self.assertEqual(run.exit_code(report), 1)

    def test_a_unittest_import_error_is_inconclusive(self):
        pilot = self.pilot(cases=("cold", "fail"), recipes=["alpha"])
        pilot.failures = {"alpha": ("a/test_broken.py", "create", "import council_pilot_no_such_module\n",
                                    "council_pilot_no_such_module")}
        report = pilot.run()
        row, detail = report["rows"][1], report["details"][1]
        self.assertEqual((row["baseline_status"], row["candidate_status"]), ("unknown", "unknown"))
        self.assertEqual(detail["baseline"]["reason"], "inconclusive:load_error:exit_1")
        self.assertTrue(detail["baseline"]["marker_seen"])
        self.assertFalse(report["summary"]["deliberate_failures"][0]["baseline_detected"])
        self.assertFalse(report["summary"]["complete"])
        self.assertEqual(run.exit_code(report), 1)

    def test_toolchain_is_probed_where_the_recipe_runs(self):
        where = [PY, "-c", "import os; print('toolchain-in-' + os.path.basename(os.getcwd()))"]
        table = {"alpha": {**recipe("."), "dir": "a", "tools": {"python": where}}}
        report = self.pilot(table=table, **self.SHORT).run()
        self.assertEqual(report["recipes"]["alpha"]["tools"], {"python": "toolchain-in-a"})
        self.assertEqual([r["reused"] for r in report["rows"]], [False, True])

    def test_lanes_with_different_toolchains_are_never_compared_or_reused(self):
        lane = [PY, "-c", "import os; print('toolchain-for-' + os.path.basename(os.getcwd()))"]  # the lane's folder name
        table = {"alpha": {**recipe("a"), "tools": {"python": lane}}}
        report = self.pilot(table=table, cases=("cold", "repeat"), repeats=2).run()
        self.assertEqual(len(report["rows"]), 3)
        for row, detail in zip(report["rows"], report["details"]):
            self.assertEqual((row["baseline_status"], row["candidate_status"], row["reused"]), ("unknown", "unknown", False))
            self.assertEqual(detail["reason"], "uncertain:toolchain_mismatch")
        self.assertFalse(report["summary"]["complete"])

    def test_proof_inside_the_tested_repository_is_never_read(self):
        report = self.pilot(cases=("cold",)).run()
        self.assertFalse(any(r["reused"] for r in report["rows"]))


class Setup(PilotCase):
    def test_work_folder_inside_the_repository_is_refused(self):
        pilot = run.Pilot(self.repo, self.sha, self.repo / "work", table=TABLE)
        with self.assertRaises(run.SetupError):
            pilot.run()
        self.assertFalse((self.repo / "work").exists())

    def test_unknown_revision_and_recipe_are_refused(self):
        with self.assertRaises(run.SetupError):
            self.pilot(revision="0" * 40).run()
        with self.assertRaises(run.SetupError):
            self.pilot(recipes=["nope"]).run()

    def test_cli_reports_setup_errors_with_exit_2(self):
        code = run.main(["--repo", str(self.repo), "--revision", "0" * 40, "--work-parent", str(self.root)])
        self.assertEqual(code, 2)
        self.assertEqual([p.name for p in self.root.glob("council-pilot-*")], [])


class RealTable(unittest.TestCase):
    def test_recipes_are_the_agreed_checks_as_argument_lists(self):
        self.assertEqual({k: (v["dir"], v["argv"][:3]) for k, v in run.RECIPES.items()}, {
            "rust": ("src-tauri", ["cargo", "test", "--lib"]),
            "frontend": ("", ["npm", "test"]),
            "types": ("", ["npm", "run", "check"]),
            "environment": ("", ["python3", "-EsB", "-m"])})
        banned = {"build", "publish", "release", "install", "ci", "tauri", "deploy", "push"}
        for spec in run.RECIPES.values():
            for argv in [spec["argv"], spec.get("preflight") or [], *spec["tools"].values()]:
                self.assertTrue(all(isinstance(a, str) for a in argv))
                self.assertFalse(banned & set(argv), argv)
        self.assertEqual(set(run.FAILURES), set(run.RECIPES))
        self.assertEqual(run.FIXED_ENV["CARGO_NET_OFFLINE"], "true")
        self.assertEqual(run.FIXED_ENV["npm_config_offline"], "true")

    def test_own_check_and_identities(self):
        facts = {k: k for k in run.FACT_KEYS}
        record = {**facts, "status": "pass", "completed_ms": 10, "expires_ms": 20}
        self.assertTrue(run.own_check(facts, record, 10))
        self.assertFalse(run.own_check(facts, record, 20))
        self.assertFalse(run.own_check(facts, record, 9))
        self.assertFalse(run.own_check(facts, {**record, "status": "fail"}, 10))
        self.assertFalse(run.own_check(facts, None, 10))
        for key in run.FACT_KEYS:
            self.assertFalse(run.own_check(facts, {**record, key: "other"}, 10), key)
            self.assertFalse(run.own_check({**facts, key: None}, {**record, key: None}, 10), key)
        self.assertTrue(run.identities_ok("a", "b"))
        self.assertFalse(run.identities_ok("a", "A"))
        self.assertFalse(run.identities_ok("a", None))

    def test_store_returns_copies_and_only_what_was_put(self):
        store = run.TrustedStore()
        self.assertIsNone(store.get("alpha"))
        store.put({"recipe": "alpha", "status": "pass"})
        store.get("alpha")["status"] = "fail"
        self.assertEqual(store.get("alpha")["status"], "pass")


if __name__ == "__main__":
    unittest.main()
