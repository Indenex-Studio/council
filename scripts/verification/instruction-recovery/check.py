"""Run python3 scripts/verification/instruction-recovery/check.py. Needs only git and Python 3.12.

Passes when the naive live-generation join (blocker 1) and the pinned statuses and
phases (blockers 2 and 3) fail exactly the expected requirements, and the
candidate transitions satisfy all of them. See README.md.
"""
from collections import Counter
from pathlib import Path
import argparse
import io
import sqlite3
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True  # leave no untracked cache in the worktree
import definitions as d
from definitions import Candidate, Current, Refused, RetainedIdentity

# Requirement -> failing cases with the Current driver, grouped by cause.
NAIVE = {  # 1. A counterexample. T222 specifies assignment-time identity.
    "test_unsent_row_survives_reconnect": 2,
    "test_new_revision_retires_old_one_after_reconnect": 1,
    "test_delivered_requirements_survive_reconnect": 1,
    "test_direct_launch_has_a_stored_identity": 1,
    "test_each_attempt_is_a_distinct_identity": 1,
}
NON_DELIVERY = {  # 2. Busy and failed spawn, on the pinned statuses and phases
    "test_confirmed_non_delivery_frees_both_queues": 3,
    "test_closed_row_is_never_requeued": 3,
    "test_retry_needs_a_new_id_and_higher_revision": 1,
    "test_unkeyed_retry_needs_only_a_new_id": 1,
    "test_busy_pauses_instead_of_draining_the_queue": 1,
}
ACKNOWLEDGE = {  # 3. Acknowledge without resending, on the pinned statuses and phases
    "test_acknowledge_frees_queue_but_fails_requirements": 1,
    "test_acknowledge_after_a_crash_during_send": 1,
    "test_acknowledged_is_final": 1,
    "test_acknowledge_is_atomic": 1,
}
EXPECTED = {
    "1. Naive live-generation join (counterexample, not T222's specified identity)": NAIVE,
    "2. Busy or failed spawn (pinned host statuses and T222 phases)": NON_DELIVERY,
    "3. Acknowledge without resending (pinned host statuses and T222 phases)": ACKNOWLEDGE,
}


class Case(unittest.TestCase):
    driver = None

    def setUp(self):
        self.case = 0
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def host(self, driver=None):
        self.case += 1
        host = (driver or self.driver)(Path(self.dir.name) / f"{self.case}.sqlite")
        self.addCleanup(lambda: host.close())
        return host

    def deliver(self, h, item, worker="w"):
        self.assertEqual(h.next(worker), item)
        h.finish(worker, item, "done")
        self.assertEqual(h.state(item), ("cloud_sent", "delivered"))


