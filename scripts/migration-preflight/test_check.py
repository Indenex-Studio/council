"""In-memory migration fixtures. No repository, database or Rust toolchain needed."""

from contextlib import redirect_stdout
import hashlib
import io
import json
import unittest
from unittest.mock import Mock, patch

import check


BASE, A, B, C, D = (digit * 40 for digit in "abcde")
V22 = [f'"SELECT {i};"' for i in range(1, 23)]


def schema(entries):
    return (
        "//! Schema migrations\nuse anyhow::Result;\nuse rusqlite::Connection;\n"
        "const MIGRATIONS: &[&str] = &[\n    " + ",\n    ".join(entries) + ",\n];\n"
    )


def run(*candidates, base=schema(V22)):
    objects = {BASE: base}
    args = ["--base", BASE]
    for owner, commit, source in candidates:
        objects[commit] = source
        args.extend(["--candidate", owner, commit])
    output = io.StringIO()
    with patch.object(check, "read_schema", objects.__getitem__), redirect_stdout(output):
        code = check.main(args)
    return code, json.loads(output.getvalue())


class Comparison(unittest.TestCase):
    def test_three_independent_v23s(self):
        code, report = run(
            ("T191", A, schema(V22 + ['"SELECT 191;"'])),
            ("T186", B, schema(V22 + ['r#"SELECT 186;"#'])),
            ("T198", C, schema(V22 + ['"SELECT 198;"'])),
        )
        self.assertEqual((code, report["status"], report["shared_through"]), (1, "conflict", 22))
        slot, = report["migrations"]
        self.assertEqual((slot["version"], slot["kind"]), (23, "conflict"))
        self.assertEqual(slot["assessment"], "unknown_collision")
        self.assertEqual(len({v["sha256"] for v in slot["variants"]}), 3)
        owners = [v["owners"][0] for v in slot["variants"]]
        self.assertEqual(owners, ["T191", "T186", "T198"])
        self.assertEqual([report["candidates"][o]["commit"] for o in owners], [A, B, C])
        self.assertNotIn("SELECT", json.dumps(report))

    def test_sequential_updates_and_identical_reuse(self):
        code, report = run(
            ("first", A, schema(V22 + ['// Unnumbered\n"SELECT 23;"'])),
            ("next", B, schema(V22 + ['r#"SELECT 23;"#', '"SELECT 24;"'])),
        )
        self.assertEqual((code, report["status"], report["shared_through"]), (0, "ok", 23))
        self.assertEqual([(s["version"], s["kind"]) for s in report["migrations"]],
                         [(23, "identical"), (24, "unique")])

    def test_divergence_after_shared_prefix_groups_matching_owners(self):
        v23 = V22 + ['"SELECT 23;"']
        code, report = run(
            ("first", A, schema(v23 + ['"SELECT 24;"'])),
            ("second", B, schema(v23 + ['"SELECT  24;"'])),
            ("third", C, schema(v23 + ['"SELECT 24;"'])),
        )
        self.assertEqual((code, report["shared_through"]), (1, 23))
        slot = report["migrations"][1]
        self.assertEqual([v["owners"] for v in slot["variants"]], [["first", "third"], ["second"]])

    def test_unchanged_candidate_does_not_hide_conflict(self):
        code, report = run(("same", A, schema(V22)),
                           ("one", B, schema(V22 + ['"A"'])), ("two", C, schema(V22 + ['"B"'])))
        self.assertEqual((code, report["shared_through"]), (1, 22))

    def test_unknown_preserves_known_conflicts(self):
        for bad in (schema(V22[:-1]), schema(['"edited"'] + V22[1:]),
                    schema(V22 + ['include_str!("file.sql")'])):
            with self.subTest(last_lines=bad.splitlines()[-2:]):
                code, report = run(("one", A, schema(V22 + ['"A"'])),
                                   ("bad", B, bad), ("two", C, schema(V22 + ['"B"'])))
                self.assertEqual((code, report["status"], report["shared_through"]), (2, "unknown", None))
                self.assertIn("error", report["candidates"]["bad"])
                self.assertEqual(report["migrations"][0]["kind"], "conflict")

    def test_runner_changes_require_review_but_test_changes_do_not(self):
        runner = ('pub fn migrate() { for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {'
                  'tx.pragma_update(None, "user_version", (i + 1) as i64)?; } }')
        base = schema(V22) + runner
        code, report = run(("tested", A, base + "#[cfg(test)] mod tests {}"),
                           ("changed", B, base.replace("tx.", "other.")), base=base)
        self.assertEqual(code, 2)
        self.assertNotIn("error", report["candidates"]["tested"])
        self.assertIn("error", report["candidates"]["changed"])

    def test_invalid_inputs(self):
        first = ("one", A, schema(V22))
        for others in ([], [("one", B, schema(V22))], [("two", A, schema(V22))]):
            self.assertEqual(run(first, *others)[0], 2)
        code, report = run(first, ("two", B, schema(V22)), base="missing")
        self.assertEqual(code, 2)
        self.assertIn("error", report["base"])


