"""Wire, CLI and aggregate regression tests. No scratch files or live checks."""

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from dataclasses import replace
from datetime import datetime, timedelta
from io import StringIO
from itertools import permutations
import json
import unittest
from unittest.mock import patch

from test_mock import BUILD, TEST, NOW, digest, encode, simulate
from verify import ROOT, VALIDATORS, Invalid, decode, evaluate, main, validate


def example(kind):
    return decode((ROOT / "examples" / f"{kind}.json").read_bytes())


class Wire(unittest.TestCase):
    def test_standalone_schemas_and_supplied_examples(self):
        for kind, validator in VALIDATORS.items():
            validator.check_schema(validator.schema)
            doc = example(kind)
            validate(kind, doc)
            for field in doc:
                incomplete = doc.copy()
                del incomplete[field]
                with self.subTest(kind=kind, omitted=field), self.assertRaises(Invalid):
                    validate(kind, incomplete)
            for extra in ({"trusted": True}, {"schema_version": 2}, {"schema_version": True}):
                with self.assertRaises(Invalid):
                    validate(kind, doc | extra)
        decision = evaluate(example("plan"), [example("result")], now=NOW)
        self.assertEqual(decision, example("decision"))

    def test_malformed_json(self):
        for raw in (b"{", b"{}{}", b'{"a":{"x":0,"x":1}}', b'"\xff"', b'"\\ud800"',
                    b"NaN", b"Infinity", b"-1e-9999", b"1.00000000000000001"):
            with self.subTest(raw=raw), self.assertRaises(Invalid):
                decode(raw)

    def test_result_field_types_and_syntax(self):
        result = example("result")
        validate("result", result | {"source_revision": "f" * 64})
        for field, invalid in {
            "source_revision": ["abcd123", "sha1:" + "f" * 40, "g" * 40, "f" * 40 + "\n"],
            "input_fingerprint": ["1" * 64, "sha256:abcd", "sha256:" + "z" * 64],
            "check_id": ["", "core test"],
            "provenance": [{"executor": "test"}, dict(result["provenance"], trusted=True)],
            "outcome": ["success", None],
            "duration_ms": [-1, True, 1.5],
            "artifacts": [["binary"], [{"id": "x", "digest": digest(b""), "size_bytes": -1}]],
            "failure": [True, {"message": "logs"}],
            "completed_at": ["2026-02-30T01:00:00Z", "2026-12-19T09:00:00",
                             "2026-12-19T09:00:00+01:00", result["valid_until"]],
        }.items():
            for value in invalid:
                with self.subTest(field=field, value=value), self.assertRaises(Invalid):
                    validate("result", result | {field: value})
        for field in result["actual_inputs"]:
            incomplete = deepcopy(result)
            del incomplete["actual_inputs"][field]
            with self.assertRaises(Invalid):
                validate("result", incomplete)

    def test_schema_alone_rejects_contradictions(self):
        result = example("result")
        decision = dict(example("decision"), status="ready", reused=["core.test"], missing=[],
                        reasons=[])
        self.assertTrue(VALIDATORS["decision"].is_valid(decision))
        self.assertTrue(VALIDATORS["result"].is_valid(dict(result, outcome="failed", failure="x")))
        for kind, doc in (
            ("decision", dict(decision, reused=[])),
            ("decision", dict(decision, missing=["other"])),
            ("decision", dict(decision, invalidated=["other"])),
            ("result", dict(result, failure="redacted")),
        ):
            with self.subTest(doc=doc):
                self.assertFalse(VALIDATORS[kind].is_valid(doc))
                with self.assertRaises(Invalid):
                    validate(kind, doc)

    def test_utc_fraction_width_and_parser_portability(self):
        result = example("result")
        for suffix in ("Z", "+00:00"):
            for width in range(7):
                digits = "123456"[:width]
                fraction = "." + digits if digits else ""
                stamps = [f"2026-12-19T{hour}:00:00" for hour in (10, 11)]
                start, end = [s + fraction + suffix for s in stamps]
                doc = dict(result, completed_at=start, valid_until=end)
                with self.subTest(start=start), patch("verify.datetime", wraps=datetime) as parser:
                    validate("result", doc)
                    # Verify exactly what reaches fromisoformat, even on more permissive Python.
                    self.assertEqual([c.args[0] for c in parser.fromisoformat.call_args_list],
                                     [f"{s}.{digits.ljust(6, '0')}+00:00" for s in stamps])
                    self.assertEqual(doc["completed_at"], start)
            for fraction in (".", ".1234567"):
                for field in ("completed_at", "valid_until"):
                    value = result[field][:-1] + fraction + suffix
                    doc = result | {field: value}
                    self.assertFalse(VALIDATORS["result"].is_valid(doc))
                    with self.assertRaises(Invalid):
                        validate("result", doc)

    def test_plan_and_decision_shapes(self):
        plan, _, _ = simulate()
        build = plan["required_checks"][0]
        for override in ({"dependencies": [TEST, TEST]}, {"required_artifacts": [{"id": "x"}]},
                         {"selection_reason": " "}, {"check_id": ""}):
            with self.assertRaises(Invalid):
                validate("plan", plan | {"required_checks": [build | override]})
        with self.assertRaises(Invalid):
            validate("plan", plan | {"exclusions": ["docs.lint"]})
        for override in ({"status": "passed"}, {"status": "ready"}, {"reasons": [{}]},
                         {"reused": ["core.test"]}, {"missing": [{"check_id": "core.test"}]}):
            with self.assertRaises(Invalid):
                validate("decision", example("decision") | override)

    def test_no_decision_for_an_incomplete_plan(self):
        for field in ("integration_candidate", "input_fingerprint"):
            plan = example("plan")
            target = plan if field in plan else plan["required_checks"][0]
            del target[field]
            self.assertFalse(VALIDATORS["plan"].is_valid(plan))
            out = StringIO()
            with patch("pathlib.Path.read_bytes", return_value=encode(plan)), \
                    redirect_stdout(out), redirect_stderr(StringIO()):
                self.assertEqual(main(["decide", "incomplete"]), 2)
            self.assertEqual(out.getvalue(), "")

    def test_cli_corruption_does_not_leak_content_or_create_approval(self):
        out, err = StringIO(), StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            with patch("pathlib.Path.read_bytes", return_value=b'{"private":'):
                self.assertEqual(main(["decide", "bad-plan"]), 2)
            self.assertEqual(out.getvalue(), "")
            with patch("pathlib.Path.read_bytes",
                       side_effect=[encode(example("plan")), b'{"private":', OSError("private")]):
                self.assertEqual(main(["decide", "plan", "broken", "unreadable"]), 0)
        self.assertNotIn("private", out.getvalue() + err.getvalue())
        self.assertEqual(json.loads(out.getvalue())["status"], "requires_verification")