class Requirements(Case):
    # --- 1. Generation: Current is the naive live-generation counterexample ---

    def test_unsent_row_survives_reconnect(self):
        for rebind in (True, False):
            with self.subTest(rebind=rebind):
                h = self.host()
                h.start("w")
                h.publish("w", "old", "pin", 1)
                h.publish("w", "note")
                h.reconnect("w", rebind)
                h.restart()
                h.reconnect("w", rebind)
                self.deliver(h, "old")
                self.deliver(h, "note")

    def test_new_revision_retires_old_one_after_reconnect(self):
        h = self.host()
        h.start("w")
        h.publish("w", "old", "pin", 1)
        h.reconnect("w")
        self.assertEqual(h.publish("w", "new", "pin", 2), ["old"])
        self.deliver(h, "new")
        self.assertEqual(h.requirements("w"), ["new"])

    def test_delivered_requirements_survive_reconnect(self):
        h = self.host()
        h.start("w")
        h.publish("w", "pin-1", "pin", 1)
        self.deliver(h, "pin-1")
        h.reconnect("w")
        self.assertEqual(h.requirements("w"), ["pin-1"])

    def test_direct_launch_has_a_stored_identity(self):
        h = self.host()
        h.start("w", queued=False)
        h.start("other", queued=False)
        h.publish("w", "one", "pin", 1)
        h.publish("other", "theirs", "pin", 1)
        # A board issue is attached after launch and is part of the revision.
        h.db.execute("UPDATE threads SET issue=7 WHERE id='w'")
        h.reconnect("w")
        h.restart()
        self.deliver(h, "one")
        self.assertEqual(h.requirements("w"), ["one"])
        self.assertNotEqual(h.target("w")[3], h.target("other")[3])

    def test_each_attempt_is_a_distinct_identity(self):
        # Before registration Current.target finds no dispatch row, so Current reads
        # optimization_dispatch.generation directly. This shows only that the column
        # repeats across attempts. It does not exercise Current.target.
        h = self.host()
        h.create("w")
        definition = '{"owner":"a1","input_revision":"r"}'
        h.insert("optimization_work_queue", project="p", id="w", definition=definition)
        seen = []
        for attempt in (1, 2):
            h.db.execute("UPDATE optimization_work_queue SET generation=?", (attempt,))
            h.admit("w", "r", attempt)
            seen.append(h.one("SELECT generation FROM optimization_dispatch")["generation"]
                        if self.driver is Current else h.target("w")[2])
        self.assertEqual(seen, [1, 2])

    def test_fences_still_hold(self):
        h = self.host()
        h.start("w")
        h.publish("w", "one", "pin", 1)
        stale = h.thread("w")["generation"]
        h.reconnect("w")
        # A replaced monitor cannot move the row, whatever the instruction says.
        with self.assertRaises(Refused):
            h.transition("w", "one", "cloud_pending", "cloud_queued", stale)
        h.switch_account("w", "a2")
        self.assertIsNone(h.next("w"))
        self.assertEqual(h.state("one")[1], "unsent")
        with self.assertRaises(Refused):
            h.requirements("w")

    # --- 2. Busy and failed spawn ---

    def closed(self, outcome="busy", key="pin", revision=1):
        h = self.host()
        h.start("w")
        h.publish("w", "first", key, revision)
        h.publish("w", "later")
        self.assertEqual(h.send("w"), "first")
        h.finish("w", "first", outcome)
        return h

    def test_confirmed_non_delivery_frees_both_queues(self):
        for outcome in ("busy", "busy_final", "spawn_failed"):
            with self.subTest(outcome=outcome):
                h = self.closed(outcome)
                h.restart()
                self.deliver(h, "later")
                self.assertIsNone(h.host_head("w"))
                self.assertIsNone(h.t222_head("w"))
                with self.assertRaises(Refused):
                    h.requirements("w")

    def test_closed_row_is_never_requeued(self):
        for outcome in ("busy", "busy_final", "spawn_failed"):
            with self.subTest(outcome=outcome):
                h = self.closed(outcome)
                before = h.state("first")
                h.restart()
                h.reconnect("w")
                self.assertEqual(h.state("first"), before)
                with self.assertRaises(Refused):
                    h.recover("w", "first")
                for after in ("cloud_queued", "cloud_retry", "cloud_sending"):
                    with self.assertRaises(Refused):
                        h.transition("w", "first", before[0], after)

    def test_retry_needs_a_new_id_and_higher_revision(self):
        # Item IDs in the two tables only. The send ID check in send_with, which
        # reports success before reaching this SQL, is not modelled.
        h = self.closed()
        for item, revision in (("first", 2), ("again", 1)):
            with self.assertRaises(sqlite3.IntegrityError):
                h.publish("w", item, "pin", revision)
        self.assertIsNone(h.one("SELECT 1 FROM thread_items WHERE id='again'"))
        self.assertEqual(h.publish("w", "again", "pin", 2), [])
        # A retry is a new message. It does not jump ahead of one already waiting.
        self.deliver(h, "later")
        self.deliver(h, "again")
        self.assertEqual(h.requirements("w"), ["again"])

    def test_unkeyed_retry_needs_only_a_new_id(self):
        h = self.closed("spawn_failed", key=None, revision=0)
        h.publish("w", "again")
        self.deliver(h, "later")
        self.deliver(h, "again")

    def test_busy_pauses_instead_of_draining_the_queue(self):
        # A busy provider must not be offered, and so close, every waiting row.
        # The pause is a rule in the driver. The run_cloud loop is not simulated.
        h = self.closed("busy")
        self.assertIsNone(h.send("w"))
        self.assertEqual(h.state("later"), ("cloud_pending", "unsent"))
        self.deliver(h, "later")

    def test_unenrolled_rows_keep_the_existing_retry(self):
        h = self.host()
        h.start("w")
        h.message("w", "plain")
        for outcome, status in (("busy", "cloud_retry"), ("busy_final", "cloud_rejected"),
                                ("spawn_failed", "cloud_pending")):
            self.assertEqual(h.next("w"), "plain")
            h.finish("w", "plain", outcome)
            self.assertEqual(h.state("plain"), (status, None))
        self.assertEqual(h.next("w"), "plain")
        h.finish("w", "plain", "dropped")
        h.recover("w", "plain")
        self.assertEqual(h.state("plain"), ("cloud_acknowledged", None))

    # --- 3. Acknowledge without resending ---

    def uncertain(self):
        h = self.closed("dropped")
        self.assertEqual(h.state("first"), ("cloud_uncertain", "uncertain"))
        self.assertIsNone(h.next("w"))
        return h

    def test_uncertain_holds_until_acknowledged(self):
        h = self.uncertain()
        h.restart()
        h.reconnect("w")
        self.assertIsNone(h.next("w"))
        self.assertEqual(h.state("first"), ("cloud_uncertain", "uncertain"))

    def test_acknowledge_frees_queue_but_fails_requirements(self):
        h = self.uncertain()
        h.recover("w", "first")
        self.deliver(h, "later")
        self.assertEqual(h.state("first"), ("cloud_acknowledged", "acknowledged"))
        with self.assertRaises(Refused):
            h.requirements("w")
        h.publish("w", "second", "pin", 2)
        with self.assertRaises(Refused):
            h.requirements("w")
        self.deliver(h, "second")
        self.assertEqual(h.requirements("w"), ["second"])
        self.assertEqual(h.state("first"), ("cloud_acknowledged", "acknowledged"))

    def test_acknowledge_after_a_crash_during_send(self):
        h = self.host()
        h.start("w")
        h.publish("w", "first", "pin", 1)
        h.publish("w", "later")
        self.assertEqual(h.send("w"), "first")
        self.assertEqual(h.state("first"), ("cloud_sending", "in_flight"))
        h.restart()
        self.assertEqual(h.state("first"), ("cloud_uncertain", "uncertain"))
        h.reconnect("w", rebind=False)
        h.recover("w", "first")
        self.deliver(h, "later")

    def test_acknowledged_is_final(self):
        h = self.uncertain()
        h.recover("w", "first")
        self.assertEqual(h.state("first"), ("cloud_acknowledged", "acknowledged"))
        for evidence in ("delivered", "not_delivered", "uncertain", "abandoned_unsent"):
            self.assertEqual(h.observe("first", evidence), 0)
        h.restart()
        with self.assertRaises(Refused):
            h.recover("w", "first")
        self.assertEqual(h.next("w"), "later")
        self.assertEqual(h.state("first"), ("cloud_acknowledged", "acknowledged"))

    def test_acknowledge_is_atomic(self):
        h = self.uncertain()
        h.db.execute("CREATE TEMP TRIGGER interrupt BEFORE UPDATE ON optimization_instructions "
                     "BEGIN SELECT RAISE(ABORT,'fixture'); END")
        with self.assertRaises(sqlite3.IntegrityError):
            h.recover("w", "first")
        self.assertEqual(h.state("first"), ("cloud_uncertain", "uncertain"))


