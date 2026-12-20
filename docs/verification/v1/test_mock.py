"""In-memory execution and independent mock expectations. No real trust provider."""

import hashlib
import json
import unittest
from copy import deepcopy
from dataclasses import replace
from datetime import datetime, timezone
from pathlib import Path

from verify import Evidence, evaluate

NOW = datetime(2026, 12, 19, 10, 30, tzinfo=timezone.utc)
BUILD, TEST, ARTIFACT = "message.build", "message.test", "message.upper"
SOURCE, EXPECTED = b"hello\n", b"HELLO\n"


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def encode(document):
    return json.dumps(document, sort_keys=True, separators=(",", ":")).encode()


def inputs(recipe, dependencies):
    return {
        "source_tree": digest(SOURCE),
        "dependencies": digest(dependencies),
        "environment": digest(b"mock"),
        "toolchain": digest(b"ascii-v1"),
        "flags": digest(b""),
        "recipe": digest(recipe),
    }


def simulate():
    identity = dict(schema_version=1, repository="example/message",
                    source_revision="a" * 40, base_revision="b" * 40,
                    integration_candidate="c" * 40, policy_revision="sha256:" + "1" * 64)
    expected = {BUILD: inputs(b"uppercase", b""), TEST: inputs(b"compare", EXPECTED)}

    def check(key):
        return dict(check_id=key, recipe_version="1", platform="linux-x86_64",
                    input_fingerprint=digest(encode(expected[key])))

    policy = dict(identity, required_checks=[
        dict(check(BUILD), dependencies=[], required_artifacts=[ARTIFACT],
             selection_reason="Message source changed"),
        dict(check(TEST), dependencies=[BUILD], required_artifacts=[],
             selection_reason="Check the generated message"),
    ], exclusions=[dict(check_id="docs.lint", reason="No documentation in this mock project")])

    # Only synthetic executions enter this ledger. No repository file is read.
    output = SOURCE.upper()
    artifact = dict(id=ARTIFACT, digest=digest(output), size_bytes=len(output))

    def run(key, measured, passed, artifacts):
        return dict(identity, **check(key), actual_inputs=measured, artifacts=artifacts,
                    provenance=dict(executor="mock", run_id="run-" + key),
                    outcome="passed" if passed else "failed", duration_ms=1,
                    completed_at="2026-12-19T10:00:00Z", valid_until="2026-12-19T11:00:00Z",
                    failure=None if passed else "Unexpected output")

    results = [
        run(BUILD, inputs(b"uppercase", b""), True, [artifact]),
        run(TEST, inputs(b"compare", output), output == EXPECTED, []),
    ]
    ledger = frozenset(map(encode, results))

    def expected_inputs(key, prerequisites):
        # The consumer must cover the exact artifact being considered today.
        if key == TEST and digest(prerequisites[BUILD][ARTIFACT]) != expected[TEST]["dependencies"]:
            return None
        return expected[key]

    evidence = Evidence(expected_plan=policy, expected_inputs=expected_inputs,
                        authenticates=lambda result: encode(result) in ledger,
                        artifacts={(BUILD, ARTIFACT): output})
    return deepcopy(policy), results, evidence


class MockExecution(unittest.TestCase):
    def setUp(self):
        self.plan, self.results, self.evidence = simulate()

    def decide(self):
        return evaluate(self.plan, self.results, now=NOW, evidence=self.evidence)

    def assert_unusable(self):
        decision = self.decide()
        self.assertEqual(decision["status"], "requires_verification")
        self.assertEqual(decision["reused"], [])

    def test_fixture_matches_simulation(self):
        mock = Path(__file__).with_name("mock")
        self.assertEqual((mock / "message.txt").read_bytes(), SOURCE)
        self.assertEqual(json.loads((mock / "plan.json").read_bytes()), self.plan)

    def test_passed_results_alone_confer_no_trust(self):
        decision = evaluate(self.plan, self.results, now=NOW)
        self.assertEqual(decision["status"], "requires_verification")
        self.assertCountEqual(decision["missing"], [BUILD, TEST])
        self.assertEqual(decision["reused"], [])

    def test_independently_confirmed_pass_in_reverse_result_order(self):
        self.results.reverse()
        decision = self.decide()
        self.assertEqual(decision["status"], "ready")
        self.assertCountEqual(decision["reused"], [BUILD, TEST])
        self.assertEqual(decision["missing"] + decision["invalidated"], [])

    def test_replaying_run_id_after_tampering(self):
        self.results[0]["duration_ms"] += 1
        self.assert_unusable()

    def test_authenticated_run_needs_all_six_matching_inputs(self):
        expected = self.evidence.expected_inputs(BUILD, {})
        for field, original in expected.copy().items():
            with self.subTest(field=field):
                del expected[field]
                self.assert_unusable()
                expected[field] = digest(b"different")
                self.assert_unusable()
                expected[field] = original

    def test_artifact_failure_propagates_even_when_consumer_comes_first(self):
        self.plan["required_checks"].reverse()
        self.evidence.expected_plan["required_checks"].reverse()
        self.evidence.artifacts.clear()
        self.assert_unusable()
        self.evidence.artifacts[BUILD, ARTIFACT] = b"OTHER\n"
        self.assert_unusable()

    def test_consumer_cannot_reuse_old_output_with_new_authenticated_build(self):
        changed = b"OTHER\n"
        producer = self.results[0]
        producer["provenance"]["run_id"] = "second-build"
        producer["artifacts"][0]["digest"] = digest(changed)
        ledger = frozenset(map(encode, self.results))
        self.evidence = replace(self.evidence, artifacts={(BUILD, ARTIFACT): changed},
                                authenticates=lambda result: encode(result) in ledger)
        decision = self.decide()
        self.assertEqual(decision["status"], "requires_verification")
        self.assertEqual(decision["reused"], [BUILD])
        self.assertEqual(decision["invalidated"], [TEST])

    def test_policy_prevents_silent_dependency_removal(self):
        self.plan["required_checks"][1]["dependencies"] = []
        self.assertEqual(self.decide()["status"], "blocked")
