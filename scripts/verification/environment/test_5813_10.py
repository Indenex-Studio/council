"""Freshness boundaries for an otherwise matching runner inventory."""
import unittest

from suitability import assess
from test_suitability import encode, requirements


MATCHED = {"status": "suitable", "reason": "matched"}
NOT_FRESH = {"status": "unknown", "reason": "not_fresh"}


class SuitabilityBoundaryTests(unittest.TestCase):
    def advice(self, *, now, max_age, expires_at):
        request = requirements()
        raw = encode(dict(request, observed_at=100, expires_at=expires_at))
        return assess(request, raw, authenticate=lambda data: data == raw,
                      now=now, max_age=max_age)

    def test_observation_and_one_second_ttl_are_inclusive(self):
        for now, expected in ((99, NOT_FRESH), (100, MATCHED), (101, MATCHED), (102, NOT_FRESH)):
            with self.subTest(now=now):
                self.assertEqual(self.advice(now=now, max_age=1, expires_at=110), expected)

    def test_expiry_wins_at_exact_maximum_age(self):
        for expires_at, expected in ((109, NOT_FRESH), (110, NOT_FRESH), (111, MATCHED)):
            with self.subTest(expires_at=expires_at):
                self.assertEqual(self.advice(now=110, max_age=10, expires_at=expires_at), expected)

    def test_expiry_equal_to_observation_is_an_invalid_inventory(self):
        self.assertEqual(self.advice(now=100, max_age=1, expires_at=100),
                         {"status": "unknown", "reason": "invalid_inventory"})


if __name__ == "__main__":
    unittest.main()
