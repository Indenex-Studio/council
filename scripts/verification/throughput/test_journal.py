"""Constructed redacted transition fixtures. No measured Council evidence."""

import copy
import unittest

from journal import METRICS, report


def fixture():
    data = dict(kind="simulated", expected_ids=["one"], rows=[])
    for side in ("baseline", "candidate"):
        binding = dict(owner="o", id=side, revision="r", attempt=7, generation=2, queue_seq=19)
        target = dict(version=1, head="commit", receipt="reviewer")
        row = dict(id="one", side=side, kind=data["kind"], project="p", provider="fixture",
                   model="fixture", model_confirmed=True, task="fix", cohort="small",
                   subscription="fixture", concurrency=1, required=["unit"], outcome="accepted",
                   dispatch=binding, target=target, idle_seqs=[11], transitions=[])
        for event, at in (("queued", 10), ("running", 30), ("notice", 40), ("resumed", 48),
                          ("implemented", 70), ("registered", 90), ("reviewed", 110),
                          ("accepted", 120)):
            item = dict(project="p", owner="o", worker=side, revision="r", event=event,
                        committed=True, epoch="boot1", at_ms=at)
            if event == "queued":
                item["queue_seq"] = 19
            else:
                item.update(attempt=7, generation=2)
            if event == "notice":
                item.update(seq=11, turn="turn", status="idle", current=1)
            if event == "resumed":
                item["idle_seq"] = 11
            if event == "implemented":
                item.update(version=1, head="commit")
            if event in ("registered", "reviewed", "accepted"):
                item.update(target)
            if event == "reviewed":
                item["passed"] = True
            if event == "accepted":
                item["verified"] = True
            row["transitions"].append(item)
        data["rows"].append(row)
    return data


def candidate(data):
    return report(data)["tasks"]["one"]["candidate"]


