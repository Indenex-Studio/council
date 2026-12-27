"""Tests for recipe_contract.py. Standard library only, offline, nothing is run or installed.

The fixtures below are what ``inputs.py`` declared and ``run.py`` ran at the
pilot's integration commit 91a9a73d (the mismatch recorded in
evidence/combined.json). The ``RealCheckout`` tests read a real checkout
instead: the one this file sits in when ``inputs.py`` and ``run.py`` are its
siblings, or the one named by ``COUNCIL_PILOT_CONTRACT_ROOT``. They are skipped
when neither exists.
"""
import copy
import importlib.util
import itertools
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("council_pilot_recipe_contract", HERE / "recipe_contract.py")
rc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rc)

PINNED_DOC = """Which Council checks need a fresh run after a set of path changes.

Recipe IDs (the checks an answer refers to, as this module understands them):

- ``rust``        ``cargo test --lib`` in ``src-tauri`` (dev profile; CI's "Unit tests").
- ``frontend``    ``npm test`` (vitest) and ``npm run build`` (vite).
- ``types``       ``npx svelte-check --threshold error``.
- ``environment`` ``python3 -m unittest discover -s scripts/verification/environment``.

The answer is the union over every path given.

- ``rust`` means the dev-profile unit tests. A release or ``tauri build`` is something else.
"""
PINNED_TABLE = {
    "rust": {
        "dir": "src-tauri", "argv": ["cargo", "test", "--lib"], "timeout_s": 2700,
        "tools": {"cargo": ["cargo", "-V"], "rustc": ["rustc", "-vV"]},
        "preflight": ["cargo", "metadata", "--offline", "--format-version", "1"],
        "preflight_missing": "cargo_dependencies", "needs": [],
    },
    "frontend": {
        "dir": "", "argv": ["npm", "test"], "timeout_s": 900,
        "tools": {"node": ["node", "--version"], "npm": ["npm", "--version"]},
        "needs": ["node_modules"],
    },
    "types": {
        "dir": "", "argv": ["npm", "run", "check"], "timeout_s": 900,
        "tools": {"node": ["node", "--version"], "npm": ["npm", "--version"]},
        "needs": ["node_modules"],
    },
    "environment": {
        "dir": "", "timeout_s": 900,
        "argv": ["python3", "-EsB", "-m", "unittest", "discover", "-s",
                 "scripts/verification/environment", "-p", "test_*.py"],
        "tools": {"python3": ["python3", "--version"]}, "needs": [],
    },
}
IN_ROOT = ["environment", "frontend", "types"]  # the recipes that run where the root package.json is
PINNED_SCRIPTS = {"": {"dev": "vite", "build": "vite build",
                       "check": "svelte-check --tsconfig ./tsconfig.json",
                       "test": "vitest run", "tauri": "tauri"}}
PINNED_ENV = {"CARGO_NET_OFFLINE": "true", "npm_config_offline": "true",
              "npm_config_update_notifier": "false", "npm_config_fund": "false",
              "NO_COLOR": "1", "LANG": "C.UTF-8"}
ALL = {"rust", "frontend", "types", "environment"}

