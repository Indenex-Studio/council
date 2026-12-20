"""Replay only the bundled synthetic verification v1 corpus, entirely in memory."""

from datetime import datetime
import hashlib
import json
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from verify import Evidence, Invalid, decode, evaluate, validate


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def receipt(result):
    # All fixture keys and strings are ASCII. Include every field and preserve arrays.
    return digest(json.dumps(result, sort_keys=True, separators=(",", ":")).encode())


def documents(folder, kind):
    docs = {}
    for path in (HERE / folder).glob("*.json"):
        doc = decode(path.read_bytes())
        validate(kind, doc)
        docs[path.stem] = doc
    return docs


def result_record(raw):
    try:
        record = decode(raw)
    except Invalid:
        return "decode_error", None  # Same malformed member sentinel as verify.main.
    try:
        validate("result", record)
    except Invalid:
        return "invalid", record
    return "valid", record


def simulate(suite, case, plans):
    # Fixed test receipts are separate from the submitted results. Never use
    # this simulation to authenticate a project, runner or real execution.
    receipts = {suite["simulated_receipts"][key] for key in case["receipts"]}
    data = case["artifact_utf8"]
    artifacts = {} if data is None else {("message.build", "message.upper"): data.encode()}

    def inputs(check, prerequisites):
        expected = suite["expected_inputs"][check]
        if check == "message.test":
            actual = prerequisites["message.build"]["message.upper"]
            if digest(actual) != expected["dependencies"]:
                return None
        return expected

    return Evidence(expected_plan=plans[case["current_plan"]], expected_inputs=inputs,
                    authenticates=lambda r: receipt(r) in receipts, artifacts=artifacts)


class Conformance(unittest.TestCase):
    def test_vectors(self):
        suite = decode((HERE / "vectors.json").read_bytes())
        self.assertEqual(suite["contract_commit"], "8190d326fa1348724210f754a79a8094839ee63b")
        plans = documents("plans", "plan")
        decisions = documents("decisions", "decision")
        raw = {p.stem: p.read_bytes() for p in (HERE / "results").glob("*.json")}
        self.assertTrue(raw.keys().isdisjoint(suite["raw_utf8"]))
        raw.update({key: text.encode() for key, text in suite["raw_utf8"].items()})
        self.assertEqual(raw.keys(), suite["result_validation"].keys())
        records = {}
        for key, data in raw.items():
            state, records[key] = result_record(data)
            self.assertEqual(state, suite["result_validation"][key], key)
        for key, expected in suite["simulated_receipts"].items():
            self.assertEqual(receipt(records[key]), expected, key)

        cases = suite["cases"]
        self.assertEqual(len(cases), 25)
        self.assertEqual(len({case["id"] for case in cases}), len(cases))
        self.assertEqual({case["expected"] for case in cases}, decisions.keys())
        self.assertEqual({key for case in cases for key in case["results"]}, records.keys())
        for case in cases:
            with self.subTest(case=case["id"]):
                self.assertLessEqual(len(case["results"]), 3)
                results = [records[key] for key in case["results"]]
                now = datetime.fromisoformat(case["now"].replace("Z", "+00:00"))
                decision = evaluate(plans[case["plan"]], results, now=now,
                                    evidence=simulate(suite, case, plans))
                validate("decision", decision)
                self.assertEqual(decision, decisions[case["expected"]])
        print(f"Replayed {len(cases)} vectors against {len(decisions)} expected decisions.")


if __name__ == "__main__":
    unittest.main()