class Timings(unittest.TestCase):
    def test_endpoints_without_wakes(self):
        result = report(fixture())
        self.assertEqual(result["tasks"]["one"]["candidate"], {
            "queue_delay_ms": 20, "worker_idle_ms": 8, "implementation_to_review_ms": 20,
            "review_to_acceptance_ms": 30, "verdict_to_acceptance_ms": 10,
            "queue_to_acceptance_ms": 110,
        })
        for metric in result["metrics"].values():
            self.assertEqual(metric["comparable_pairs"], 1)
            self.assertEqual(metric["observed_pairs"], 0)

    def test_redelivery_restart_and_git_retries(self):
        data = fixture()
        original = report(data)
        events = data["rows"][1]["transitions"]
        events.extend(copy.deepcopy(events))
        events.extend(dict(event=k, committed=True, at_ms=999) for k in
                      ("restart", "heartbeat", "delivery", "delivery", "ack", "wake"))
        events.append(dict(events[2], status="unpublished", seq=12))
        events.append(dict(events[5], committed=False, at_ms=1000))
        events.reverse()
        data["rows"].append(copy.deepcopy(data["rows"][1]))
        self.assertEqual(report(data), original)

    def test_lost_signals_do_not_reconstruct_missing_registration(self):
        data = fixture()
        events = data["rows"][1]["transitions"]
        events.pop(5)
        events.append(dict(event="wake", at_ms=90, committed=True))
        row = candidate(data)
        self.assertIsNone(row["implementation_to_review_ms"])
        self.assertIsNone(row["review_to_acceptance_ms"])
        self.assertEqual(row["queue_delay_ms"], 20)
        self.assertEqual(row["verdict_to_acceptance_ms"], 10)

    def test_clock_discontinuity_and_per_metric_samples(self):
        data = fixture()
        for event in data["rows"][1]["transitions"][5:]:
            event["epoch"] = "boot2"
        result = report(data)["metrics"]
        for name in ("queue_to_acceptance_ms", "implementation_to_review_ms"):
            self.assertEqual(result[name]["comparable_pairs"], 0)
            self.assertIsNone(result[name]["baseline"]["paired"])
        self.assertEqual(result["review_to_acceptance_ms"]["comparable_pairs"], 1)
        self.assertEqual(result["queue_delay_ms"]["candidate"]["paired"]["median_ms"], 20)

    def test_idle_requires_explicit_coverage_and_close(self):
        data = fixture()
        row = data["rows"][1]
        events = row["transitions"]
        row["idle_seqs"].append(13)
        self.assertIsNone(candidate(data)["worker_idle_ms"])
        events.extend([dict(events[2], seq=13, turn="next", at_ms=45),
                       dict(events[3], idle_seq=13, at_ms=55)])
        self.assertEqual(candidate(data)["worker_idle_ms"], 15)
        events[-1]["epoch"] = "boot2"
        self.assertIsNone(candidate(data)["worker_idle_ms"])
        row["transitions"] = []
        row["idle_seqs"] = []
        self.assertEqual(candidate(data)["worker_idle_ms"], 0)
        del row["idle_seqs"]
        self.assertIsNone(candidate(data)["worker_idle_ms"])

    def test_identity_fences(self):
        for index, field, value, metric in (
            (0, "queue_seq", 18, "queue_delay_ms"),
            (1, "attempt", 6, "queue_delay_ms"),
            (2, "generation", 1, "worker_idle_ms"),
            (3, "revision", "different", "worker_idle_ms"),
            (4, "head", "old", "implementation_to_review_ms"),
            (5, "version", 2, "implementation_to_review_ms"),
            (6, "receipt", "another", "verdict_to_acceptance_ms"),
            (7, "verified", False, "review_to_acceptance_ms"),
            (7, "owner", "other", "queue_to_acceptance_ms"),
        ):
            data = fixture()
            data["rows"][1]["transitions"][index][field] = value
            self.assertIsNone(candidate(data)[metric], field)

    def test_missing_and_invalid_times_and_incomplete_task(self):
        data = fixture()
        data["expected_ids"].append("missing")
        row = data["rows"][1]
        row["outcome"] = "unknown"
        row["transitions"][1]["at_ms"] = 9
        del row["transitions"][4]["at_ms"]
        result = report(data)
        self.assertEqual(result["expected_pairs"], 2)
        self.assertEqual(result["matched_pairs"], 1)
        for name in ("queue_delay_ms", "implementation_to_review_ms", "queue_to_acceptance_ms"):
            self.assertIsNone(candidate(data)[name])

    def test_multiple_pairs_and_side_specific_coverage(self):
        data = fixture()
        extra = copy.deepcopy(data["rows"])
        for row in extra:
            row["id"] = "two"
            row["dispatch"]["id"] += "2"
            row["idle_seqs"] = [21]
            for event in row["transitions"]:
                event["worker"] += "2"
                if event["event"] == "notice":
                    event["seq"] = 21
                if event["event"] == "resumed":
                    event["idle_seq"] = 21
                if event["event"] == "running":
                    event["at_ms"] = 40
        extra[1]["transitions"].pop()
        data["expected_ids"].append("two")
        data["rows"].extend(extra)
        metrics = report(data)["metrics"]
        queue = metrics["queue_delay_ms"]
        self.assertEqual(queue["comparable_pairs"], 2)
        self.assertEqual(queue["candidate"]["paired"], {"median_ms": 25, "p95_ms": 30})
        review = metrics["review_to_acceptance_ms"]
        self.assertEqual(review["comparable_pairs"], 1)
        self.assertEqual(review["baseline"]["known"], 2)
        self.assertEqual(review["candidate"]["known"], 1)

    def test_unmatched_and_conflicts(self):
        data = fixture()
        data["rows"][1]["model_confirmed"] = False
        result = report(data)
        self.assertEqual(result["matched_pairs"], 0)
        for name in METRICS:
            self.assertEqual(result["metrics"][name]["comparable_pairs"], 0)
        events = data["rows"][1]["transitions"]
        events.append(dict(events[2], at_ms=41))
        with self.assertRaises(ValueError):
            report(data)
        events.pop()
        events[2]["kind"] = "observed"
        with self.assertRaises(ValueError):
            report(data)
        data["rows"][1]["transitions"] = [events[0]] * 257
        with self.assertRaises(ValueError):
            report(data)


if __name__ == "__main__":
    unittest.main()