# A table that runs exactly what the pinned declaration says: the matching control.
ALIGNED_TABLE = {
    "rust": {"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]},
    "frontend": {"dir": "", "steps": [["npm", "test"], ["npm", "run", "build"]]},
    "types": {"dir": "", "argv": ["npx", "svelte-check", "--threshold", "error"]},
    "environment": {"dir": "", "argv": ["python3", "-m", "unittest", "discover", "-s",
                                        "scripts/verification/environment"]},
}


def declared():
    return rc.declared_from_doc(PINNED_DOC)


def pinned_report(**changes):
    args = {"table": copy.deepcopy(PINNED_TABLE), "declared": declared(),
            "scripts_by_dir": copy.deepcopy(PINNED_SCRIPTS), "env": dict(PINNED_ENV)}
    args.update(changes)
    return rc.check(**args)


def aligned_report(**changes):
    return pinned_report(**{"table": copy.deepcopy(ALIGNED_TABLE), **changes})


def differing(report):
    return sorted(r for r, e in report["recipes"].items() if e["status"] != rc.MATCH)


def verdicts(report):
    return {r: (e["status"], e["fingerprint"], e["reasons"]) for r, e in report["recipes"].items()}


def kinds(report, recipe):
    return [r["kind"] for r in report["recipes"][recipe]["reasons"]]


class Declaration(unittest.TestCase):
    def test_reads_the_pinned_list(self):
        self.assertEqual(declared(), {
            "rust": {"steps": [{"argv": ["cargo", "test", "--lib"], "dir": "src-tauri", "profile": "dev"}]},
            "frontend": {"steps": [{"argv": ["npm", "test"], "dir": "", "tool": "vitest"},
                                   {"argv": ["npm", "run", "build"], "dir": "", "tool": "vite"}]},
            "types": {"steps": [{"argv": ["npx", "svelte-check", "--threshold", "error"], "dir": ""}]},
            "environment": {"steps": [{"argv": ["python3", "-m", "unittest", "discover", "-s",
                                                "scripts/verification/environment"], "dir": ""}]},
        })

    def test_a_later_bullet_with_a_recipe_name_is_not_a_declaration(self):
        self.assertEqual(len(declared()["rust"]["steps"]), 1)

    def test_unreadable_wording_is_ambiguous_not_guessed(self):
        for line in ("- ``types``  ``npx svelte-check`` or ``npm run check``.",
                     "- ``types``  usually ``npm run check``.",
                     "- ``types``  ``npm run check && echo ok``.",
                     "- ``types``  ``npm run check`` in ``a`` in ``b``.",
                     "- ``types``  ``npm run check`` in ``../elsewhere``.",
                     "- ``types``  ``npm run check`` (vite) (vitest).",
                     "- ``types``  ``npm run check``, mostly.",
                     "- ``types``  no command at all."):
            found = rc.declared_from_doc("Recipe IDs:\n\n" + line + "\n")
            self.assertIn("ambiguous", found["types"], line)

    def test_a_recipe_declared_twice_is_ambiguous(self):
        doc = "Recipe IDs:\n\n- ``types``  ``npm run check``.\n- ``types``  ``npm run build``.\n"
        self.assertEqual(rc.declared_from_doc(doc), {"types": {"ambiguous": "declared_twice"}})

    def test_no_list_gives_nothing_and_everything_runs(self):
        for doc in (None, 7, "", "No list here.\n- ``rust``  ``cargo test``.\n"):
            self.assertEqual(rc.declared_from_doc(doc), {})
        report = pinned_report(declared={})
        self.assertEqual(report["status"], rc.AMBIGUOUS)
        self.assertEqual(set(report["fresh_required"]), ALL)

    def test_continuation_lines_belong_to_their_entry(self):
        doc = "Recipe IDs:\n- ``frontend``  ``npm test`` (vitest) and\n  ``npm run build`` (vite).\n"
        self.assertEqual([s["argv"] for s in rc.declared_from_doc(doc)["frontend"]["steps"]],
                         [["npm", "test"], ["npm", "run", "build"]])


class PinnedMismatch(unittest.TestCase):
    """The mismatch recorded in evidence/combined.json, from the pinned facts."""

    def setUp(self):
        self.report = pinned_report()

    def test_overall(self):
        self.assertEqual(self.report["status"], rc.MISMATCH)
        self.assertEqual(self.report["global_reasons"], [])
        self.assertEqual(self.report["fresh_required"], ["environment", "frontend", "types"])
        self.assertIs(self.report["authorizes_reuse"], False)
        self.assertIs(self.report["observation_only"], True)

    def test_frontend_never_builds(self):
        entry = self.report["recipes"]["frontend"]
        self.assertEqual(entry["status"], rc.MISMATCH)
        self.assertEqual(entry["reasons"], [{"kind": "declared_step_not_run", "declared": ["npm", "run", "build"]}])
        self.assertEqual(entry["declared_steps_not_run_as_declared"], [["npm", "run", "build"]])
        self.assertEqual(entry["actual"]["steps"][0]["effective"], ["vitest", "run"])

    def test_types_runs_another_command_with_other_flags(self):
        entry = self.report["recipes"]["types"]
        self.assertEqual(entry["status"], rc.MISMATCH)
        self.assertEqual(kinds(self.report, "types"), ["flag_drift", "launcher_drift", "script_drift"])
        flag = entry["reasons"][0]
        self.assertEqual(flag["declared_effective"], ["svelte-check", "--threshold", "error"])
        self.assertEqual(flag["actual_effective"], ["svelte-check", "--tsconfig", "./tsconfig.json"])
        self.assertEqual(flag["actual"], ["npm", "run", "check"])

    def test_environment_flags_differ_too(self):
        self.assertEqual(kinds(self.report, "environment"), ["flag_drift"])

    def test_rust_is_the_matching_control_in_the_real_data(self):
        entry = self.report["recipes"]["rust"]
        self.assertEqual((entry["status"], entry["fresh_required"], entry["reasons"]), (rc.MATCH, False, []))
        self.assertEqual(entry["actual"]["steps"], [{
            "argv": ["cargo", "test", "--lib"], "cwd": "src-tauri", "profile": "dev", "launcher": "direct",
            "scripts": {}, "effective": ["cargo", "test", "--lib"], "package_scripts_sha256": None}])
        self.assertEqual(entry["actual"]["preflight"]["argv"],
                         ["cargo", "metadata", "--offline", "--format-version", "1"])
        self.assertEqual(sorted(entry["actual"]["tools"]), ["cargo", "rustc"])
        self.assertEqual(entry["actual"]["other"],
                         {"timeout_s": 2700, "preflight_missing": "cargo_dependencies", "needs": []})

    def test_must_run_adds_the_mismatched_recipes(self):
        self.assertEqual(rc.must_run(set(), self.report, ALL), {"environment", "frontend", "types"})
        self.assertEqual(rc.must_run({"rust"}, self.report, ALL), ALL)


class MatchingControl(unittest.TestCase):
    def test_aligned_table_matches_everywhere(self):
        report = aligned_report()
        self.assertEqual(report["status"], rc.MATCH)
        self.assertEqual(report["fresh_required"], [])
        for recipe, entry in report["recipes"].items():
            self.assertEqual((entry["status"], entry["reasons"]), (rc.MATCH, []), recipe)
            self.assertEqual(entry["declared_steps_not_run_as_declared"], [])
        self.assertEqual(rc.must_run({"types"}, report, ALL), {"types"})
        self.assertEqual(rc.must_run(set(), report, ALL), set())

    def test_structured_declaration_matches_the_same_way(self):
        structured = {r: {"dir": s["dir"], "steps": [s["argv"]] if "argv" in s else s["steps"]}
                      for r, s in ALIGNED_TABLE.items()}
        self.assertEqual(aligned_report(declared=structured)["status"], rc.MATCH)

    def test_same_inputs_same_fingerprints(self):
        one, two = aligned_report(), aligned_report()
        self.assertEqual({r: e["fingerprint"] for r, e in one["recipes"].items()},
                         {r: e["fingerprint"] for r, e in two["recipes"].items()})
        self.assertEqual(aligned_report(pinned={r: e["fingerprint"] for r, e in one["recipes"].items()})["status"],
                         rc.MATCH)


class Drift(unittest.TestCase):
    def one(self, recipe, spec, **changes):
        table = copy.deepcopy(ALIGNED_TABLE)
        table[recipe] = spec
        report = aligned_report(table=table, **changes)
        self.assertEqual(report["fresh_required"], [recipe])
        return report

    def test_added_flag(self):
        report = self.one("rust", {"dir": "src-tauri", "argv": ["cargo", "test", "--lib", "--no-fail-fast"]})
        self.assertEqual(kinds(report, "rust"), ["flag_drift"])

    def test_dropped_flag(self):
        report = self.one("types", {"dir": "", "argv": ["npx", "svelte-check"]})
        self.assertEqual(kinds(report, "types"), ["flag_drift"])

    def test_release_profile(self):
        report = self.one("rust", {"dir": "src-tauri", "argv": ["cargo", "test", "--lib", "--release"]})
        self.assertEqual(kinds(report, "rust"), ["flag_drift", "profile_drift"])
        self.assertEqual(report["recipes"]["rust"]["reasons"][1]["actual_profile"], "release")
        for flags in (["--profile", "release"], ["--profile=ci"], ["-r"]):
            report = self.one("rust", {"dir": "src-tauri", "argv": ["cargo", "test", "--lib", *flags]})
            self.assertIn("profile_drift", kinds(report, "rust"), flags)

    def test_argument_order_is_part_of_the_identity(self):
        report = self.one("types", {"dir": "", "argv": ["npx", "svelte-check", "error", "--threshold"]})
        self.assertEqual(kinds(report, "types"), ["flag_drift"])

    def test_another_folder(self):
        report = self.one("rust", {"dir": "", "argv": ["cargo", "test", "--lib"]})
        self.assertEqual(kinds(report, "rust"), ["cwd_drift"])

    def test_step_order_and_repeats(self):
        report = self.one("frontend", {"dir": "", "steps": [["npm", "run", "build"], ["npm", "test"]]})
        self.assertEqual(kinds(report, "frontend"), ["step_order_or_count_drift"])
        report = self.one("frontend", {"dir": "", "steps": [["npm", "test"], ["npm", "run", "build"], ["npm", "test"]]})
        self.assertEqual(kinds(report, "frontend"), ["step_order_or_count_drift"])

    def test_extra_step(self):
        report = self.one("types", {"dir": "", "steps": [["npx", "svelte-check", "--threshold", "error"],
                                                         ["npx", "tsc", "--noEmit"]]})
        self.assertEqual(kinds(report, "types"), ["undeclared_step_run"])

    def test_same_tool_through_another_launcher(self):
        scripts = {"": {**PINNED_SCRIPTS[""], "check": "svelte-check --threshold error"}}
        report = self.one("types", {"dir": "", "argv": ["npm", "run", "check"]}, scripts_by_dir=scripts)
        self.assertEqual(kinds(report, "types"), ["launcher_drift", "script_drift"])

    def test_script_now_runs_another_tool(self):
        scripts = {"": {**PINNED_SCRIPTS[""], "test": "vite"}}  # declared: (vitest)
        report = aligned_report(scripts_by_dir=scripts)
        self.assertEqual(report["fresh_required"], ["frontend"])
        self.assertEqual(kinds(report, "frontend"), ["script_drift"])
        scripts = {"": {**PINNED_SCRIPTS[""], "test": "jest"}}  # a tool outside the grammar
        report = aligned_report(scripts_by_dir=scripts)
        self.assertEqual((report["fresh_required"], kinds(report, "frontend")), (["frontend"], ["ambiguous"]))

    def test_script_flags_change_the_fingerprint(self):
        before = aligned_report()
        pins = {r: e["fingerprint"] for r, e in before["recipes"].items()}
        for scripts in ({**PINNED_SCRIPTS[""], "test": "vitest run --passWithNoTests"},
                        {**PINNED_SCRIPTS[""], "build": "vite build --mode staging"},
                        {**PINNED_SCRIPTS[""], "pretest": "node scripts/prepare.js"},
                        {**PINNED_SCRIPTS[""], "postbuild": "node scripts/after.js"}):
            report = aligned_report(scripts_by_dir={"": scripts}, pinned=pins)
            self.assertEqual(report["fresh_required"], IN_ROOT, scripts)
            self.assertEqual(kinds(report, "frontend"), ["fingerprint_drift"])
            self.assertNotEqual(report["recipes"]["frontend"]["fingerprint"], pins["frontend"])
        # A script no step resolves could still be reached indirectly: it counts too.
        other = aligned_report(scripts_by_dir={"": {**PINNED_SCRIPTS[""], "dev": "vite --host"}}, pinned=pins)
        self.assertEqual(other["fresh_required"], IN_ROOT)
        same = aligned_report(scripts_by_dir=copy.deepcopy(PINNED_SCRIPTS), pinned=pins)
        self.assertEqual(same["status"], rc.MATCH)

    def test_declared_script_text_pins(self):
        structured = declared()
        structured["frontend"] = {"dir": "", "steps": [
            {"argv": ["npm", "test"], "scripts": {"test": "vitest run"}},
            {"argv": ["npm", "run", "build"], "scripts": {"build": "vite build"}}]}
        self.assertEqual(aligned_report(declared=structured)["status"], rc.MATCH)
        scripts = {"": {**PINNED_SCRIPTS[""], "build": "vite build --minify false"}}
        report = aligned_report(declared=structured, scripts_by_dir=scripts)
        self.assertEqual((report["fresh_required"], kinds(report, "frontend")), (["frontend"], ["script_drift"]))

    def test_a_missing_pin_is_not_a_match(self):
        pins = {r: e["fingerprint"] for r, e in aligned_report()["recipes"].items()}
        del pins["types"]
        report = aligned_report(pinned=pins)
        self.assertEqual((report["fresh_required"], kinds(report, "types")), (["types"], ["fingerprint_not_pinned"]))

    def test_fingerprint_covers_argv_order_folder_profile_scripts_and_preflight(self):
        base = rc.derive("x", {"dir": "a", "argv": ["npm", "run", "check", "--", "--watch"]},
                         {"a": {"check": "svelte-check"}})
        self.assertEqual(base["steps"][0]["effective"], ["svelte-check", "--watch"])
        seen = {rc.fingerprint(base)}
        for spec, scripts in (
                ({"dir": "b", "argv": ["npm", "run", "check", "--", "--watch"]}, {"b": {"check": "svelte-check"}}),
                ({"dir": "a", "argv": ["npm", "run", "check"]}, {"a": {"check": "svelte-check"}}),
                ({"dir": "a", "argv": ["npm", "run", "check", "--", "--watch"]}, {"a": {"check": "svelte-check -q"}}),
                ({"dir": "a", "argv": ["npm", "run", "check", "--", "--watch"], "preflight": ["cargo", "metadata"]},
                 {"a": {"check": "svelte-check"}})):
            seen.add(rc.fingerprint(rc.derive("x", spec, scripts)))
        seen.add(rc.fingerprint(rc.derive("y", {"dir": "a", "argv": ["npm", "run", "check", "--", "--watch"]},
                                          {"a": {"check": "svelte-check"}})))
        seen.add(rc.fingerprint(rc.derive("x", {"argv": ["cargo", "test"]})))
        seen.add(rc.fingerprint(rc.derive("x", {"argv": ["cargo", "test", "--release"]})))
        self.assertEqual(len(seen), 8)
        self.assertRegex(rc.fingerprint(base), r"\A[0-9a-f]{64}\Z")


class ReviewRegressions(unittest.TestCase):
    """The two false matches found in the review of cbb2b836."""

    def test_a_hook_that_runs_another_script_is_ambiguous(self):
        # Before: "pretest": "npm run gen" was accepted, and editing "gen" kept the fingerprint.
        for hook, text in (("pretest", "npm run gen"), ("posttest", "npm run gen"), ("prebuild", "npx gen"),
                           ("postbuild", "sh gen.sh"), ("pretest", "node a.js && node b.js"),
                           ("pretest", "yarn gen"), ("posttest", "")):
            for gen in ("node a.js", "node b.js"):
                scripts = {"": {**PINNED_SCRIPTS[""], hook: text, "gen": gen}}
                report = aligned_report(scripts_by_dir=scripts)
                entry = report["recipes"]["frontend"]
                self.assertEqual((entry["status"], entry["fingerprint"]), (rc.AMBIGUOUS, None), (hook, text))
                self.assertIn("frontend", rc.must_run(set(), report, ALL))
            with self.assertRaises(rc.Ambiguous):
                rc.derive("frontend", ALIGNED_TABLE["frontend"], scripts)

    def test_no_fingerprint_survives_a_change_to_any_script_that_runs(self):
        # Every script text that can run is in the identity; scripts nothing reaches are not.
        base = {"": {**PINNED_SCRIPTS[""], "pretest": "node a.js", "posttest": "node z.js", "gen": "node a.js"}}
        first = rc.fingerprint(rc.derive("frontend", ALIGNED_TABLE["frontend"], base))
        for name in ("pretest", "test", "posttest", "build"):
            changed = {"": {**base[""], name: base[""][name] + " --changed"}}
            self.assertNotEqual(rc.fingerprint(rc.derive("frontend", ALIGNED_TABLE["frontend"], changed)), first, name)
        unreached = {"": {**base[""], "gen": "node b.js"}}
        self.assertNotEqual(rc.fingerprint(rc.derive("frontend", ALIGNED_TABLE["frontend"], unreached)), first)

    def test_another_spelling_of_the_same_command_is_not_a_match(self):
        # Before: these resolved to the same effective command and were reported as a match.
        scripts = {"": {**PINNED_SCRIPTS[""], "check": "svelte-check --threshold error"}}
        cases = (
            ("frontend", {"dir": "", "steps": [["npm", "t"], ["npm", "run", "build"]]}, None),
            ("frontend", {"dir": "", "steps": [["npm", "tst"], ["npm", "run", "build"]]}, None),
            ("frontend", {"dir": "", "steps": [["npm", "run", "test"], ["npm", "run", "build"]]}, None),
            ("frontend", {"dir": "", "steps": [["npm", "test"], ["npm", "run-script", "build"]]}, None),
            ("frontend", {"dir": "", "steps": [["npm", "test", "--"], ["npm", "run", "build"]]}, None),
            ("types", {"dir": "", "argv": ["npm", "run-script", "check"]},
             {**declared(), "types": {"dir": "", "argv": ["npm", "run", "check"]}}),
        )
        for recipe, spec, said in cases:
            table = copy.deepcopy(ALIGNED_TABLE)
            table[recipe] = spec
            report = aligned_report(table=table, scripts_by_dir=scripts, declared=said or declared())
            entry = report["recipes"][recipe]
            self.assertEqual(entry["status"], rc.MISMATCH, spec)
            self.assertEqual(kinds(report, recipe), ["argv_drift"], spec)
            self.assertIs(entry["fresh_required"], True)
            self.assertEqual(len(entry["declared_steps_not_run_as_declared"]), 1)
            self.assertEqual(report["fresh_required"], [recipe])
            self.assertEqual(rc.must_run(set(), report, ALL), {recipe})

    def test_match_means_identical_argument_lists(self):
        # Whatever the table and declaration are, a match never has differing ordered argv.
        spellings = (["npm", "test"], ["npm", "t"], ["npm", "tst"], ["npm", "run", "test"],
                     ["npm", "run-script", "test"], ["npm", "test", "--"], ["npx", "vitest", "run"],
                     ["vitest", "run"], ["npm", "run", "test", "--"])
        for said, ran in itertools.product(spellings, spellings):
            report = rc.check({"frontend": {"dir": "", "steps": [ran]}}, {"frontend": {"dir": "", "steps": [said]}},
                              PINNED_SCRIPTS)
            entry = report["recipes"]["frontend"]
            self.assertEqual(entry["status"] == rc.MATCH, said == ran, (said, ran))
            self.assertEqual(entry["fresh_required"], said != ran)
            self.assertEqual(bool(entry["reasons"]), said != ran)


class Ambiguity(unittest.TestCase):
    def assert_ambiguous(self, recipe, spec, **changes):
        table = copy.deepcopy(ALIGNED_TABLE)
        table[recipe] = spec
        report = aligned_report(table=table, **changes)
        self.assertEqual(report["recipes"][recipe]["status"], rc.AMBIGUOUS, spec)
        self.assertIn(recipe, report["fresh_required"])
        self.assertEqual(report["status"], rc.AMBIGUOUS)
        self.assertEqual(rc.must_run(set(), report, ALL) >= {recipe}, True)

    def test_commands_that_are_not_argument_lists(self):
        for argv in ("cargo test --lib", [], ["cargo", ""], ["cargo", 1], None, ["cargo", "a\nb"], [["cargo"]]):
            self.assert_ambiguous("rust", {"dir": "src-tauri", "argv": argv})

    def test_folders_outside_the_checkout(self):
        for folder in ("/abs", "..", "a/../b", "a//b", "a/", 3, None, "a b"):
            self.assert_ambiguous("rust", {"dir": folder, "argv": ["cargo", "test", "--lib"]})

    def test_malformed_table_entries(self):
        for spec in ({}, {"dir": ""}, {"argv": ["a"], "steps": [["a"]]}, {"steps": []}, {"steps": "npm test"},
                     {"steps": [{"dir": ""}]}, {"steps": [{"argv": ["a"], "shell": True}]}, "npm test", None,
                     {"argv": ["cargo", "test"], "preflight": "cargo metadata"}):
            self.assert_ambiguous("rust", spec)

    def test_launchers_this_module_cannot_see_through(self):
        for argv in (["sh", "-c", "npm test"], ["bash", "run.sh"], ["make", "check"], ["yarn", "test"],
                     ["pnpm", "test"], ["env", "A=1", "npm", "test"], ["npx", "--yes", "svelte-check"],
                     ["npx"], ["npm"], ["npm", "ci"], ["npm", "--silent", "test"], ["npm", "run"],
                     ["npm", "test", "--silent"], ["npm", "run", "check", "--if-present"], ["npx", "sh", "-c", "x"]):
            self.assert_ambiguous("types", {"dir": "", "argv": argv})

    def test_package_scripts_that_cannot_be_resolved(self):
        for scripts in ({}, {"": None}, {"": {"build": "vite build"}}, {"": {**PINNED_SCRIPTS[""], "test": 5}},
                        {"": {**PINNED_SCRIPTS[""], "test": ""}},
                        {"": {**PINNED_SCRIPTS[""], "test": "vitest run && vite build"}},
                        {"": {**PINNED_SCRIPTS[""], "test": "CI=1 vitest run"}},
                        {"": {**PINNED_SCRIPTS[""], "test": "vitest run $EXTRA"}},
                        {"": {**PINNED_SCRIPTS[""], "test": "vitest run 'a b'"}},
                        {"": {**PINNED_SCRIPTS[""], "test": "npm run check"}},
                        {"": {**PINNED_SCRIPTS[""], "test": "sh test.sh"}},
                        {"": {**PINNED_SCRIPTS[""], "pretest": ["x"]}}, None, "scripts"):
            report = aligned_report(scripts_by_dir=scripts)
            self.assertEqual(report["recipes"]["frontend"]["status"], rc.AMBIGUOUS, scripts)
            self.assertIn("frontend", report["fresh_required"])

    def test_scripts_are_read_from_the_step_folder(self):
        table = copy.deepcopy(ALIGNED_TABLE)
        table["frontend"] = {"dir": "web", "steps": [["npm", "test"], ["npm", "run", "build"]]}
        report = aligned_report(table=table)  # only the root package.json is known
        self.assertEqual(report["recipes"]["frontend"]["status"], rc.AMBIGUOUS)

    def test_profile_that_cannot_be_told(self):
        for argv in (["cargo", "test", "--release", "--profile", "ci"], ["cargo", "test", "--profile"],
                     ["cargo", "test", "--profile="]):
            self.assert_ambiguous("rust", {"dir": "src-tauri", "argv": argv})
        for env in ({"CARGO_PROFILE_DEV_OPT_LEVEL": "3"}, {"RUSTFLAGS": "-C debuginfo=0"},
                    {"CARGO_BUILD_RUSTFLAGS": "x"}):
            report = aligned_report(env=env)
            self.assertEqual(report["recipes"]["rust"]["status"], rc.AMBIGUOUS, env)
        report = aligned_report(env={"NODE_ENV": "production"})
        self.assertEqual({r for r in ALL if report["recipes"][r]["status"] == rc.AMBIGUOUS}, {"frontend", "types"})
        for env in ("NODE_ENV=production", {"A": 1}, {1: "a"}, ["A"]):
            report = aligned_report(env=env)
            self.assertEqual(set(report["fresh_required"]), ALL, env)

    def test_declared_profile_must_agree_with_the_declared_command(self):
        doc = PINNED_DOC.replace("(dev profile;", "(release profile;")
        report = aligned_report(declared=rc.declared_from_doc(doc))
        self.assertEqual(report["recipes"]["rust"]["status"], rc.AMBIGUOUS)

    def test_an_ambiguous_declaration_entry(self):
        doc = PINNED_DOC.replace("``npx svelte-check --threshold error``.", "whatever the driver runs.")
        report = aligned_report(declared=rc.declared_from_doc(doc))
        self.assertEqual(report["recipes"]["types"]["status"], rc.AMBIGUOUS)
        self.assertEqual(report["fresh_required"], ["types"])

    def test_different_recipe_names_force_everything(self):
        table = copy.deepcopy(ALIGNED_TABLE)
        table["lint"] = {"dir": "", "argv": ["npx", "eslint", "."]}
        report = aligned_report(table=table)
        self.assertEqual(report["status"], rc.AMBIGUOUS)
        self.assertEqual(set(report["fresh_required"]), ALL | {"lint"})
        self.assertEqual(rc.must_run(set(), report, ALL | {"lint"}), ALL | {"lint"})
        table = copy.deepcopy(ALIGNED_TABLE)
        del table["types"]
        report = aligned_report(table=table)
        self.assertEqual(set(report["fresh_required"]), ALL)
        self.assertEqual(report["recipes"]["types"]["status"], rc.AMBIGUOUS)

    def test_garbage_never_raises_and_never_matches(self):
        junk = (None, 0, "", [], {}, set(), {"rust": None}, {1: {}}, {"Rust": {}}, {"rust": {"argv": object()}},
                {"rust": {"argv": ["cargo"]}, "": {}}, b"x", 1.5, True)
        for table, said in itertools.product(junk, junk):
            report = rc.check(table, said, table, said, said)
            self.assertNotEqual(report["status"], rc.MATCH)
            self.assertIs(report["authorizes_reuse"], False)
            self.assertEqual(set(report["fresh_required"]), set(report["recipes"]))
            json.dumps(report)
        for pins in ({"rust": "abc"}, {"rust": 5}, ["x"], "x"):
            self.assertEqual(set(aligned_report(pinned=pins)["fresh_required"]), ALL, pins)


class NoWeakening(unittest.TestCase):
    """must_run only ever adds to what the selector already asked for."""

    def subsets(self):
        names = sorted(ALL)
        return [set(c) for n in range(len(names) + 1) for c in itertools.combinations(names, n)]

    def test_never_less_than_affected(self):
        reports = [pinned_report(), aligned_report(), pinned_report(declared={}), aligned_report(scripts_by_dir={}),
                   aligned_report(env={"NODE_ENV": "x"}), None, {}, "report"]
        for report in reports:
            for affected in self.subsets():
                result = rc.must_run(affected, report, ALL)
                self.assertLessEqual(affected, result)
                self.assertLessEqual(result, ALL)
                self.assertEqual(rc.must_run(frozenset(affected), report, frozenset(ALL)), result)

    def test_full_coverage_stays_full(self):
        for report in (pinned_report(), aligned_report(), None):
            self.assertEqual(rc.must_run(set(ALL), report, ALL), ALL)

    def test_a_clean_report_adds_nothing_and_removes_nothing(self):
        report = aligned_report()
        for affected in self.subsets():
            self.assertEqual(rc.must_run(affected, report, ALL), affected)

    def test_unrecognised_affected_runs_everything(self):
        report = aligned_report()
        for affected in (None, "rust", {"rust": True}, {"unknown"}, {"rust", "lint"}, 5, [["rust"]]):
            self.assertEqual(rc.must_run(affected, report, ALL), ALL, affected)

    def test_a_tampered_or_foreign_report_clears_nothing(self):
        clean = aligned_report()
        changes = (
            lambda r: r.update(schema="other"),
            lambda r: r.update(authorizes_reuse=True),
            lambda r: r.pop("authorizes_reuse"),
            lambda r: r.update(global_reasons=["x"]),
            lambda r: r.pop("global_reasons"),
            lambda r: r["recipes"].pop("types"),
            lambda r: r["recipes"].update(lint=copy.deepcopy(r["recipes"]["rust"])),
            lambda r: r.update(recipes=list(r["recipes"])),
        )
        for change in changes:
            report = copy.deepcopy(clean)
            change(report)
            self.assertEqual(rc.must_run(set(), report, ALL), ALL)
        for field, value in (("status", "pass"), ("status", True), ("fresh_required", True), ("fresh_required", 0),
                             ("reasons", [{"kind": "flag_drift"}]), ("reasons", None), ("fingerprint", None),
                             ("fingerprint", "abc"), ("declared_steps_not_run_as_declared", [["npm", "run", "build"]])):
            report = copy.deepcopy(clean)
            report["recipes"]["types"][field] = value
            self.assertEqual(rc.must_run(set(), report, ALL), ALL, (field, value))  # it contradicts itself
        report = copy.deepcopy(clean)
        report["recipes"]["types"] = "match"
        self.assertEqual(rc.must_run(set(), report, ALL), ALL)

    def test_a_forged_match_on_the_real_mismatch_still_needs_every_field(self):
        report = pinned_report()
        report["recipes"]["frontend"]["status"] = rc.MATCH  # the other fields still say otherwise
        self.assertEqual(rc.must_run(set(), report, ALL), ALL)

    def test_known_must_be_recipe_ids(self):
        for known in (None, [], "rust", {"rust": 1}, {1}, {"Rust"}):
            with self.assertRaises(ValueError):
                rc.must_run(set(), aligned_report(), known)

    def test_the_report_is_not_changed_by_must_run(self):
        report = pinned_report()
        before = copy.deepcopy(report)
        affected = {"rust"}
        rc.must_run(affected, report, ALL)
        self.assertEqual((report, affected), (before, {"rust"}))


class ReadingACheckout(unittest.TestCase):
    """read_pilot / check_checkout over synthetic files: parsed, never imported or run."""

    def make(self, root: Path, *, inputs=None, run=None, package=None):
        pilot = root / "scripts" / "verification" / "council_pilot"
        pilot.mkdir(parents=True)
        marker = root / "executed"
        if inputs is not None:
            (pilot / "inputs.py").write_text(inputs)
        if run is not None:
            (pilot / "run.py").write_text(run)
        if package is not None:
            (root / "package.json").write_text(package)
        return pilot, marker

    def run_py(self, table, marker="x"):
        return (f"import pathlib\npathlib.Path({marker!r}).write_text('ran')\n"
                f"RECIPES = {table!r}\nFIXED_ENV = {PINNED_ENV!r}\n")

    def test_reads_literals_without_running_the_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            marker = str(root / "executed")
            pilot, _ = self.make(root, inputs=f'"""{PINNED_DOC}"""\nimport pathlib\npathlib.Path({marker!r}).write_text("ran")\n',
                                 run=self.run_py(PINNED_TABLE, marker),
                                 package=json.dumps({"scripts": PINNED_SCRIPTS[""]}))
            found = rc.read_pilot(pilot, root)
            self.assertEqual(found["problems"], [])
            self.assertEqual(found["table"], PINNED_TABLE)
            self.assertEqual(found["declared"], declared())
            self.assertEqual(found["scripts"], PINNED_SCRIPTS)
            self.assertEqual(found["env"], PINNED_ENV)
            audit = rc.check_checkout(pilot, root)
            self.assertEqual(verdicts(audit), verdicts(pinned_report()))
            self.assertEqual((audit["basis"], audit["status"]), (rc.STATIC, rc.MISMATCH))
            self.assertEqual(set(audit["fresh_required"]), ALL)
            live = rc.check_live(PINNED_TABLE, PINNED_DOC, root, PINNED_ENV)
            self.assertEqual(live, pinned_report())
            self.assertEqual(live["basis"], rc.LIVE)
            self.assertFalse(Path(marker).exists())
            self.assertEqual(sorted(p.name for p in pilot.iterdir()), ["inputs.py", "run.py"])

    def test_unreadable_files_force_everything(self):
        cases = (
            {"inputs": None, "run": self.run_py(ALIGNED_TABLE), "package": json.dumps({"scripts": PINNED_SCRIPTS[""]})},
            {"inputs": f'"""{PINNED_DOC}"""\n', "run": None, "package": json.dumps({"scripts": PINNED_SCRIPTS[""]})},
            {"inputs": f'"""{PINNED_DOC}"""\n', "run": "RECIPES = build()\n", "package": "{}"},
            {"inputs": f'"""{PINNED_DOC}"""\n', "run": "def broken(:\n", "package": "{}"},
            {"inputs": "x = 1\n", "run": self.run_py(ALIGNED_TABLE), "package": "{}"},
            {"inputs": "def broken(:\n", "run": self.run_py(ALIGNED_TABLE), "package": "{}"},
        )
        for case in cases:
            with tempfile.TemporaryDirectory() as tmp:
                pilot, _ = self.make(Path(tmp), **case)
                report = rc.check_checkout(pilot, Path(tmp))
                self.assertEqual(report["status"], rc.AMBIGUOUS, case)
                self.assertEqual(set(report["fresh_required"]), set(report["recipes"]))
                self.assertEqual(rc.must_run(set(), report, ALL), ALL)

    def test_missing_or_broken_package_json_is_ambiguous_for_npm_recipes(self):
        duplicate = '{"scripts": {"test": "vitest run", "build": "vite build", "test": "jest"}}'
        for package, fresh in ((None, ["frontend"]), ("not json", IN_ROOT), ("[]", IN_ROOT),
                               (json.dumps({"scripts": ["x"]}), IN_ROOT), (duplicate, IN_ROOT),
                               (json.dumps({"scripts": {"test": 1}}), IN_ROOT), ("{}", ["frontend"])):
            with tempfile.TemporaryDirectory() as tmp:
                pilot, _ = self.make(Path(tmp), inputs=f'"""{PINNED_DOC}"""\n', run=self.run_py(ALIGNED_TABLE),
                                     package=package)
                report = rc.check_checkout(pilot, Path(tmp))
                self.assertEqual(differing(report), fresh, package)
                live = rc.check_live(ALIGNED_TABLE, PINNED_DOC, Path(tmp), PINNED_ENV)
                self.assertEqual(live["fresh_required"], fresh, package)

    def test_npm_configuration_beside_the_manifest_is_not_trusted(self):
        with tempfile.TemporaryDirectory() as tmp:
            pilot, _ = self.make(Path(tmp), inputs=f'"""{PINNED_DOC}"""\n', run=self.run_py(ALIGNED_TABLE),
                                 package=json.dumps({"scripts": PINNED_SCRIPTS[""]}))
            self.assertEqual(rc.check_checkout(pilot, Path(tmp))["status"], rc.MATCH)
            (Path(tmp) / ".npmrc").write_text("ignore-scripts=true\n")
            self.assertEqual(differing(rc.check_checkout(pilot, Path(tmp))), IN_ROOT)
            self.assertEqual(rc.check_live(ALIGNED_TABLE, PINNED_DOC, tmp, PINNED_ENV)["fresh_required"], IN_ROOT)

    def test_check_live_never_raises(self):
        for table, doc, root in ((None, None, None), (ALIGNED_TABLE, 5, "/nonexistent"), ({}, "", 7),
                                 ("x", PINNED_DOC, b"x"), (ALIGNED_TABLE, PINNED_DOC, b"x")):
            report = rc.check_live(table, doc, root)
            self.assertNotEqual(report["status"], rc.MATCH)
            self.assertEqual(set(report["fresh_required"]), set(report["recipes"]))
        nowhere = rc.check_live(ALIGNED_TABLE, PINNED_DOC, "/nonexistent")  # no manifest: npm steps can't resolve
        self.assertEqual(nowhere["fresh_required"], ["frontend"])

    def test_command_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            pilot, _ = self.make(Path(tmp), inputs=f'"""{PINNED_DOC}"""\n', run=self.run_py(ALIGNED_TABLE),
                                 package=json.dumps({"scripts": PINNED_SCRIPTS[""]}))
            import contextlib
            import io
            for table, code in ((ALIGNED_TABLE, 0), (PINNED_TABLE, 1)):
                (pilot / "run.py").write_text(self.run_py(table))
                out, err = io.StringIO(), io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    self.assertEqual(rc.main(["--pilot-dir", str(pilot), "--repo", tmp]), code)
                self.assertEqual(json.loads(out.getvalue())["schema"], rc.SCHEMA)
                self.assertIn("observation only", err.getvalue())


# What run.py at the pilot's integration commit does with its table and environment, in small.
RUN_PY = """import copy
import hashlib
import json
import os

RECIPES = {table!r}
FIXED_ENV = {env!r}
CASES = ("cold",)


def digest(value) -> str:
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


class Pilot:
    def __init__(self, table=None):
        self.table = copy.deepcopy(table if table is not None else RECIPES)
        self.recipes = list(self.table)
        passed = {{k: os.environ[k] for k in ("PATH",) if k in os.environ}}
        self.env = {{**passed, **FIXED_ENV}}
        self.environment = digest({{"fixed": FIXED_ENV, "passed": sorted(passed)}})

    def policy(self):
        return digest({{"recipes": self.table, "fixed_env": FIXED_ENV}})

    def fresh(self, recipe):
        spec = self.table[recipe]
        for argv in list(spec["tools"].values()) + [spec["argv"]]:
            print(argv[0])
        return {{"dir": spec["dir"], "command": spec["argv"]}}

    def full(self):
        return set(self.recipes) == set(RECIPES) and sorted(RECIPES) == list(RECIPES)
"""


class ThirdReview(unittest.TestCase):
    """The four findings in the review of 1fea213b."""

    # ---- the table or environment changes after it is defined ------------

    def static(self, table, tail="", inputs=None, env=None):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pilot = root / "scripts" / "verification" / "council_pilot"
            pilot.mkdir(parents=True)
            full = {r: {"tools": {}, **s} for r, s in table.items()}
            (pilot / "run.py").write_text(RUN_PY.format(table=full, env=PINNED_ENV if env is None else env) + tail)
            (pilot / "inputs.py").write_text(inputs or f'"""{PINNED_DOC}"""\n')
            (root / "package.json").write_text(json.dumps({"scripts": PINNED_SCRIPTS[""]}))
            return rc.check_checkout(pilot, root)

    def test_control_the_drivers_own_uses_are_read_only(self):
        report = self.static(ALIGNED_TABLE)
        self.assertEqual((report["status"], report["global_reasons"], differing(report)), (rc.MATCH, [], []))
        report = self.static(PINNED_TABLE)
        self.assertEqual((report["status"], differing(report)), (rc.MISMATCH, IN_ROOT))
        self.assertEqual(report["recipes"]["rust"]["actual"]["steps"][0]["profile"], "dev")

    def test_a_table_changed_after_its_definition_is_never_a_match(self):
        release = 'RECIPES["rust"]["argv"].append("--release")\n'
        tails = (
            release,  # the reviewed reproduction: was a dev-profile match with an unchanged fingerprint
            'RECIPES["rust"]["argv"] += ["--release"]\n',
            'RECIPES["rust"]["argv"] = ["cargo", "test", "--lib", "--release"]\n',
            'RECIPES["rust"] = {"dir": "src-tauri", "argv": ["cargo", "test", "--release"], "tools": {}}\n',
            'RECIPES = {**RECIPES, "rust": {"dir": "", "argv": ["cargo", "test", "--release"], "tools": {}}}\n',
            'RECIPES.update(rust={"dir": "", "argv": ["cargo", "bench"], "tools": {}})\n',
            'RECIPES |= {"rust": {"dir": "", "argv": ["cargo", "bench"], "tools": {}}}\n',
            'RECIPES.get("rust")["argv"].append("--release")\n',
            'RECIPES.setdefault("rust", {})["argv"].append("--release")\n',
            'del RECIPES["types"]\n',
            'del RECIPES\n',
            'alias = RECIPES\nalias["rust"]["argv"].append("--release")\n',
            'spec = RECIPES["rust"]\nwords = spec["argv"]\nwords.append("--release")\n',
            'for spec in RECIPES.values():\n    spec["argv"].append("--release")\n',
            'for name, spec in RECIPES.items():\n    spec["argv"].insert(1, "--release")\n',
            '[spec["argv"].append("--release") for spec in RECIPES.values()]\n',
            'def tweak():\n    global RECIPES\n    RECIPES = {}\n',
            'def tweak(RECIPES):\n    return RECIPES\n',
            'def touch(table):\n    table["rust"]["argv"].append("--release")\n\n\ntouch(RECIPES)\n',
            'def keep(table):\n    return table\n\n\nkeep(RECIPES)["rust"]["argv"].append("--release")\n',
            'def set(table):\n    table["rust"]["argv"].append("--release")\n',
            'copy = None\n',
            'import json as copy\n',
            'def digest(value):\n    value["recipes"]["rust"]["argv"].append("--release")\n',
            'globals()["RECIPES"]["rust"]["argv"].append("--release")\n',
            'vars()["RECIPES"] = {}\n',
            'import sys\nsys.modules[__name__].RECIPES = {}\n',
            'import sys\nsetattr(sys.modules[__name__], "RECIPES", {})\n',
            'import sys\ngetattr(sys.modules[__name__], "RECIPES")["rust"]["argv"].append("--release")\n',
            'exec("RECIPES[chr(114) + chr(117) + chr(115) + chr(116)][chr(97) + \'rgv\'].append(\'--release\')")\n',
            'from os import *\n',
            'import os as RECIPES\n',
            'class RECIPES:\n    pass\n',
            'dict(RECIPES)["rust"]["argv"].append("--release")\n',
            'tuple(RECIPES.values())[0]["argv"].append("--release")\n',
            'Pilot.table = RECIPES\n',
            '(lambda t: t["rust"]["argv"].append("--release"))(RECIPES)\n',
            'x = [RECIPES]\nx[0]["rust"]["argv"].append("--release")\n',
            'x = {"t": RECIPES}\nx["t"]["rust"]["argv"].append("--release")\n',
            'x = RECIPES if CASES else None\n',
            'with open(os.devnull) as RECIPES:\n    pass\n',
            # the driver's own copy, changed where the static reader can still see it
            'def late(pilot):\n    pilot.table["rust"]["argv"].append("--release")\n',
            'def late(pilot):\n    pilot.table["rust"]["argv"] = ["cargo", "bench"]\n',
            'def late(spec):\n    spec["argv"][0] = "sh"\n',
            'def late(spec):\n    spec["dir"] = "elsewhere"\n',
            'def late(spec):\n    spec["tools"].update(x=["npm", "run", "gen"])\n',
            'def late(spec):\n    del spec["preflight"]\n',
            # the fixed environment
            'FIXED_ENV["RUSTFLAGS"] = "-C opt-level=3"\n',
            'FIXED_ENV.update(NODE_ENV="production")\n',
            'FIXED_ENV = {}\n',
            'env = FIXED_ENV\nenv["NODE_ENV"] = "production"\n',
            'FIXED_ENV.pop("npm_config_offline")\n',
        )
        clean = self.static(ALIGNED_TABLE)
        for tail in tails:
            report = self.static(ALIGNED_TABLE, tail)
            self.assertEqual(report["status"], rc.AMBIGUOUS, tail)
            self.assertEqual(set(report["fresh_required"]), ALL, tail)
            self.assertTrue(any(r.startswith("run_py_") for r in report["global_reasons"]), tail)
            self.assertEqual(rc.must_run(set(), report, ALL), ALL, tail)
            self.assertTrue(all(e["fresh_required"] for e in report["recipes"].values()), tail)
            self.assertEqual(clean["status"], rc.MATCH)

    def test_a_report_read_from_source_clears_nothing_even_when_it_matches(self):
        # No scan of a file proves what the driver finally executes, so only a live report clears.
        audit = self.static(ALIGNED_TABLE)
        self.assertEqual((audit["status"], audit["basis"]), (rc.MATCH, rc.STATIC))
        self.assertEqual(set(audit["fresh_required"]), ALL)
        self.assertTrue(all(e["fresh_required"] for e in audit["recipes"].values()))
        for affected in (set(), {"rust"}, set(ALL)):
            self.assertEqual(rc.must_run(affected, audit, ALL), ALL)
        forged = copy.deepcopy(audit)
        forged["fresh_required"] = []
        for entry in forged["recipes"].values():
            entry["fresh_required"] = False
        self.assertEqual(rc.must_run(set(), forged, ALL), ALL)
        live = aligned_report()
        self.assertEqual(live["basis"], rc.LIVE)
        self.assertEqual(rc.must_run(set(), live, ALL), set())
        for basis in (None, "static_source", "live", True):
            other = copy.deepcopy(live)
            other["basis"] = basis
            self.assertEqual(rc.must_run(set(), other, ALL), ALL, basis)
        del other["basis"]
        self.assertEqual(rc.must_run(set(), other, ALL), ALL)

    def test_a_table_defined_in_a_way_that_is_not_one_plain_literal(self):
        for definition in ('RECIPES = OTHER = {table!r}\n', 'RECIPES: dict = {table!r}\nRECIPES: dict = {table!r}\n',
                           'if True:\n    RECIPES = {table!r}\n', 'RECIPES = dict({table!r})\n',
                           'RECIPES: dict\n', 'RECIPES, X = {table!r}, 1\n'):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                pilot = root / "scripts" / "verification" / "council_pilot"
                pilot.mkdir(parents=True)
                (pilot / "run.py").write_text(definition.format(table=ALIGNED_TABLE))
                (pilot / "inputs.py").write_text(f'"""{PINNED_DOC}"""\n')
                (root / "package.json").write_text(json.dumps({"scripts": PINNED_SCRIPTS[""]}))
                report = rc.check_checkout(pilot, root)
                self.assertEqual(report["status"], rc.AMBIGUOUS, definition)
                self.assertEqual(rc.must_run(set(), report, ALL), ALL, definition)

    def test_a_declaration_changed_after_its_definition(self):
        for tail in ('__doc__ = __doc__.replace("npx svelte-check --threshold error", "npm run check")\n',
                     '__doc__ += "more"\n', 'print(__doc__)\n'):
            report = self.static(ALIGNED_TABLE, inputs=f'"""{PINNED_DOC}"""\n{tail}')
            self.assertEqual(report["status"], rc.AMBIGUOUS, tail)
            self.assertEqual(rc.must_run(set(), report, ALL), ALL, tail)

    def test_the_live_table_shows_the_change_itself(self):
        table = copy.deepcopy(ALIGNED_TABLE)
        before = aligned_report()
        table["rust"]["argv"].append("--release")
        report = aligned_report(table=table)
        self.assertEqual(kinds(report, "rust"), ["flag_drift", "profile_drift"])
        self.assertEqual(report["recipes"]["rust"]["actual"]["steps"][0]["profile"], "release")
        self.assertNotEqual(report["recipes"]["rust"]["fingerprint"], before["recipes"]["rust"]["fingerprint"])

    # ---- scripts reached indirectly, and preflights ----------------------

    def test_node_run_is_never_followed_silently(self):
        # Reproduction: "test": "node --run gen" kept its fingerprint when "gen" changed.
        for text in ("node --run gen", "node --run=gen", "node --no-warnings --run gen"):
            for where in ("test", "pretest", "posttest"):
                scripts = {"": {**PINNED_SCRIPTS[""], where: text, "gen": "node a.js"}}
                report = aligned_report(scripts_by_dir=scripts)
                entry = report["recipes"]["frontend"]
                self.assertEqual((entry["status"], entry["fingerprint"]), (rc.AMBIGUOUS, None), (where, text))
        for argv in (["node", "--run", "gen"], ["node", "--run=gen"], ["npx", "node", "--run", "gen"],
                     ["/usr/bin/node", "--run", "gen"]):
            for key in ("argv", "preflight", "tool"):
                table = copy.deepcopy(ALIGNED_TABLE)
                if key == "tool":
                    table["types"]["tools"] = {"probe": argv}
                else:
                    table["types"][key] = argv
                report = aligned_report(table=table, scripts_by_dir={"": {**PINNED_SCRIPTS[""], "gen": "node a.js"}})
                self.assertEqual(report["recipes"]["types"]["status"], rc.AMBIGUOUS, (key, argv))
                self.assertIsNone(report["recipes"]["types"]["fingerprint"])

    def test_an_npm_preflight_is_resolved_like_a_step(self):
        # Reproduction: "preflight": ["npm", "run", "gen"] kept its fingerprint when "gen" changed.
        table = copy.deepcopy(ALIGNED_TABLE)
        table["types"]["preflight"] = ["npm", "run", "gen"]
        prints = set()
        for gen in ("node a.js", "node b.js", "node a.js --flag"):
            scripts = {"": {**PINNED_SCRIPTS[""], "gen": gen}}
            report = aligned_report(table=table, scripts_by_dir=scripts)
            entry = report["recipes"]["types"]
            self.assertEqual(entry["status"], rc.MATCH)
            self.assertEqual(entry["actual"]["preflight"]["scripts"], {"gen": gen})
            self.assertEqual(entry["actual"]["preflight"]["effective"], gen.split())
            prints.add(entry["fingerprint"])
        self.assertEqual(len(prints), 3)
        pins = {r: e["fingerprint"] for r, e in aligned_report(
            table=table, scripts_by_dir={"": {**PINNED_SCRIPTS[""], "gen": "node a.js"}})["recipes"].items()}
        drifted = aligned_report(table=table, scripts_by_dir={"": {**PINNED_SCRIPTS[""], "gen": "node b.js"}},
                                 pinned=pins)
        self.assertIn("types", drifted["fresh_required"])
        self.assertIn("fingerprint_drift", kinds(drifted, "types"))
        for bad in ({}, {"gen": "npm run other", "other": "node a.js"}, {"gen": "node --run other"},
                    {"gen": "sh gen.sh"}, {"gen": "node a.js", "pregen": "npx other"}):
            report = aligned_report(table=table, scripts_by_dir={"": {**PINNED_SCRIPTS[""], **bad}})
            self.assertEqual(report["recipes"]["types"]["status"], rc.AMBIGUOUS, bad)
        for preflight in ("npm run gen", ["sh", "-c", "x"], [], ["npm", "ci"]):
            table["types"]["preflight"] = preflight
            report = aligned_report(table=table)
            self.assertEqual(report["recipes"]["types"]["status"], rc.AMBIGUOUS, preflight)

    def test_tool_probes_are_version_probes_and_nothing_else(self):
        # Before: a probe such as ["npm", "run", "gen"] ran a script that was not in the fingerprint.
        table = copy.deepcopy(ALIGNED_TABLE)
        for tools in ({"gen": ["npm", "run", "gen"]}, {"x": "node --version"}, {"x": ["yarn", "--version"]},
                      ["node"], {1: ["node"]}, "node", {"x": ["node"]}, {"x": ["node", "--version", "--run", "gen"]},
                      {"x": ["node", "--run"]}, {"x": ["cargo", "test"]}, {"x": ["/usr/bin/node", "--version"]}):
            table["types"]["tools"] = tools
            entry = aligned_report(table=table, scripts_by_dir={"": {**PINNED_SCRIPTS[""], "gen": "node a.js"}})
            self.assertEqual(entry["recipes"]["types"]["status"], rc.AMBIGUOUS, tools)
            self.assertIsNone(entry["recipes"]["types"]["fingerprint"])
        table["types"]["tools"] = {"node": ["node", "--version"], "npm": ["npm", "--version"]}
        first = aligned_report(table=table)["recipes"]["types"]
        self.assertEqual(first["status"], rc.MATCH)
        table["types"]["tools"] = {"node": ["node", "-v"], "npm": ["npm", "--version"]}
        self.assertNotEqual(aligned_report(table=table)["recipes"]["types"]["fingerprint"], first["fingerprint"])
    def test_any_script_of_the_folder_changes_every_fingerprint_made_there(self):
        before = aligned_report(scripts_by_dir={"": {**PINNED_SCRIPTS[""], "gen": "node a.js"}})
        after = aligned_report(scripts_by_dir={"": {**PINNED_SCRIPTS[""], "gen": "node b.js"}})
        for recipe in IN_ROOT:
            self.assertNotEqual(before["recipes"][recipe]["fingerprint"], after["recipes"][recipe]["fingerprint"])
        self.assertEqual(before["recipes"]["rust"]["fingerprint"], after["recipes"]["rust"]["fingerprint"])

    def test_a_program_spelled_with_a_path_is_not_guessed(self):
        # A path could be any program; before, /usr/bin/npm was run "directly" and its script went unseen.
        for argv in (["/usr/bin/npm", "run", "check"], ["./node_modules/.bin/svelte-check"], ["/bin/sh", "-c", "x"],
                     ["./node_modules/.bin/yarn", "test"], ["node_modules/.bin/tauri", "build"], ["../vite", "build"]):
            table = copy.deepcopy(ALIGNED_TABLE)
            table["types"] = {"dir": "", "argv": argv}
            entry = aligned_report(table=table)["recipes"]["types"]
            self.assertEqual((entry["status"], entry["fingerprint"]), (rc.AMBIGUOUS, None), argv)
        scripts = {"": {**PINNED_SCRIPTS[""], "test": "./node_modules/.bin/npm run gen", "gen": "node a.js"}}
        self.assertEqual(aligned_report(scripts_by_dir=scripts)["recipes"]["frontend"]["status"], rc.AMBIGUOUS)
    def test_more_launchers_that_hide_what_runs(self):
        for text in ("run-s gen build", "npm-run-all gen", "concurrently gen", "cross-env A=1 vitest run",
                     "cross-env vitest run", "turbo run test", "tauri build", "corepack npm test", "bunx vitest",
                     "timeout 5 vitest run", "exec vitest run", "dotenv vitest run"):
            scripts = {"": {**PINNED_SCRIPTS[""], "test": text}}
            self.assertEqual(aligned_report(scripts_by_dir=scripts)["recipes"]["frontend"]["status"],
                             rc.AMBIGUOUS, text)

    def test_every_value_of_a_table_entry_is_in_the_identity(self):
        base = aligned_report()["recipes"]["types"]["fingerprint"]
        seen = {base}
        for extra in ({"timeout_s": 5}, {"needs": ["node_modules"]}, {"pass_evidence": "^ok"},
                      {"fail_evidence": "^no"}, {"inconclusive_evidence": None}, {"preflight_missing": "x"}):
            table = copy.deepcopy(ALIGNED_TABLE)
            table["types"].update(extra)
            entry = aligned_report(table=table)["recipes"]["types"]
            self.assertEqual(entry["status"], rc.MATCH, extra)
            seen.add(entry["fingerprint"])
        self.assertEqual(len(seen), 7)
        for extra in ({"before": ["npm", "run", "gen"]}, {"env": {"NODE_ENV": "production"}}, {"wrap": ("sh", "-c")},
                      {"needs": [["x"]]}, {"needs": {"a": 1}}, {"profile": "dev"}, {"tool": "x"}, {"scripts": {}},
                      {1: "x"}, {"retries": 2}, {"shell": True}, {"note": None}, {"release": True},
                      {"env": "NODE_ENV=production"}, {"timeout_s": [1]}, {"pass_evidence": ["a"]}):
            table = copy.deepcopy(ALIGNED_TABLE)
            table["types"].update(extra)
            self.assertEqual(aligned_report(table=table)["recipes"]["types"]["status"], rc.AMBIGUOUS, extra)
    def test_environment_that_changes_what_npm_or_cargo_do(self):
        for env, hit in (({"npm_config_ignore_scripts": "true"}, {"frontend", "types"}),
                         ({"NPM_CONFIG_SCRIPT_SHELL": "/bin/x"}, {"frontend", "types"}),
                         ({"NODE_OPTIONS": "--require ./x.js"}, {"frontend", "types"}),
                         ({"VITE_FLAG": "1"}, {"frontend", "types"}),
                         ({"CARGO_BUILD_TARGET": "x"}, {"rust"}), ({"RUSTC_WRAPPER": "x"}, {"rust"}),
                         ({"CARGO_INCREMENTAL": "0"}, {"rust"})):
            report = aligned_report(env={**PINNED_ENV, **env})
            self.assertEqual({r for r in ALL if report["recipes"][r]["status"] == rc.AMBIGUOUS}, hit, env)
        calm, loud = aligned_report(), aligned_report(env={**PINNED_ENV, "NO_COLOR": "0"})
        self.assertEqual(loud["status"], rc.MATCH)
        for recipe in ALL:  # the environment is part of the identity even when it is harmless
            self.assertNotEqual(calm["recipes"][recipe]["fingerprint"], loud["recipes"][recipe]["fingerprint"])

    # ---- requirements on single-command declarations ---------------------

    def structured(self, **changes):
        said = {r: {"dir": s["dir"], "steps": [s["argv"]] if "argv" in s else s["steps"]}
                for r, s in ALIGNED_TABLE.items()}
        said.update(changes)
        return aligned_report(declared=said)

    def test_profile_on_an_argv_declaration_is_enforced(self):
        # Reproduction: {"argv": [...], "profile": "release"} was a match for the dev-profile run.
        rust = {"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]}
        self.assertEqual(self.structured(rust={**rust, "profile": "dev"})["status"], rc.MATCH)
        for profile in ("release", "ci", None):
            for said in ({**rust, "profile": profile},
                         {"dir": "src-tauri", "steps": [{"argv": rust["argv"], "profile": profile}]}):
                report = self.structured(rust=said)
                self.assertEqual(report["fresh_required"], ["rust"], said)
                self.assertNotEqual(report["recipes"]["rust"]["status"], rc.MATCH)
        release = {"dir": "src-tauri", "argv": ["cargo", "test", "--lib", "--release"], "profile": "release"}
        report = self.structured(rust=release)
        self.assertEqual(kinds(report, "rust"), ["flag_drift", "profile_drift"])

    def test_tool_and_script_requirements_on_an_argv_declaration_are_enforced(self):
        build = {"dir": "", "steps": [["npm", "test"], ["npm", "run", "build"]]}
        table = copy.deepcopy(ALIGNED_TABLE)
        table["frontend"] = {"dir": "", "argv": ["npm", "test"]}

        def report(said):
            declared_ = {r: {"dir": s["dir"], "steps": [s["argv"]] if "argv" in s else s["steps"]}
                         for r, s in ALIGNED_TABLE.items()}
            declared_["frontend"] = said
            return aligned_report(table=table, declared=declared_)

        self.assertEqual(report({"dir": "", "argv": ["npm", "test"]})["status"], rc.MATCH)
        ok = {"dir": "", "argv": ["npm", "test"], "tool": "vitest", "scripts": {"test": "vitest run"}}
        self.assertEqual(report(ok)["status"], rc.MATCH)
        for said in ({**ok, "tool": "jest"}, {**ok, "scripts": {"test": "vitest run --coverage"}},
                     {**ok, "scripts": {"pretest": "node prepare.js"}}, {**ok, "scripts": {"build": "vite"}}):
            for form in (said, {"dir": "", "steps": [{k: v for k, v in said.items() if k != "dir"}]}):
                result = report(form)
                self.assertEqual(result["fresh_required"], ["frontend"], form)
                self.assertEqual(kinds(result, "frontend"), ["script_drift"], form)
        self.assertEqual(build["steps"][0], ["npm", "test"])

    def test_requirements_that_cannot_be_read_are_ambiguous(self):
        rust = {"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]}
        for extra in ({"profile": 3}, {"profile": ""}, {"profile": ["dev"]}, {"tool": ""}, {"tool": 1},
                      {"scripts": ["test"]}, {"scripts": {"test": 1}}, {"scripts": "vitest run"}, {"mode": "dev"},
                      {"preflight": ["cargo", "metadata"]}, {"tools": {}}):
            report = self.structured(rust={**rust, **extra})
            self.assertEqual(report["recipes"]["rust"]["status"], rc.AMBIGUOUS, extra)
            self.assertIn("rust", report["fresh_required"])
        report = self.structured(rust={"dir": "src-tauri", "steps": [rust["argv"]], "profile": "dev"})
        self.assertEqual(report["recipes"]["rust"]["status"], rc.AMBIGUOUS)  # which step it is for is not said

    # ---- selector answers ------------------------------------------------

    def test_only_a_set_is_a_selector_answer(self):
        # The driver treats anything but a set or frozenset of known ids as uncertain and runs everything.
        report = aligned_report()

        class Mine(set):
            pass

        for affected in ([], ["types"], (), ("types",), {"types": True}, Mine({"types"}), iter({"types"}),
                         (x for x in ["types"]), "types", b"types", None, 0, {"types", 1}, {"types", None},
                         {("types",)}, frozenset({"lint"}), {"Types"}, range(0)):
            self.assertEqual(rc.must_run(affected, report, ALL), ALL, repr(affected))
        self.assertEqual(rc.must_run({"types"}, report, ALL), {"types"})
        self.assertEqual(rc.must_run(frozenset({"types"}), report, ALL), {"types"})
        self.assertEqual(rc.must_run(set(), report, ALL), set())
        self.assertEqual(rc.must_run(frozenset(), report, sorted(ALL)), set())


class FourthReview(unittest.TestCase):
    """The five findings of the review after da3519ab, each with what must be refused and what must still pass."""

    def one(self, actual, said=None, scripts=None, env=None):
        """One recipe "x": the table entry, and a declaration (by default exactly the same command)."""
        said = copy.deepcopy({k: v for k, v in actual.items() if k in ("dir", "argv", "steps")} if said is None else said)
        scripts = {"": {**PINNED_SCRIPTS[""], "gen": "node a.js"}} if scripts is None else scripts
        report = rc.check({"x": actual}, {"x": said}, scripts, env)
        entry = report["recipes"]["x"]
        self.assertEqual(rc.must_run(set(), report, {"x"}), set() if entry["status"] == rc.MATCH else {"x"})
        self.assertEqual(entry["fingerprint"] is None, entry["status"] == rc.AMBIGUOUS)
        return entry

    def refused(self, *args, **kwargs):
        entry = self.one(*args, **kwargs)
        self.assertEqual(entry["status"], rc.AMBIGUOUS, args)
        self.assertIs(entry["fresh_required"], True)
        return entry["reasons"][0]["detail"]

    def accepted(self, *args, **kwargs):
        entry = self.one(*args, **kwargs)
        self.assertEqual((entry["status"], entry["fresh_required"]), (rc.MATCH, False), (args, entry["reasons"]))
        return entry["actual"]

    # ---- 1. a launcher inside a launcher ---------------------------------

    def test_npx_runs_a_tool_and_never_another_launcher(self):
        # Before: ["npx", "npm", "run", "gen"] was a match whose identity held no script at all.
        for argv in (["npx", "npm", "run", "gen"], ["npx", "npm", "test"], ["npx", "npm", "--prefix", "other", "run", "gen"],
                     ["npx", "npx", "vite", "build"], ["npx", "yarn", "test"], ["npx", "node", "a.js"],
                     ["npx", "sh", "-c", "x"], ["npx", "--yes", "vite"], ["npx", "-p", "vite", "vite"], ["npx"],
                     ["npx", "jest"], ["npx", "./vite"], ["npm", "exec", "vite"], ["npm", "x", "vite"],
                     ["npm", "--prefix", "other", "run", "gen"], ["npm", "run", "gen", "--prefix", "other"],
                     ["npm", "-w", "pkg", "test"], ["npm", "run", "--", "gen"], ["npm", "start"]):
            self.refused({"argv": argv})
        for text in ("npx vite build", "npm run gen", "npx npm run gen", "node --run gen", "npm test", "npx"):
            for name in ("check", "precheck", "postcheck"):
                scripts = {"": {**PINNED_SCRIPTS[""], "gen": "node a.js", name: text}}
                self.refused({"argv": ["npm", "run", "check"]}, scripts=scripts)

    def test_control_the_supported_launch_forms_resolve(self):
        step = self.accepted({"argv": ["npx", "vite", "build"]})["steps"][0]
        self.assertEqual((step["launcher"], step["effective"], step["scripts"]), ("npx", ["vite", "build"], {}))
        step = self.accepted({"argv": ["npm", "run", "gen"]})["steps"][0]
        self.assertEqual((step["launcher"], step["effective"], step["scripts"]),
                         ("npm-script", ["node", "a.js"], {"gen": "node a.js"}))
        step = self.accepted({"argv": ["npm", "run", "check", "--", "--watch"]})["steps"][0]
        self.assertEqual(step["effective"], ["svelte-check", "--tsconfig", "./tsconfig.json", "--watch"])
        for argv in (["npm", "test"], ["npm", "t"], ["npm", "run-script", "build"], ["npx", "tsc", "--noEmit"],
                     ["npx", "vitest", "run"], ["npx", "svelte-check", "--threshold", "error"], ["vite", "build"]):
            self.accepted({"argv": argv})
        hooks = {"": {**PINNED_SCRIPTS[""], "pretest": "node scripts/prepare.js", "posttest": "tsc --noEmit"}}
        step = self.accepted({"argv": ["npm", "test"]}, scripts=hooks)["steps"][0]
        self.assertEqual(sorted(step["scripts"]), ["posttest", "pretest", "test"])

    # ---- 2. where a probe or a preflight runs ----------------------------

    def test_a_probe_makes_no_claim_about_its_folder_and_runs_no_script(self):
        # Before: a probe was resolved in the entry's "dir" (here the root) although nothing says it runs there,
        # so ["npm", "run", "gen"] took the root's "gen" for a recipe whose steps run in "web".
        scripts = {"": {"gen": "node a.js"}, "web": {"test": "vitest run", "gen": "node WEB.js"}}
        web = {"dir": "", "steps": [{"argv": ["npm", "test"], "dir": "web"}]}
        said = {"steps": [{"argv": ["npm", "test"], "dir": "web"}]}
        for probe in (["npm", "run", "gen"], ["npm", "test"], ["npx", "vite", "--version"], ["node", "a.js"],
                      ["python3", "-m", "unittest"], ["cargo", "metadata"], ["node", "--version", "x"], ["vite", "-v"]):
            self.refused({**web, "tools": {"p": probe}}, said, scripts)
        actual = self.accepted({**web, "tools": {"node": ["node", "--version"], "npm": ["npm", "-v"],
                                                 "cargo": ["cargo", "-V"], "rustc": ["rustc", "-vV"],
                                                 "python3": ["python3", "--version"]}}, said, scripts)
        self.assertEqual(actual["tools"]["rustc"], ["rustc", "-vV"])  # the command only: no folder, no scripts
        self.assertEqual(actual["steps"][0]["cwd"], "web")

    def test_a_preflight_runs_in_the_entry_folder_only_when_the_steps_do(self):
        scripts = {"": {"gen": "node a.js"}, "web": {"test": "vitest run", "gen": "node WEB.js"}}
        said = {"steps": [{"argv": ["npm", "test"], "dir": "web"}]}
        elsewhere = {"dir": "", "steps": [{"argv": ["npm", "test"], "dir": "web"}], "preflight": ["npm", "run", "gen"]}
        self.assertEqual(self.refused(elsewhere, said, scripts), "preflight_folder_uncertain")
        mixed = {"dir": "web", "steps": [["npm", "test"], {"argv": ["npm", "run", "gen"], "dir": ""}],
                 "preflight": ["npm", "run", "gen"]}
        self.assertEqual(self.refused(mixed, {"dir": "web", "steps": mixed["steps"]}, scripts),
                         "preflight_folder_uncertain")
        same = {"dir": "web", "steps": [["npm", "test"]], "preflight": ["npm", "run", "gen"]}
        actual = self.accepted(same, {"dir": "web", "steps": [["npm", "test"]]}, scripts)
        self.assertEqual((actual["preflight"]["cwd"], actual["preflight"]["scripts"]), ("web", {"gen": "node WEB.js"}))
        rust = {"dir": "src-tauri", "argv": ["cargo", "test", "--lib"],
                "preflight": ["cargo", "metadata", "--offline", "--format-version", "1"]}
        self.assertEqual(self.accepted(rust)["preflight"]["cwd"], "src-tauri")

    # ---- 3. whose option is it -------------------------------------------

    def profile(self, argv, **kwargs):
        return self.one({"argv": argv}, **kwargs)["actual"]["steps"][0]["profile"]

    def test_words_after_cargos_double_dash_are_not_cargos(self):
        # Before: "cargo test -- --release" was a release-profile identity; it is a dev build whose
        # test program is handed "--release".
        for argv in (["cargo", "test", "--", "--release"], ["cargo", "test", "--lib", "--", "-r"],
                     ["cargo", "test", "--", "--profile", "release"], ["cargo", "test", "--", "--profile=ci"],
                     ["cargo", "test", "--", "--release", "--profile", "x"], ["cargo", "test", "--", "--config", "x"]):
            self.assertEqual(self.profile(argv), "dev", argv)
            self.refused({"argv": argv}, {"argv": argv, "profile": "release"})
            self.accepted({"argv": argv}, {"argv": argv, "profile": "dev"})
        for argv, profile in ((["cargo", "test", "--release", "--", "--nocapture"], "release"),
                              (["cargo", "test", "-r"], "release"), (["cargo", "build", "--profile", "ci"], "ci"),
                              (["cargo", "check", "--profile=ci", "--", "--release"], "ci"),
                              (["cargo", "clippy"], "dev"), (["cargo", "metadata", "--offline"], None),
                              (["cargo", "test", "--features", "a", "-p", "council", "--lib"], "dev")):
            self.assertEqual(self.profile(argv), profile, argv)
            self.accepted({"argv": argv}, {"argv": argv, "profile": profile})

    def test_cargo_forms_outside_the_grammar(self):
        for argv in (["cargo"], ["cargo", "--", "test"], ["cargo", "--release", "test"], ["cargo", "+nightly", "test"],
                     ["cargo", "t"], ["cargo", "run"], ["cargo", "bench"], ["cargo", "tauri", "build"],
                     ["cargo", "test", "--release", "--profile", "ci"], ["cargo", "test", "--profile"],
                     ["cargo", "test", "--profile", "--release"], ["cargo", "test", "--profile="],
                     ["cargo", "test", "--config", "profile.dev.opt-level=3"], ["cargo", "test", "--config=x"],
                     ["cargo", "test", "-Zunstable-options"], ["cargo", "test", "--manifest-path", "other/Cargo.toml"],
                     ["cargo", "test", "-C", "other"], ["cargo", "test", "-rq"], ["cargo", "test", "-qr"],
                     ["cargo", "test", "+nightly"], ["/usr/bin/cargo", "test"], ["cargo-test"]):
            self.refused({"argv": argv})

    def test_vites_short_mode_flag_is_a_profile(self):
        # Before: "vite build -m staging" had no profile, so it matched a declaration of the default mode.
        for argv in (["npx", "vite", "build", "-m", "staging"], ["npx", "vite", "build", "--mode", "staging"],
                     ["npx", "vite", "build", "--mode=staging"], ["vite", "-m", "staging", "build"],
                     ["npx", "vitest", "run", "--mode", "staging"]):
            self.assertEqual(self.profile(argv), "staging", argv)
            self.refused({"argv": argv}, {"argv": argv, "profile": None})
            self.accepted({"argv": argv}, {"argv": argv, "profile": "staging"})
        scripts = {"": {**PINNED_SCRIPTS[""], "build": "vite build -m staging"}}
        step = self.accepted({"argv": ["npm", "run", "build"]}, {"argv": ["npm", "run", "build"], "profile": "staging"},
                             scripts)["steps"][0]
        self.assertEqual(step["profile"], "staging")
        self.assertEqual(self.accepted({"argv": ["npm", "run", "build", "--", "-m", "ci"]})["steps"][0]["profile"], "ci")
        self.assertIsNone(self.profile(["npx", "vite", "build"]))
        self.assertIsNone(self.profile(["npx", "tsc", "--noEmit"]))

    def test_tool_options_outside_the_grammar(self):
        for argv in (["npx", "vite", "build", "-m"], ["npx", "vite", "build", "--mode"],
                     ["npx", "vite", "build", "--mode", "--minify"], ["npx", "vite", "build", "-m", "a", "--mode", "b"],
                     ["npx", "vite", "build", "--mode="], ["npx", "vite", "build", "-wm", "staging"],
                     ["npx", "vite", "build", "--", "-m", "staging"], ["npx", "vitest", "run", "-m", "staging"],
                     ["npx", "tsc", "-m", "esnext"], ["npx", "svelte-check", "-m", "x"], ["npx", "vitest", "--", "x"],
                     ["node", "a.js"], ["node", "--run", "gen"], ["node"], ["jest"], ["eslint", "."], ["tauri", "build"]):
            self.refused({"argv": argv})

    def test_python_forms(self):
        environment = PINNED_TABLE["environment"]["argv"]
        self.accepted({"argv": environment}, {"argv": environment})
        self.accepted({"argv": ["python3", "-m", "unittest", "discover", "-s", "x"]})
        self.accepted({"argv": ["python3", "-E", "-s", "-B", "-m", "unittest"]})
        for argv in (["python3", "-c", "pass"], ["python3", "x.py"], ["python3", "-m", "pytest"], ["python3"],
                     ["python3", "-EsBc", "-m", "unittest"], ["python3", "-m"], ["python", "-m", "unittest"],
                     ["python3", "-X", "dev", "-m", "unittest"], ["python3", "-m", "unittest.mock"]):
            self.refused({"argv": argv})
        self.refused({"argv": ["python3", "-m", "unittest"]}, env={"PYTHONPATH": "/x"})
        self.accepted({"argv": ["python3", "-E", "-m", "unittest"]}, env={"PYTHONPATH": "/x"})

    # ---- 4. requirements that are not understood -------------------------

    def test_a_remark_that_is_not_understood_is_not_dropped(self):
        # Before: "(release build; nightly toolchain only)" was ignored and a dev run matched.
        def said(note):
            return rc.declared_from_doc(f"Recipe IDs:\n- ``x``  ``cargo test --lib`` in ``src-tauri`` {note}.\n")["x"]

        for note in ("(release build; nightly toolchain only)", "(release build)", "(dev profile; only on Linux)",
                     "(with --release)", "(dev profile; needs network)", "(dev profile;)", "()",
                     "(CI's \"Unit tests\" but optimised)", "(dev profile; release profile)", "(cargo) (rustc)",
                     "(profile dev)", "(dev profile, nightly)"):
            self.assertIn("ambiguous", said(note), note)
            self.refused({"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]}, said(note))
        for note, profile in (("(dev profile; CI's \"Unit tests\")", "dev"), ("(dev profile)", "dev"),
                              ("(CI's \"Unit tests\")", None), ("(cargo)", None), ("(dev-profile; cargo)", "dev"), ("", None)):
            self.assertEqual(said(note)["steps"][0].get("profile"), profile, note)
            self.accepted({"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]}, said(note))
        # A single word is read as the tool that must run; one that isn't the tool is a mismatch, not a pass.
        entry = self.one({"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]}, said("(optimised)"))
        self.assertEqual((entry["status"], [r["kind"] for r in entry["reasons"]]), (rc.MISMATCH, ["script_drift"]))
        self.assertEqual(said("(release profile)")["steps"][0]["profile"], "release")
        self.refused({"dir": "src-tauri", "argv": ["cargo", "test", "--lib"]}, said("(release profile)"))

    def test_unknown_keys_are_never_ignored(self):
        argv = ["cargo", "test", "--lib"]
        for extra in ({"release": True}, {"mode": "release"}, {"toolchain": "nightly"}, {"requires": ["network"]},
                      {"env": {"A": "1"}}, {"features": "x"}, {"Profile": "dev"}, {"": 1}):
            self.refused({"argv": argv}, {"argv": argv, **extra})                       # in a declaration
            self.refused({"argv": argv}, {"steps": [{"argv": argv, **extra}]})          # in a declared step
            self.refused({"argv": argv, **extra}, {"argv": argv})                       # in a table entry
            self.refused({"steps": [{"argv": argv, **extra}]}, {"argv": argv})          # in a table step
        self.accepted({"argv": argv, "timeout_s": 10, "needs": [], "pass_evidence": "^ok"},
                      {"argv": argv, "profile": "dev", "tool": "cargo", "scripts": {}})

    # ---- 5. reports that contradict themselves or are about something else

    TABLE = {"a": {"argv": ["cargo", "test"]}, "b": {"argv": ["cargo", "build"]}, "c": {"argv": ["npm", "test"]}}
    SAID = {"a": {"argv": ["cargo", "test"]}, "b": {"argv": ["cargo", "build"]}, "c": {"argv": ["npm", "run", "build"]}}
    KNOWN = {"a", "b", "c"}

    def live(self, **changes):
        return rc.check(**{"table": copy.deepcopy(self.TABLE), "declared": copy.deepcopy(self.SAID),
                           "scripts_by_dir": copy.deepcopy(PINNED_SCRIPTS), **changes})

    def test_control_a_consistent_report_clears_what_matches(self):
        report = self.live()
        self.assertEqual((report["status"], report["fresh_required"]), (rc.MISMATCH, ["c"]))
        self.assertEqual(rc.must_run(set(), report, self.KNOWN), {"c"})
        self.assertEqual(rc.must_run({"a"}, report, self.KNOWN), {"a", "c"})
        clean = self.live(declared=copy.deepcopy(self.TABLE))
        self.assertEqual(rc.must_run(set(), clean, self.KNOWN), set())
        prints = {r: e["fingerprint"] for r, e in clean["recipes"].items()}
        self.assertEqual(rc.must_run(set(), clean, self.KNOWN, fingerprints=prints), set())
        unresolved = self.live(scripts_by_dir={})
        self.assertEqual(unresolved["status"], rc.AMBIGUOUS)
        self.assertEqual(rc.must_run(set(), unresolved, self.KNOWN), {"c"})

    def test_a_report_that_contradicts_itself_runs_everything(self):
        # Before: each of these was accepted and "a" and "b" were cleared.
        clean = self.live(declared=copy.deepcopy(self.TABLE))
        mixed = self.live()

        def swap(report):
            report["recipes"]["a"], report["recipes"]["b"] = report["recipes"]["b"], report["recipes"]["a"]

        changes = (
            ("overall status says mismatch", clean, lambda r: r.update(status=rc.MISMATCH)),
            ("overall status says ambiguous", clean, lambda r: r.update(status=rc.AMBIGUOUS)),
            ("overall status says match", mixed, lambda r: r.update(status=rc.MATCH)),
            ("overall status is not a status", clean, lambda r: r.update(status="ok")),
            ("fresh list names a cleared recipe", clean, lambda r: r.update(fresh_required=["a"])),
            ("fresh list omits a mismatch", mixed, lambda r: r.update(fresh_required=[])),
            ("fresh list is not a list", clean, lambda r: r.update(fresh_required=None)),
            ("not observation only", clean, lambda r: r.update(observation_only=False)),
            ("authorizes reuse", clean, lambda r: r.update(authorizes_reuse=True)),
            ("an extra top-level key", clean, lambda r: r.update(override="clear")),
            ("a missing top-level key", clean, lambda r: r.pop("observation_only")),
            ("entries swapped between recipes", clean, swap),
            ("entry is another recipe's", clean,
             lambda r: r["recipes"].update(a=copy.deepcopy(r["recipes"]["b"]))),
            ("actual identity names another recipe", clean, lambda r: r["recipes"]["a"]["actual"].update(recipe="b")),
            ("declared identity names another recipe", clean, lambda r: r["recipes"]["a"]["declared"].update(recipe="b")),
            ("actual identity changed after fingerprinting", clean,
             lambda r: r["recipes"]["a"]["actual"]["steps"][0]["argv"].append("--release")),
            ("actual identity's profile changed", clean,
             lambda r: r["recipes"]["a"]["actual"]["steps"][0].update(profile="release")),
            ("fingerprint is another recipe's", clean,
             lambda r: r["recipes"]["a"].update(fingerprint=r["recipes"]["b"]["fingerprint"])),
            ("declared steps differ from actual", clean,
             lambda r: r["recipes"]["a"]["declared"]["steps"][0].update(argv=["cargo", "test", "--release"])),
            ("declared identity missing", clean, lambda r: r["recipes"]["a"].update(declared=None)),
            ("actual identity missing", clean, lambda r: r["recipes"]["a"].update(actual=None)),
            ("no steps at all", clean, lambda r: (r["recipes"]["a"]["actual"].update(steps=[]),
                                                  r["recipes"]["a"]["declared"].update(steps=[]))),
            ("match that says fresh", clean, lambda r: r["recipes"]["a"].update(fresh_required=True)),
            ("match with a reason", clean, lambda r: r["recipes"]["a"].update(reasons=[{"kind": "flag_drift"}])),
            ("match with a step not run", clean,
             lambda r: r["recipes"]["a"].update(declared_steps_not_run_as_declared=[["x"]])),
            ("mismatch that says not fresh", mixed, lambda r: r["recipes"]["c"].update(fresh_required=False)),
            ("mismatch without a reason", mixed,
             lambda r: r["recipes"]["c"].update(reasons=[], declared_steps_not_run_as_declared=[])),
            ("mismatch relabelled match", mixed, lambda r: r["recipes"]["c"].update(status=rc.MATCH)),
            ("an unknown status", clean, lambda r: r["recipes"]["a"].update(status="pass")),
            ("an extra entry key", clean, lambda r: r["recipes"]["a"].update(cleared=True)),
            ("a missing entry key", clean, lambda r: r["recipes"]["a"].pop("declared")),
            ("fresh flag is not a boolean", clean, lambda r: r["recipes"]["a"].update(fresh_required=0)),
        )
        for name, base, change in changes:
            report = copy.deepcopy(base)
            change(report)
            for affected in (set(), {"a"}, set(self.KNOWN)):
                self.assertEqual(rc.must_run(affected, report, self.KNOWN), self.KNOWN, name)

    def test_a_report_for_other_recipes_or_another_table_runs_everything(self):
        clean = self.live(declared=copy.deepcopy(self.TABLE))
        for known in ({"a", "b"}, {"a", "b", "c", "d"}, {"x", "y", "z"}):
            self.assertEqual(rc.must_run(set(), clean, known), known)
        prints = {r: e["fingerprint"] for r, e in clean["recipes"].items()}
        changed = copy.deepcopy(self.TABLE)
        changed["a"]["argv"].append("--release")
        mine = {r: rc.fingerprint(rc.derive(r, s, PINNED_SCRIPTS)) for r, s in changed.items()}
        self.assertNotEqual(mine["a"], prints["a"])
        self.assertEqual(rc.must_run(set(), clean, self.KNOWN, fingerprints=mine), self.KNOWN)  # not my table
        for bad in ({}, {"a": prints["a"]}, {**prints, "d": prints["a"]}, list(prints), "x", 0,
                    {**prints, "a": prints["b"]}, {**prints, "a": None}):
            self.assertEqual(rc.must_run(set(), clean, self.KNOWN, fingerprints=bad), self.KNOWN, bad)

    def test_contradictory_selector_answers_run_everything(self):
        clean = self.live(declared=copy.deepcopy(self.TABLE))
        for affected in (["a"], ("a",), {"a": True}, {"d"}, {"a", "d"}, {"a", 1}, None, "a", iter({"a"})):
            self.assertEqual(rc.must_run(affected, clean, self.KNOWN), self.KNOWN, repr(affected))
        for known in (None, [], "abc", {"A"}, {1}, {"a": 1}):
            with self.assertRaises(ValueError):
                rc.must_run(set(), clean, known)


def real_checkout():
    named = os.environ.get("COUNCIL_PILOT_CONTRACT_ROOT")
    root = Path(named).resolve() if named else HERE.parents[2]
    pilot = root / "scripts" / "verification" / "council_pilot"
    return (root, pilot) if (pilot / "inputs.py").is_file() and (pilot / "run.py").is_file() else None


@unittest.skipUnless(real_checkout(), "no checkout with inputs.py and run.py (set COUNCIL_PILOT_CONTRACT_ROOT)")
class RealCheckout(unittest.TestCase):
    """The same findings from the real files of a checkout, read but never imported."""

    @classmethod
    def setUpClass(cls):
        cls.root, cls.pilot = real_checkout()
        cls.found = rc.read_pilot(cls.pilot, cls.root)
        cls.report = rc.check_checkout(cls.pilot, cls.root)

    def test_the_fixtures_are_the_real_declaration_and_commands(self):
        self.assertEqual(self.found["problems"], [])
        self.assertEqual(self.found["declared"], declared())
        self.assertEqual({r: {k: s[k] for k in ("dir", "argv")} for r, s in self.found["table"].items()},
                         {r: {k: s[k] for k in ("dir", "argv")} for r, s in PINNED_TABLE.items()})
        self.assertEqual(self.found["table"]["rust"]["preflight"], PINNED_TABLE["rust"]["preflight"])
        self.assertEqual({r: s["tools"] for r, s in self.found["table"].items()},
                         {r: s["tools"] for r, s in PINNED_TABLE.items()})
        self.assertEqual(self.found["scripts"], PINNED_SCRIPTS)
        self.assertEqual(self.found["env"], PINNED_ENV)

    def test_the_recorded_mismatch_is_detected(self):
        self.assertEqual(self.report["status"], rc.MISMATCH)
        self.assertEqual(self.report["global_reasons"], [])
        self.assertEqual(differing(self.report), ["environment", "frontend", "types"])
        self.assertEqual(kinds(self.report, "frontend"), ["declared_step_not_run"])
        self.assertEqual(kinds(self.report, "types"), ["flag_drift", "launcher_drift", "script_drift"])
        self.assertEqual(kinds(self.report, "environment"), ["flag_drift"])
        self.assertEqual(self.report["recipes"]["rust"]["status"], rc.MATCH)
        if self.found["table"] == PINNED_TABLE:  # the integration commit itself; later commits add keys
            pinned = pinned_report()
            self.assertEqual({r: e["fingerprint"] for r, e in self.report["recipes"].items()},
                             {r: e["fingerprint"] for r, e in pinned["recipes"].items()})

    def test_the_evidence_file_records_this_mismatch(self):
        path = self.pilot / "evidence" / "combined.json"
        if not path.is_file():
            self.skipTest("no evidence/combined.json in this checkout")
        left = " ".join(json.loads(path.read_text())["integration"]["mismatches_left_visible"])
        for words in ("npm test plus npm run build", "npx svelte-check --threshold error", "never builds"):
            self.assertIn(words, left)

    def test_the_driver_would_only_run_more(self):
        import ast
        known = set(ast.literal_eval(next(
            n.value for n in ast.parse((self.pilot / "run.py").read_text()).body
            if isinstance(n, ast.Assign) and getattr(n.targets[0], "id", "") == "RECIPES")))
        doc = ast.get_docstring(ast.parse((self.pilot / "inputs.py").read_text()))
        live = rc.check_live(self.found["table"], doc, self.root, self.found["env"])
        self.assertEqual(verdicts(live), verdicts(self.report))
        for affected in (set(), {"rust"}, {"types"}, set(known)):
            self.assertEqual(rc.must_run(affected, live, known), affected | {"environment", "frontend", "types"})
            self.assertEqual(rc.must_run(affected, self.report, known), known)  # read from source: clears nothing


class Hygiene(unittest.TestCase):
    def test_standard_library_only_and_no_sibling_imports(self):
        import ast
        tree = ast.parse((HERE / "recipe_contract.py").read_text())
        names = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                names |= {a.name.split(".")[0] for a in node.names}
            elif isinstance(node, ast.ImportFrom):
                names.add((node.module or "").split(".")[0])
        self.assertEqual(names, {"__future__", "argparse", "ast", "hashlib", "json", "re", "sys", "pathlib"})
        source = (HERE / "recipe_contract.py").read_text()
        for word in ("subprocess", "os.system", "exec(", "eval(", "write_text", "open(", "socket", "urllib"):
            self.assertNotIn(word, source.replace("literal_eval(", ""), word)


if __name__ == "__main__":
    unittest.main()
