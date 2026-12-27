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
    "rust": {"dir": "src-tauri", "argv": ["cargo", "test", "--lib"],
             "preflight": ["cargo", "metadata", "--offline", "--format-version", "1"]},
    "frontend": {"dir": "", "argv": ["npm", "test"]},
    "types": {"dir": "", "argv": ["npm", "run", "check"]},
    "environment": {"dir": "", "argv": ["python3", "-EsB", "-m", "unittest", "discover", "-s",
                                        "scripts/verification/environment", "-p", "test_*.py"]},
}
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
            "argv": ["cargo", "test", "--lib"], "cwd": "src-tauri", "profile": "dev",
            "launcher": "direct", "scripts": {}, "effective": ["cargo", "test", "--lib"]}])
        self.assertEqual(entry["actual"]["preflight"], ["cargo", "metadata", "--offline", "--format-version", "1"])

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
        scripts = {"": {**PINNED_SCRIPTS[""], "test": "jest"}}
        report = aligned_report(scripts_by_dir=scripts)
        self.assertEqual(report["fresh_required"], ["frontend"])
        self.assertEqual(kinds(report, "frontend"), ["script_drift"])

    def test_script_flags_change_the_fingerprint(self):
        before = aligned_report()
        pins = {r: e["fingerprint"] for r, e in before["recipes"].items()}
        for scripts in ({**PINNED_SCRIPTS[""], "test": "vitest run --passWithNoTests"},
                        {**PINNED_SCRIPTS[""], "build": "vite build --mode staging"},
                        {**PINNED_SCRIPTS[""], "pretest": "node scripts/prepare.js"},
                        {**PINNED_SCRIPTS[""], "postbuild": "node scripts/after.js"}):
            report = aligned_report(scripts_by_dir={"": scripts}, pinned=pins)
            self.assertEqual(report["fresh_required"], ["frontend"], scripts)
            self.assertEqual(kinds(report, "frontend"), ["fingerprint_drift"])
            self.assertNotEqual(report["recipes"]["frontend"]["fingerprint"], pins["frontend"])
        untouched = aligned_report(scripts_by_dir={"": {**PINNED_SCRIPTS[""], "dev": "vite --host"}}, pinned=pins)
        self.assertEqual(untouched["status"], rc.MATCH)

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
                ({"dir": "a", "argv": ["npm", "run", "check", "--", "--watch"], "preflight": ["node", "-v"]},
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
        self.assertEqual(rc.fingerprint(rc.derive("frontend", ALIGNED_TABLE["frontend"], unreached)), first)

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
            self.assertEqual(rc.must_run(set(), report, ALL), {"types"}, (field, value))
        report = copy.deepcopy(clean)
        report["recipes"]["types"] = "match"
        self.assertEqual(rc.must_run(set(), report, ALL), {"types"})

    def test_a_forged_match_on_the_real_mismatch_still_needs_every_field(self):
        report = pinned_report()
        report["recipes"]["frontend"]["status"] = rc.MATCH  # the other fields still say otherwise
        self.assertIn("frontend", rc.must_run(set(), report, ALL))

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
            self.assertEqual(rc.check_checkout(pilot, root), pinned_report())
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
        for package in (None, "not json", "[]", json.dumps({"scripts": ["x"]})):
            with tempfile.TemporaryDirectory() as tmp:
                pilot, _ = self.make(Path(tmp), inputs=f'"""{PINNED_DOC}"""\n', run=self.run_py(ALIGNED_TABLE),
                                     package=package)
                report = rc.check_checkout(pilot, Path(tmp))
                self.assertEqual(report["fresh_required"], ["frontend"], package)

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
        self.assertEqual(self.found["scripts"], PINNED_SCRIPTS)
        self.assertEqual(self.found["env"], PINNED_ENV)

    def test_the_recorded_mismatch_is_detected(self):
        self.assertEqual(self.report["status"], rc.MISMATCH)
        self.assertEqual(self.report["fresh_required"], ["environment", "frontend", "types"])
        self.assertEqual(kinds(self.report, "frontend"), ["declared_step_not_run"])
        self.assertEqual(kinds(self.report, "types"), ["flag_drift", "launcher_drift", "script_drift"])
        self.assertEqual(kinds(self.report, "environment"), ["flag_drift"])
        self.assertEqual(self.report["recipes"]["rust"]["status"], rc.MATCH)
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
        for affected in (set(), {"rust"}, {"types"}, set(known)):
            result = rc.must_run(affected, self.report, known)
            self.assertEqual(result, affected | {"environment", "frontend", "types"})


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