class Aggregate(unittest.TestCase):
    def setUp(self):
        self.plan, self.results, self.evidence = simulate()

    def observe(self, status="requires_verification", now=NOW):
        decision = evaluate(self.plan, self.results, now=now, evidence=self.evidence)
        validate("decision", decision)
        self.assertEqual(decision["status"], status)
        self.assertCountEqual(decision["reused"] + decision["invalidated"] + decision["missing"],
                              {c["check_id"] for c in self.plan["required_checks"]})
        return decision

    def record_synthetic_run(self):
        # Simulate an authenticated fixture with a deliberately varied outcome or record.
        ledger = frozenset(map(encode, self.results))
        self.evidence = replace(self.evidence, authenticates=lambda r: encode(r) in ledger)

    def test_movement_resets_aggregate_even_with_identical_fingerprints(self):
        self.observe("ready")
        for field in ("source_revision", "base_revision", "integration_candidate"):
            with self.subTest(field=field):
                current = self.evidence.expected_plan
                original = current[field]
                current[field] = "d" * 40
                self.assertEqual(self.observe()["reused"], [])  # Old plan.
                self.plan[field] = current[field]
                self.assertEqual(self.observe()["reused"], [])  # New plan with old results.
                self.plan[field] = current[field] = original

    def test_conflicting_policy_and_selection_block(self):
        for field, value in (("policy_revision", digest(b"new policy")),
                             ("repository", "other/repo"), ("exclusions", []),
                             ("required_checks", self.plan["required_checks"][:1])):
            with self.subTest(field=field), patch.dict(self.plan, {field: value}):
                self.assertEqual(self.observe("blocked")["reused"], [])

    def test_invalid_graphs_block_even_without_trust(self):
        checks, excluded = self.plan["required_checks"], self.plan["exclusions"]
        conflict = {"check_id": BUILD, "reason": "exclude a required check"}
        cases = [{"required_checks": checks * 2}, {"exclusions": excluded * 2},
                 {"exclusions": [conflict]}]
        for dep in (BUILD, TEST, "absent", "docs.lint"):
            cases.append({"required_checks": [checks[0] | {"dependencies": [dep]}, checks[1]]})
        self.evidence = None
        for case in cases:
            with self.subTest(case=case), patch.dict(self.plan, case):
                with self.assertRaises(Invalid):
                    validate("plan", self.plan)
                self.assertEqual(self.observe("blocked")["reused"], [])

    def test_empty_plan_and_missing_results_never_approve(self):
        self.results.clear()
        self.assertEqual(self.observe()["missing"], [BUILD, TEST])
        self.plan["required_checks"] = []
        self.evidence.expected_plan["required_checks"] = []
        self.observe()

    def test_inconclusive_and_failed_executions(self):
        for outcome in ("interrupted", "unknown", "failed"):
            self.results[0].update(outcome=outcome, failure="redacted detail")
            self.record_synthetic_run()
            decision = self.observe("blocked" if outcome == "failed" else "requires_verification")
            self.assertNotIn("redacted detail", json.dumps(decision))
            self.assertEqual(decision["reused"], [])
        self.evidence = None
        self.observe()  # An unauthenticated failure cannot assert a policy block.

    def test_unavailable_provider_requires_verification(self):
        def unavailable(*args):
            raise TimeoutError("private diagnostic")

        for provider in ("authenticates", "expected_inputs"):
            _, _, independent = simulate()
            self.evidence = replace(independent, **{provider: unavailable})
            decision = self.observe()
            self.assertEqual(decision["reused"], [])
            self.assertNotIn("private", json.dumps(decision))

    def test_invalid_result_batches(self):
        build, test = self.results
        for bad in (None, build, dict(build, check_id="extra"), dict(build, trusted=True),
                    dict(build, artifacts=build["artifacts"] * 2)):
            self.results = [build, test, bad]
            self.assertEqual(self.observe()["reused"], [])

    def test_invalid_batches_cannot_mask_a_current_failure(self):
        build, test = self.results
        for index in (0, 1):
            failed = dict((build, test)[index], outcome="failed", failure="redacted")
            self.results = [build, test, failed]
            self.record_synthetic_run()
            required = [failed] if index == 0 else [build, failed]
            extras = [None, {"broken": True}, dict(test, check_id="unplanned"),
                      failed, build, dict(build, duration_ms=99)]
            if index == 1:
                extras.append(test)
            for extra in extras:
                reference = None
                for batch in permutations([*required, extra]):
                    with self.subTest(failed=failed["check_id"], extra=extra):
                        self.results = list(batch)
                        decision = self.observe("blocked")
                        self.assertEqual(decision["reused"], [])
                        self.assertEqual(decision["invalidated"], [BUILD, TEST])
                        if reference is not None:
                            self.assertEqual(decision, reference)
                        reference = decision

    def test_invalid_batch_does_not_promote_an_inapplicable_failure(self):
        build, test = self.results
        failed = dict(test, outcome="failed")
        self.results = [build, test, failed, None]
        self.assertEqual(self.observe()["reused"], [])  # No attestation of the failure.
        for stale in (dict(failed, source_revision="e" * 40),
                      dict(failed, valid_until="2026-12-19T10:30:00Z"),
                      dict(failed, actual_inputs=build["actual_inputs"])):
            self.results = [build, test, stale, None]
            self.record_synthetic_run()
            self.assertEqual(self.observe()["reused"], [])
        self.results = [failed, failed]  # No authenticated prerequisite output.
        self.record_synthetic_run()
        self.assertEqual(self.observe()["reused"], [])

    def test_omitted_unmeasurable_result_is_missing(self):
        build, test = self.results
        self.results = [build]
        decision = self.observe()
        self.assertEqual(decision["reused"], [BUILD])
        self.assertEqual(decision["missing"], [TEST])
        self.results = [test]
        decision = self.observe()
        self.assertEqual(decision["missing"], [BUILD])
        self.assertEqual(decision["invalidated"], [TEST])

    def test_different_check_context_prevents_reuse(self):
        for field, value in (("platform", "other"), ("recipe_version", "2"),
                             ("input_fingerprint", digest(b"other")),
                             ("repository", "other/repo"), ("policy_revision", digest(b"old"))):
            with self.subTest(field=field), patch.dict(self.results[0], {field: value}):
                self.record_synthetic_run()
                self.assertEqual(self.observe()["invalidated"], [BUILD, TEST])

    def test_validity_window_is_half_open(self):
        start, end = NOW - timedelta(minutes=30), NOW + timedelta(minutes=30)
        tick = timedelta(microseconds=1)
        self.observe(now=start - tick)
        self.observe("ready", now=start)
        self.observe("ready", now=end - tick)
        self.observe(now=end)
        self.observe(now=NOW.replace(tzinfo=None))

    def test_missing_artifact_and_size_mismatch(self):
        artifact = self.results[0]["artifacts"][0]
        for records in ([], [dict(artifact, size_bytes=999)]):
            self.results[0]["artifacts"] = records
            self.record_synthetic_run()
            self.assertEqual(self.observe()["invalidated"], [BUILD, TEST])

    def test_missing_prerequisite_propagates_transitively(self):
        last = dict(self.plan["required_checks"][1], check_id="last", dependencies=[TEST])
        for plan in (self.plan, self.evidence.expected_plan):
            plan["required_checks"].insert(0, last)
        self.results = [dict(self.results[1], check_id="last"), self.results[1]]
        self.record_synthetic_run()
        decision = self.observe()
        self.assertEqual(decision["missing"], [BUILD])
        self.assertEqual(decision["invalidated"], ["last", TEST])