class Layouts(unittest.TestCase):
    # Use small stand-ins for the exact files, including distinct runner text.
    # Keep the fingerprints fixed when mutating the inputs.
    launch = schema(V22 + ['"launch"']) + "pub fn migrate() { launch_guard(); }"
    monitor = schema(V22 + ['"monitor"']) + "pub fn migrate() { skip_if_present(); }"
    consent = schema(V22 + ['"consent"'])
    reconciled = schema(V22 + ['"launch"', '"monitor"']) + "pub fn migrate() { reconcile(); }"

    def setUp(self):
        layouts = {
            schema(V22): "Studio_v22", self.launch: "T191_launch_v23",
            self.monitor: "T186_monitor_v23", self.consent: "T198_consent_v23",
            self.reconciled: "T234_reconciled_v24",
        }
        fingerprints = {hashlib.sha256(s.encode()).hexdigest(): name for s, name in layouts.items()}
        known = patch.dict(check.KNOWN_SCHEMAS, fingerprints, clear=True)
        known.start()
        self.addCleanup(known.stop)
        self.trio = [("one", A, self.launch), ("two", B, self.monitor), ("three", C, self.consent)]
        self.combined = ("four", D, self.reconciled)

    def test_recognized_reconciliation_does_not_clear_collision(self):
        code, report = run(*self.trio)
        slot, = report["migrations"]
        self.assertEqual((code, slot["assessment"], len(slot["variants"])), (1, "known_v23_collision", 3))
        code, report = run(*self.trio, self.combined)
        self.assertEqual((code, report["status"], report["shared_through"]), (1, "conflict", 22))
        self.assertIs(report["upgrade_tested"], False)
        v23, v24 = report["migrations"]
        self.assertEqual(v23["assessment"], "known_v24_reconciliation")
        self.assertEqual(v23["variants"][0]["owners"], ["one", "four"])
        self.assertEqual(v23["variants"][1]["sha256"], v24["variants"][0]["sha256"])

    def test_sequential_static_match_is_not_an_upgrade_test(self):
        code, report = run(self.trio[0], self.combined)
        self.assertEqual((code, report["shared_through"]), (0, 23))
        self.assertIs(report["upgrade_tested"], False)
        self.assertEqual(report["candidates"]["four"]["known_layout"], "T234_reconciled_v24")

    def test_mutated_standard_runner_layout_stays_a_conflict(self):
        changed = self.consent.replace("consent", "consent2")
        code, report = run(*self.trio[:2], ("T198", C, changed), self.combined)
        self.assertEqual((code, report["migrations"][0]["assessment"]), (1, "unknown_collision"))
        self.assertIsNone(report["candidates"]["T198"]["known_layout"])

    def test_exact_bytes_required_for_custom_runners(self):
        for source, old, new in ((self.launch, "launch", "Launch"), (self.monitor, "monitor", "Monitor"),
                                 (self.reconciled, "monitor", "Monitor"),
                                 (self.reconciled, "reconcile", "reconcile2"),
                                 (self.reconciled, "\n", "\r\n")):
            with self.subTest(old=old):
                changed = source.replace(old, new, 1)
                code, report = run(*self.trio, ("T234", D, changed))
                self.assertEqual((code, report["status"], report["shared_through"]), (2, "unknown", None))
                self.assertEqual(report["migrations"][0]["assessment"], "unknown_collision")
                record = report["candidates"]["T234"]
                self.assertIn("error", record)
                self.assertIsNone(record["known_layout"])
                self.assertEqual(record["schema_sha256"], hashlib.sha256(changed.encode()).hexdigest())

    def test_known_runner_does_not_bypass_prefix_or_base_checks(self):
        code, report = run(self.trio[0], self.combined, base=self.monitor)
        self.assertEqual(code, 2)
        self.assertIn("v23 changed", report["candidates"]["four"]["error"])
        code, report = run(self.trio[0], self.combined, base=schema(V22) + "\n")
        self.assertEqual(code, 2)
        self.assertIn("runner differs", report["candidates"]["four"]["error"])


