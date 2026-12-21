"""Wire decoding ahead of schema validation, on both published sides.

The same malformed bytes are given to the T199 decoder and, where the wire
format has a counterpart, to the T214 shadow request reader. A plain
`json.loads` stands in for a reader that skips the published decoder.
"""

from contextlib import redirect_stderr, redirect_stdout
import importlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

from test_contract import ADAPTER, T199, T214, V1, Boundary, blob

VERSION = b'"schema_version": 1,'
# Number tokens that are not the integer 1 on the wire but equal it once parsed.
# The last one is not 1 at all. Binary floating point rounds it to exactly 1.
EQUAL_TO_ONE = (b"1.0", b"1.00", b"1e0", b"1E0", b"1.0e0", b"10e-1", b"0.1e1",
                b"0.999999999999999999")
OTHER_NUMBERS = (b"1.5", b"0.9999", b"-0.0", b"1e400", b"NaN", b"Infinity")
NOT_JSON = (b"01", b"+1", b"1.", b".1", b"0x1", b"1_0")


def swap(raw, old, new):
    assert raw.count(old) == 1
    return raw.replace(old, new)


class Decoder(Boundary):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.raw = blob(T214, ADAPTER + "examples/plan.json")
        cls.raw_result = json.dumps(cls.result(cls, "remote.dispatch"), indent=2).encode()

    def refused(self, raw):
        with self.assertRaises(self.v.Invalid):
            self.v.decode(raw)

    def cli(self, *files):
        """Run the published CLI on in-memory files. Returns exit code and stdout."""
        out, err = io.StringIO(), io.StringIO()
        command = ["decide"] if len(files) > 1 else ["validate", "plan"]
        names = [f"file-{index}" for index in range(len(files))]
        with patch("pathlib.Path.read_bytes", side_effect=list(files)), \
                redirect_stdout(out), redirect_stderr(err):
            code = self.v.main([*command, *names])
        self.assertNotIn("sha256", err.getvalue())
        return code, out.getvalue()


class VersionToken(Decoder):
    def test_noninteger_version_is_refused_by_the_decoder_alone(self):
        self.assertEqual(self.v.decode(self.raw), self.plan)
        for token in EQUAL_TO_ONE:
            wire = swap(self.raw, VERSION, b'"schema_version": ' + token + b",")
            with self.subTest(token=token):
                self.refused(wire)
                self.assertEqual(self.cli(wire), (2, ""))
                # The exact boundary. Past the decoder the value equals 1, so the
                # schema, the graph checks and the observer all accept the plan.
                loose = json.loads(wire)
                self.assertIsInstance(loose["schema_version"], float)
                self.assertTrue(self.v.VALIDATORS["plan"].is_valid(loose))
                self.v.validate("plan", loose)
                decision = self.v.evaluate(loose, [], now=self.now())
                self.v.validate("decision", decision)
                self.assertIsInstance(decision["schema_version"], float)
                # Still conservative. Nothing is reused without evidence.
                self.assertEqual((decision["status"], decision["missing"]),
                                 ("requires_verification", self.ids))

    def test_other_number_tokens_fail_at_both_layers(self):
        for token in OTHER_NUMBERS + NOT_JSON:
            wire = swap(self.raw, VERSION, b'"schema_version": ' + token + b",")
            with self.subTest(token=token):
                self.refused(wire)
                self.assertEqual(self.cli(wire), (2, ""))
                try:
                    loose = json.loads(wire)
                except ValueError:
                    self.assertIn(token, NOT_JSON)
                    continue
                self.assertIn(token, OTHER_NUMBERS)
                self.assertFalse(self.v.VALIDATORS["plan"].is_valid(loose))

    def test_float_tokens_in_result_integers(self):
        good = self.v.decode(self.raw_result)
        self.v.validate("result", good)
        for field, old in (("schema_version", b'"schema_version": 1,'),
                           ("duration_ms", b'"duration_ms": 120,')):
            for token in (b"1.0", b"120.0", b"1.2e2"):
                wire = swap(self.raw_result, old, f'"{field}": '.encode() + token + b",")
                with self.subTest(field=field, token=token):
                    self.refused(wire)
                    code, out = self.cli(self.raw, wire)
                    self.assertEqual(code, 0)
                    decision = self.v.decode(out.encode())
                    self.assertEqual(decision["status"], "requires_verification")
                    self.assertEqual((decision["reused"], decision["invalidated"],
                                      decision["missing"]), ([], self.ids, []))

    @staticmethod
    def now():
        from test_contract import NOW
        return NOW


