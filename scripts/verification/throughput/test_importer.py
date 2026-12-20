"""Offline importer tests, including the four pinned T191 rows in sample.json."""

import copy
import json
import unittest
from pathlib import Path

from importer import import_runs

SAMPLE = json.loads(Path(__file__).with_name("sample.json").read_text())


def example():
    # Constructed protocol cases only, never provider evidence.
    data = dict(kind="observed", project="p", subscription="plan", runs=[], agents=[],
                roster=[], baseline_window_ms=100, candidate_window_ms=100)
    for side in ("baseline", "candidate"):
        key = dict(config="automatic", category="bug", fixture=SAMPLE[0]["fixture"],
                   phase="cold", injection="none", run_id=side)
        data["runs"].append(dict(key, status="verified", passed=1, tests=1, verified_ms=85,
                                 elapsed_ms=90, escapes=0, workers=1, worker_ms=70, retries=1))
        meters = []
        for i, (start, end) in enumerate(((0, 50), (40, 70))):
            ref = dict(thread_id=side, generation=i + 1)
            data["agents"].append(dict(ref, provider="codex", confirmed_model="fixture-model"))
            meters.append(dict(attempt=i, agents=[ref], verification_ms=5, correction_ids=["r1"],
                               busy_intervals=[dict(slot=0, start_ms=start, end_ms=end)]))
        data["roster"].append(dict(side=side, id="a", run=key, meters=meters))
    return data


class ImportTests(unittest.TestCase):
    def test_repository_probes(self):
        result = import_runs(SAMPLE)
        self.assertEqual(result["kind"], "simulated")
        self.assertIsNone(result["accounting"])
        rows = {r["run"]["injection"]: r for r in result["facts"]}
        self.assertEqual(rows["correction"]["attempts"], 2)
        self.assertEqual(rows["correction"]["latency_ms"], 0.154663)
        self.assertEqual(rows["correction"]["outcome"], "accepted")
        self.assertIsNone(rows["correction"]["corrections"])
        self.assertEqual(rows["failed"]["outcome"], "failed")
        self.assertEqual(rows["abandoned"]["outcome"], "unknown")
        for row in rows.values():
            self.assertIsNone(row["worker_ms"])
            self.assertFalse(row["model_confirmed"])
        with self.assertRaises(ValueError):
            import_runs(dict(kind="observed", runs=SAMPLE))

    def test_duplicate_reordered_events_and_overlap(self):
        data = example()
        result = import_runs(data)
        for name in ("agents", "runs"):
            data[name].append(copy.deepcopy(data[name][0]))
            data[name].reverse()
        data["roster"].reverse()
        for entry in data["roster"]:
            meters = entry["meters"]
            meters.append(copy.deepcopy(meters[0]))
            meters.reverse()
        self.assertEqual(result, import_runs(data))
        self.assertEqual(result["facts"][0]["worker_ms"], [50, 20])
        summary = result["accounting"]["measured_comparison"]["candidate"]
        self.assertEqual(summary["corrections_through_acceptance"], 1)
        self.assertEqual(summary["worker_ms"], 70)
        self.assertEqual(summary["verification_compute_ms"], 10)
        self.assertEqual(summary["retries"], 1)
        self.assertEqual(summary["accepted"], 1)

    def test_parallel_slot_meter_and_monitor_restart(self):
        data = example()
        for run in data["runs"]:
            run.update(workers=2, worker_ms=110)
        for entry in data["roster"]:
            ref = dict(thread_id=entry["side"] + "-peer", generation=1)
            data["agents"].append(dict(ref, provider="codex", confirmed_model="fixture-model"))
            for meter in entry["meters"]:
                meter["agents"].append(ref)
                meter["busy_intervals"].append(dict(slot=1, start_ms=0, end_ms=40))
            entry["meters"][0]["agents"].append(entry["meters"][1]["agents"][0])
        facts = import_runs(data)["facts"]
        self.assertEqual(facts[0]["worker_ms"], [90, 20])
        self.assertTrue(facts[0]["model_confirmed"])
        self.assertEqual(facts[0]["attempts"], 2)

    def test_restart_cannot_supply_missing_generation(self):
        data = example()
        data["agents"][1].update(requested_model="fixture-model", confirmed_model=None)
        data["agents"].append(dict(data["agents"][0], generation=3))
        data["agents"].reverse()
        result = import_runs(data)
        self.assertFalse(result["facts"][0]["model_confirmed"])
        self.assertEqual(result["facts"][0]["attempts"], 2)
        self.assertIsNone(result["accounting"])

    def test_unmeasured_work_and_incomplete_tasks(self):
        data = example()
        data["runs"].pop()
        data["runs"][0].update(status="abandoned", verified_ms=None, activity_ms=75)
        del data["roster"][0]["meters"][1]["busy_intervals"]
        result = import_runs(data)
        stopped, missing = result["facts"]
        self.assertIsNone(stopped["worker_ms"])
        self.assertEqual(stopped["outcome"], "unknown")
        self.assertTrue(missing["missing"])
        self.assertIsNone(missing["attempts"])
        self.assertIsNone(result["accounting"])

    def test_no_promotion_from_labels_or_synthetic_events(self):
        data = example()
        data["kind"] = "simulated"
        self.assertFalse(any(r["model_confirmed"] for r in import_runs(data)["facts"]))
        data["kind"] = "observed"
        data["agents"][0]["kind"] = "simulated"
        self.assertIsNone(import_runs(data)["accounting"])
        data["runs"][0]["kind"] = "projected"
        with self.assertRaises(ValueError):
            import_runs(data)

    def test_raw_plan_status_is_not_checked_acceptance(self):
        run = example()["runs"][0]
        self.assertEqual(import_runs([dict(run, plan=run)])["facts"][0]["outcome"], "unknown")
        del run["escapes"]
        self.assertEqual(import_runs([run])["facts"][0]["outcome"], "unknown")

    def test_conflicts_bounds_and_meter_consistency(self):
        data = example()
        data["runs"].append(dict(data["runs"][0], retries=0))
        with self.assertRaises(ValueError):
            import_runs(data)
        with self.assertRaises(ValueError):
            import_runs([SAMPLE[0]] * 1025)
        data = example()
        data["runs"][0]["worker_ms"] = 80
        with self.assertRaises(ValueError):
            import_runs(data)


if __name__ == "__main__":
    unittest.main()