class Pinned(Case):
    """How Current fails, and the Rust branches the drivers and README rely on."""

    def test_mirrored_rust_branches(self):
        for text, lines in {
            d.WORKER: ['CloudTurn::Done => "cloud_sent"',
                       'CloudTurn::Busy if retries < 3 => "cloud_retry"',
                       'CloudTurn::Busy => "cloud_rejected"',
                       'CloudTurn::Dropped | CloudTurn::Stopped => "cloud_uncertain"',
                       'Some("cloud_queued" | "cloud_retry")',
                       'delivery(ctx, it, "cloud_sending", next)?'],
            d.COMMANDS: ['"cloud_uncertain" => "cloud_acknowledged"',
                         '"cloud_pending" | "cloud_rejected" => "cloud_queued"'],
            d.T222: ["record.phase == Phase::Delivered", "if live != &i.target"],
        }.items():
            for line in lines:
                self.assertIn(line, text)

    def test_unmodelled_rust_branches(self):
        # Documented limits in README.md. Their behavior is not simulated.
        send = d.COMMANDS[d.COMMANDS.index("pub async fn send_with("):]
        receipt = send[send.index('Some(status) if status.starts_with("cloud_")'):]
        self.assertIn("return Ok(());", receipt[:receipt.index("_ => bail!")])
        self.assertLess(send.index("return Ok(());"), send.index("queue_codex("))
        self.assertIn("drain = matches!(result, CloudTurn::Done | CloudTurn::Busy);", d.WORKER)

    def test_naive_live_generation_strands_old_rows(self):
        h = self.host(Current)
        h.start("w")
        h.publish("w", "old", "pin", 1)
        h.reconnect("w")
        dispatch = h.one("SELECT * FROM optimization_dispatch")
        self.assertEqual((dispatch["attempt"], dispatch["generation"]), (1, 2))
        self.assertEqual(h.publish("w", "new", "pin", 2), [])
        for item, generation in (("old", 1), ("new", 2)):
            self.assertEqual(h.record(item)["generation"], generation)
            self.assertEqual(h.record(item)["phase"], "unsent")
        self.assertEqual(h.t222_head("w")["item"], "old")
        self.assertIsNone(h.next("w"))

    def test_non_delivery_splits_the_two_heads(self):
        for outcome in ("busy", "busy_final", "spawn_failed"):
            with self.subTest(outcome=outcome):
                h = self.host(Current)
                h.start("w")
                h.publish("w", "first", "pin", 1)
                h.publish("w", "later")
                self.assertEqual(h.send("w"), "first")
                h.finish("w", "first", outcome)
                self.assertEqual(h.host_head("w")["id"], "first")
                self.assertEqual(h.t222_head("w")["item"], "later")
                self.assertIsNone(h.next("w"))

    def test_acknowledge_splits_the_two_heads(self):
        h = self.host(Current)
        h.start("w")
        h.publish("w", "first", "pin", 1)
        h.publish("w", "later")
        self.assertEqual(h.send("w"), "first")
        h.finish("w", "first", "dropped")
        h.recover("w", "first")
        self.assertEqual(h.state("first"), ("cloud_acknowledged", "uncertain"))
        self.assertEqual(h.host_head("w")["id"], "later")
        self.assertEqual(h.t222_head("w")["item"], "first")
        self.assertIsNone(h.next("w"))
        self.assertEqual(h.observe("first", "acknowledged"), 0)

    def test_phase_must_ship_before_the_first_init(self):
        # CREATE TABLE IF NOT EXISTS never widens an existing CHECK.
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript(Current.t222["SCHEMA"])
        db.executescript(Candidate.t222["SCHEMA"])
        with self.assertRaisesRegex(sqlite3.IntegrityError, "CHECK"):
            db.execute("INSERT INTO optimization_instructions(item,project,worker,generation,"
                       "assignment,revision,binding,phase) "
                       "VALUES('i','p','w',1,'a',0,'b','acknowledged')")


