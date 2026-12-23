"""One monotonic deadline covers all tool snapshots and their rechecks."""
import os
import unittest
from unittest.mock import patch

import collector
import test_collector


class CollectorDeadlineTests(unittest.TestCase):
    # Reuse the Rust fixture and its cleanups without inheriting the other tests.
    setUp = test_collector.CollectorTests.setUp
    approval = test_collector.CollectorTests.approval
    observe = test_collector.CollectorTests.observe

    def slow_report(self, delays, expected_reads):
        with (patch.object(collector, "time") as clock,
              patch.object(collector, "_snapshot", wraps=collector._snapshot) as snapshot,
              patch("os.read", wraps=os.read) as read):
            # Charge each real snapshot once. The fixture's approval clock stays at 100.
            clock.monotonic.side_effect = lambda: 1000 + sum(delays[:snapshot.call_count])
            report = self.observe(self.scope, approval=self.grant)
        self.assertEqual(snapshot.call_count, len(delays))
        self.assertEqual(read.call_count, expected_reads)
        return report

    def test_all_three_tools_rechecked_just_inside_deadline(self):
        report = self.slow_report((2, 2, 2, 1, 1, 1), expected_reads=3)
        self.assertEqual(report["observed_at"], 100)
        self.assertEqual(report["tools"], {
            name: {"state": "present", "sha256": pin.sha256}
            for name, pin in self.grant.tools.items()
        })

    def test_aggregate_timeout_discards_all_observations(self):
        for delays, reads in (
            ((5, 5), 1),              # No second read or third tool at ten seconds.
            ((2, 2, 2, 5), 3),        # The first recheck overruns the remaining budget.
            ((2, 2, 2, 2, 1, 1), 3),  # The last recheck lands exactly on the deadline.
        ):
            with self.subTest(delays=delays):
                report = self.slow_report(delays, expected_reads=reads)
                self.assertEqual(report, {"status": "unknown", "reason": "timeout"})


if __name__ == "__main__":
    unittest.main()
