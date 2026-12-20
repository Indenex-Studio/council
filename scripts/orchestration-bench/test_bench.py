import unittest

from bench import CASES, CONFIGS, LIMITS, PERMISSIONS, contract, import_trace, run, table


class BenchTests(unittest.TestCase):
    def setUp(self):
        self.args = ("parallel_sonnet", "parallel", "warm")
        self.event = dict(plan=contract(*self.args), permissions=PERMISSIONS, status="verified",
                          runs=1, workers=2, retries=0, elapsed_ms=100, worker_ms=150,
                          context_bytes=500, escapes=0, result={"left": 6, "right": 9})

    def test_equivalent_inputs(self):
        for kind in CASES:
            cold = run(kind, "cold", 0, "none", 0)
            self.assertEqual(cold["status"], "verified")
            for config in CONFIGS:
                self.assertEqual(cold["fixture"], contract(config, kind, "warm")["fixture"])

    def test_faults(self):
        fixed = run("bug", "warm", 1, "correction", 0)
        self.assertEqual((fixed["status"], fixed["reviews"], fixed["defects"]), ("verified", 2, 1))
        self.assertLessEqual(fixed["first_useful_ms"], fixed["verified_ms"])
        for fault in ("failed", "abandoned"):
            row = run("bug", "warm", 1, fault, 0)
            self.assertEqual(row["status"], fault)
            self.assertIsNone(row["verified_ms"])
            with self.assertRaises(ValueError):
                table([dict(row, verified_ms=1)])

    def test_limits(self):
        for key, cap in LIMITS.items():
            for value in (None, -1, True, cap+1):
                with self.assertRaises(ValueError):
                    import_trace(dict(self.event, **{key: value}), *self.args)
        for change in [dict(permissions=["write"]), dict(plan={}), dict(worker_ms=201),
                       dict(first_useful_ms=101), dict(workers=1), dict(usage_pct=101)]:
            with self.assertRaises(ValueError):
                import_trace({**self.event, **change}, *self.args)

    def test_acceptance(self):
        for change in [dict(result={}), dict(escapes=None), dict(escapes=1),
                       dict(result={"left": 6, "right": 9, "extra": 1})]:
            row = import_trace({**self.event, **change}, *self.args)
            self.assertEqual(row["status"], "failed")
            self.assertIsNone(row["verified_ms"])

    def test_observed_only(self):
        row = import_trace(self.event, *self.args)
        self.assertEqual(row["parallel_efficiency"], .75)
        self.assertIsNone(row["input_tokens"])
        self.assertEqual(row["verified_ms"], 100)
        self.event.update(input_tokens=8, output_tokens=0)
        self.assertEqual(import_trace(self.event, *self.args)["output_tokens"], 0)


if __name__ == "__main__":
    unittest.main()