class DuplicateFields(Decoder):
    def test_duplicate_plan_fields_are_refused_by_the_decoder_alone(self):
        last = self.plan["required_checks"][-1]["check_id"]
        self.assertEqual(last, "release.verify")
        repeats = {
            "identical version": (VERSION, VERSION + b' "schema_version": 1,'),
            "version 2 then 1": (VERSION, b'"schema_version": 2, "schema_version": 1,'),
            "candidate replaced": (
                b'"integration_candidate":',
                b'"integration_candidate": "' + b"d" * 40 + b'", "integration_candidate":'),
            "selection emptied then restored": (
                b'"required_checks":', b'"required_checks": [], "required_checks":'),
            "check renamed inside the array": (
                b'"check_id": "release.verify",',
                b'"check_id": "docs.lint", "check_id": "release.verify",'),
        }
        for label, (old, new) in repeats.items():
            wire = swap(self.raw, old, new)
            with self.subTest(duplicate=label):
                self.refused(wire)
                self.assertEqual(self.cli(wire), (2, ""))
                # The exact boundary. A plain parser keeps the last value silently,
                # after which no schema or observer rule can see the repeat.
                loose = json.loads(wire)
                self.assertEqual(loose, self.plan)
                self.v.validate("plan", loose)

    def test_last_value_wins_could_shrink_the_selection_without_the_decoder(self):
        # Append a second, shorter selection. Only the decoder notices the first.
        short = json.dumps(self.plan["required_checks"][:1]).encode()
        wire = swap(self.raw, b'"exclusions": []', b'"exclusions": [], "required_checks": ' + short)
        self.refused(wire)
        self.assertEqual(self.cli(wire), (2, ""))
        loose = json.loads(wire)
        self.assertEqual([c["check_id"] for c in loose["required_checks"]], self.ids[:1])
        self.v.validate("plan", loose)
        from test_contract import NOW
        decision = self.v.evaluate(loose, [], now=NOW)
        self.assertEqual((decision["status"], decision["missing"]),
                         ("requires_verification", self.ids[:1]))

    def test_duplicate_result_fields_invalidate_the_batch(self):
        repeats = {
            "failed then passed": (b'"outcome": "passed",',
                                   b'"outcome": "failed", "outcome": "passed",'),
            "identical outcome": (b'"outcome": "passed",',
                                  b'"outcome": "passed", "outcome": "passed",'),
            "nested executor": (b'"executor": "fixture",',
                                b'"executor": "trusted", "executor": "fixture",'),
            "nested measured input": (b'"source_tree":', b'"source_tree": null, "source_tree":'),
        }
        for label, (old, new) in repeats.items():
            wire = swap(self.raw_result, old, new)
            with self.subTest(duplicate=label):
                self.refused(wire)
                self.v.validate("result", json.loads(wire))  # invisible after loose parsing
                for batch in ((wire,), (self.raw_result, wire), (wire, self.raw_result)):
                    code, out = self.cli(self.raw, *batch)
                    self.assertEqual(code, 0)
                    decision = self.v.decode(out.encode())
                    self.assertEqual(decision["status"], "requires_verification")
                    self.assertEqual((decision["reused"], decision["invalidated"],
                                      decision["missing"]), ([], self.ids, []))


