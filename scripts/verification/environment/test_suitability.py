"""Synthetic, in-memory pre-launch inventory checks. No worker or tool runs."""
from copy import deepcopy
import json
import unittest

from suitability import assess


def requirements(kind="receipt-harness"):
    tools = {"cargo", "rustc", "cc"}
    names = {"manifest", "lock"}
    if kind == "receipt-harness":
        tools |= {"git", "printf"}
        names = {"original_lock", "reduced_lock", "manifest", "harness", "sources", "offline_index"}
    elif kind == "npm":
        tools = {"node", "npm"}
    inputs = {name: "a" * 64 for name in names}
    for i in range(36 if kind == "receipt-harness" else 1):
        inputs[f"archive:fixture{i}-1.0.0"] = f"{i:0128x}" if kind == "npm" else f"{i:064x}"
    return {
        "kind": kind, "runner": "first", "project": "council", "trust_domain": "fixture",
        "target": "x86_64-unknown-linux-gnu", "runner_image_sha256": "b" * 64,
        "policy_sha256": "c" * 64, "inputs": inputs,
        "tools": {k: {"version": "9.7" if k == "printf" else "1.0.0", "sha256": "d" * 64}
                  for k in tools},
    }


def encode(doc):
    return json.dumps(doc, sort_keys=True).encode()


class SuitabilityTests(unittest.TestCase):
    def setUp(self):
        self.request = requirements()
        self.facts = dict(deepcopy(self.request), observed_at=90, expires_at=120)

    def check(self, reason, status="unknown", **overrides):
        # Stand-in for an out-of-band trust decision on *exactly* these bytes.
        raw = encode(self.facts)
        options = dict(authenticate=lambda data: data == raw, now=100, max_age=10)
        options.update(overrides)
        result = assess(self.request, raw, **options)
        self.assertEqual((result["status"], result["reason"]), (status, reason), result)
        return result

    def test_fresh_exact_match(self):
        for kind in ("rust", "npm", "receipt-harness"):
            with self.subTest(kind=kind):
                self.request = requirements(kind)
                self.facts = dict(deepcopy(self.request), observed_at=90, expires_at=120)
                self.assertEqual(self.check("matched", "suitable"),
                                 {"status": "suitable", "reason": "matched"})

    def test_untrusted_and_tampered_bytes(self):
        def unavailable(_):
            raise OSError("private verifier detail")

        for verifier in (None, True, lambda _: 1, lambda _: False, unavailable):
            self.assertEqual(self.check("unauthenticated", authenticate=verifier),
                             {"status": "unknown", "reason": "unauthenticated"})
        original = encode(self.facts)
        self.facts["trusted"] = True
        self.check("unauthenticated", authenticate=lambda data: data == original)
        self.check("invalid_inventory")

    def test_no_inventory_or_verifier_never_suggests_a_runner(self):
        for data, reason in ((None, "missing_inventory"), (encode(self.facts), "unauthenticated")):
            result = assess(self.request, data, now=100, max_age=10)
            self.assertEqual(result, {"status": "unknown", "reason": reason})

    def test_invalid_and_unbounded_input(self):
        raw = encode(self.facts)
        for data in (bytearray(raw), b" ", b"\xff", b"x" * (1 + (1 << 20)),
                     b'{"runner":"first",' + raw[1:], b"NaN", b"[" * 2000):
            result = assess(self.request, data, authenticate=lambda b: b == data, now=100, max_age=10)
            self.assertEqual(result, {"status": "unknown", "reason": "invalid_inventory"})

    def test_stale_future_expired_and_invalid_clocks(self):
        self.facts["tools"]["cargo"] = None
        self.check("not_fresh", now=89)
        self.check("not_fresh", now=101)
        self.check("not_fresh", now=120, max_age=60)
        self.check("invalid_request", max_age=0)
        self.check("invalid_request", now=True)
        self.facts["observed_at"] = False
        self.check("invalid_inventory")

    def test_scope_mismatch_cannot_exclude_a_runner(self):
        self.facts["tools"]["cargo"] = None
        for key in ("runner", "project", "trust_domain"):
            self.facts[key] = "other"
            self.check("scope_mismatch")
            self.facts[key] = self.request[key]

    def test_absence_is_distinct_from_incomplete_evidence(self):
        for group, key in (("tools", "cargo"), ("inputs", "offline_index"),
                           ("inputs", "archive:fixture0-1.0.0")):
            pins = self.facts[group]
            pins[key] = None
            name = group[:-1]
            self.assertEqual(self.check("missing_" + name, "unsuitable")[name], key)
            del pins[key]
            self.check("invalid_inventory")
            pins[key] = self.request[group][key]

    def test_known_mismatches(self):
        for key in ("target", "runner_image_sha256", "policy_sha256"):
            self.facts[key] = "other" if key == "target" else "1" * 64
            self.check(key.removesuffix("_sha256") + "_mismatch", "unsuitable")
            self.facts[key] = self.request[key]
        for key, value in (("version", "2.0.0"), ("sha256", "2" * 64)):
            self.facts["tools"]["rustc"][key] = value
            self.check("tool_mismatch", "unsuitable")
            self.facts["tools"]["rustc"][key] = self.request["tools"]["rustc"][key]
        self.facts["inputs"]["archive:fixture2-1.0.0"] = "3" * 64
        self.check("input_mismatch", "unsuitable")

    def test_receipt_shape_and_archive_identity(self):
        for group in ("tools", "inputs"):
            for key in list(self.request[group]):
                pin = self.request[group].pop(key)
                self.check("invalid_request")
                self.request[group][key] = pin
        inputs = self.facts["inputs"]
        inputs["archive:other-1.0.0"] = inputs.pop("archive:fixture1-1.0.0")
        self.check("different_input_set")
        self.request["inputs"]["archive:fixture1-1.0.0"] = "0" * 64
        self.check("invalid_request")


if __name__ == "__main__":
    unittest.main()