def run(case, driver=None, stream=None):
    case.driver = driver
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(case)
    return unittest.TextTestRunner(stream=stream or sys.stderr).run(suite)


def method(test):
    return getattr(test, "test_case", test)._testMethodName


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--definitions", choices=("current", "candidate"),
                        help="show the plain test result for one driver; current uses the "
                             "naive live-generation join for blocker 1")
    args = parser.parse_args()
    if args.definitions:
        driver = {"current": Current, "candidate": Candidate}[args.definitions]
        return not run(Requirements, driver).wasSuccessful()

    print(f"host {d.HOST[:8]}, instructions {d.INSTRUCTIONS[:8]}, "
          f"SQLite {sqlite3.sqlite_version}", flush=True)
    good = run(Pinned).wasSuccessful()
    current = run(Requirements, Current, io.StringIO())
    failed = Counter(method(test) for test, _ in current.failures)
    expected = Counter()
    for cause, tests in EXPECTED.items():
        expected.update(tests)
        print(cause)
        for name, cases in tests.items():
            print(f"  fails {failed[name]}/{cases}  {name}")
    if failed != expected or current.errors:
        good = False
        print("UNEXPECTED result with the Current driver", dict(failed))
        for test, trace in current.errors:
            print(test, trace)
    retained = run(Requirements, RetainedIdentity, io.StringIO())
    failed = Counter(method(test) for test, _ in retained.failures)
    separate = failed == Counter({**NON_DELIVERY, **ACKNOWLEDGE}) and not retained.errors
    good = good and separate
    print("with a retained identity, only 2 and 3 fail:",
          "yes" if separate else f"NO {dict(failed)} {retained.errors}", flush=True)
    candidate = run(Requirements, Candidate)
    good = good and candidate.wasSuccessful()
    print(f"candidate passes {candidate.testsRun - len({method(t) for t, _ in candidate.failures + candidate.errors})}"
          f"/{candidate.testsRun} requirements")
    return not good


if __name__ == "__main__":
    sys.exit(main())