class Schema(unittest.TestCase):
    def test_mixed_literals_and_misleading_comments(self):
        sql = '\nSELECT "quoted", \'];\', \'//\', \'"#\';\n'
        source = schema(['// 47: "ignored",\n// continued\nr##"' + sql + '"##', '"SELECT 2;"'])
        entries, _ = check.migrations(source)
        self.assertEqual(entries, [sql, "SELECT 2;"])

    def test_unsupported_arrays_never_skip_a_slot(self):
        one = schema(['"a"'])
        for source in (one + one, "/*\n" + one + "*/", one[:-3], one + "];",
                       schema(['"a" "b"']), schema(['"a"', 'concat!("b")', '"c"']),
                       schema(['r#"unfinished"']), schema([r'"a\nb"']), schema(['""']),
                       one + "pub fn migrate() { run_other_array() }"):
            with self.subTest(source=source), self.assertRaises(ValueError):
                check.migrations(source)


class ObjectReads(unittest.TestCase):
    def test_revision_expressions_and_abbreviations_never_reach_git(self):
        with patch.object(check, "git") as git:
            for revision in ("main", A[:12], A + "^", A + ":file", "--help", A + "\n"):
                with self.assertRaises(ValueError):
                    check.read_schema(revision)
            git.assert_not_called()

    def test_missing_noncommit_or_unsupported_blob(self):
        commit = f"{A} commit\n".encode()
        for result in ([b"missing\n"], [f"{A} tag\n".encode()], [commit, b""],
                       [commit, f"120000 blob {B} 4\t{check.SCHEMA}\n".encode()],
                       [commit, f"100644 blob {B} 999999\t{check.SCHEMA}\n".encode()]):
            with patch.object(check, "git", side_effect=result), self.assertRaises(ValueError):
                check.read_schema(A)

    def test_only_offline_object_reads(self):
        with patch("check.subprocess.run") as execute:
            execute.side_effect = [
                Mock(stdout=data) for data in
                (f"{A} commit\n".encode(), f"100644 blob {B} 4\t{check.SCHEMA}\n".encode(), b"test")
            ]
            self.assertEqual(check.read_schema(A), "test")
        for call, command in zip(execute.call_args_list, ["cat-file", "ls-tree", "cat-file"]):
            self.assertIn(command, call.args[0])
            self.assertIn("--no-lazy-fetch", call.args[0])
            self.assertIn("--no-replace-objects", call.args[0])
            self.assertEqual(call.kwargs["env"]["GIT_ALLOW_PROTOCOL"], "")
            self.assertFalse(call.kwargs.get("shell"))