class ShadowRequest(Decoder):
    """The adapter side reads one wire document, its council.shadow.v1 request."""

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        base = "/dev/shm" if os.access("/dev/shm", os.W_OK) else None
        scratch = tempfile.TemporaryDirectory(prefix="council-compat-", dir=base)
        cls.addClassCleanup(scratch.cleanup)
        modules = ("adapter", "compare", "shadow")
        for name in modules:
            (Path(scratch.name) / f"{name}.py").write_bytes(blob(T214, f"{ADAPTER}{name}.py"))
        saved = {name: sys.modules.pop(name, None) for name in modules}
        path = list(sys.path)

        def restore():
            sys.path[:] = path
            for name, module in saved.items():
                sys.modules.pop(name, None)
                if module is not None:
                    sys.modules[name] = module

        cls.addClassCleanup(restore)
        sys.path.insert(0, scratch.name)
        with patch.object(sys, "dont_write_bytecode", True):
            cls.shadow = importlib.import_module("shadow")
        cls.request = blob(T214, ADAPTER + "examples/t208-input.json")

    def deferred(self, raw):
        """The request must be refused before any Git inspection or planning."""
        refuse = AssertionError("No Git access is expected")
        with patch.object(self.shadow.adapter, "git", side_effect=refuse), \
                patch.object(self.shadow, "inspect", side_effect=refuse):
            report = self.shadow.observe(["--repo", "unused"], io.BytesIO(raw))
        self.assertIsNone(report["plan"])
        self.assertIsNone(report["verified_tree"])
        self.assertTrue(report["deferred"])
        self.assertEqual(report["required_checks"], self.ids)
        self.assertEqual(report["evidence"]["authenticated"], [])
        self.assertEqual(report["fallback"],
                         {"required": True, "authority": "existing_ci_and_review"})
        for kind in ("plan", "result", "decision"):
            self.invalid(kind, report)
        return report["reason"]

    def test_published_request_is_read_by_both_decoders(self):
        doc, synthetic = self.shadow.request(io.BytesIO(self.request))
        expected = self.v.decode(self.request)
        self.assertEqual(expected.pop("contract"), self.shadow.CONTRACT)
        self.assertEqual(expected.pop("t219"), synthetic)
        self.assertEqual(doc, expected)

    def test_noninteger_or_unknown_contract_token(self):
        contract = b'"contract": "council.shadow.v1",'
        for token in (b"1", b"1.0", b"1e0", b"null", b"true", b'["council.shadow.v1"]',
                      b'"council.shadow.v2"', b'"council.shadow.v1 "', b'"v1"', b"NaN"):
            wire = swap(self.request, contract, b'"contract": ' + token + b",")
            with self.subTest(token=token):
                self.assertIn(self.deferred(wire), (
                    "Invalid contract, repository or fixture.",
                    "Invalid shadow request or local input."))
        # A v1 plan version field does not turn a request into a known contract.
        wire = swap(self.request, contract, b'"schema_version": 1,')
        self.assertEqual(self.deferred(wire), "Invalid contract, repository or fixture.")
        self.deferred(swap(self.request, contract, contract + b' "schema_version": 1,'))

    def test_float_tokens_in_request_fields(self):
        pin = b'"git_tree": "385db68ae4b73be71bec5010d9935b480f521e1c"'
        for token in (b"1.0", b"1e0", b"385", b"null"):
            wire = swap(self.request, pin, b'"git_tree": ' + token)
            with self.subTest(token=token):
                self.assertEqual(self.deferred(wire), "Missing or invalid Git pin.")
                # T199 refuses float tokens anywhere, before any field is read.
                if b"." in token or b"e" in token:
                    self.refused(wire)

    def test_duplicate_request_fields(self):
        contract = b'"contract": "council.shadow.v1",'
        repeats = {
            "identical contract": (contract, contract + b" " + contract),
            "unknown then known contract": (contract, b'"contract": "x", ' + contract),
            "candidate replaced": (
                b'"integration_candidate":',
                b'"integration_candidate": "' + b"d" * 40 + b'", "integration_candidate":'),
            "observations repeated": (b'"t219": []', b'"t219": [], "t219": []'),
            "nested status": (b'"t219": []',
                              b'"t219": [{"status": "error", "status": "passed"}]'),
        }
        for label, (old, new) in repeats.items():
            wire = swap(self.request, old, new)
            with self.subTest(duplicate=label):
                self.assertEqual(json.loads(wire).keys(), json.loads(self.request).keys())
                self.assertEqual(self.deferred(wire), "Invalid shadow request or local input.")
                self.refused(wire)  # Both published decoders agree on duplicates.

    def test_decoders_differ_only_on_float_tokens_that_carry_no_authority(self):
        # T219 items may hold extra members. The adapter reads only the status
        # and marks it synthetic, so a float there is tolerated, not trusted.
        wire = swap(self.request, b'"t219": []',
                    b'"t219": [{"status": "passed", "duration": 1.5}]')
        self.refused(wire)
        doc, synthetic = self.shadow.request(io.BytesIO(wire))
        self.assertEqual(synthetic, [{"source": "T219", "reported_status": "passed",
                                      "candidate_bound": False}])
        self.assertNotIn("t219", doc)


del Boundary, Decoder  # Only the concrete classes are collected.
