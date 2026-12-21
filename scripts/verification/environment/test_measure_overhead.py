"""Meter arithmetic with scripted counters, then real children and a tiny synthetic run."""
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import measure_overhead as overhead
from measure_overhead import Meter, Unavailable

BURN = "x = 0\nfor i in range(300000):\n    x += i * i\n"
# Start a grandchild that waits for this parent to end, then works. Print its id.
ORPHAN = ("import subprocess, sys\n"
          "g = subprocess.Popen([sys.executable, '-IBc', 'import sys; sys.stdin.read()\\n' + "
          + repr(BURN) + "], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)\n"
          "print(g.pid, flush=True)\n")


def scripted(**series):
    """Sources that return the listed values in order. An exception is raised."""
    def source(values):
        values = iter(values)

        def read():
            value = next(values)
            if isinstance(value, Exception):
                raise value
            return value
        return read
    defaults = {"elapsed_ns": (100, 1100), "cpu_self_ns": (10, 310),
                "cpu_children_ns": (5, 45), "read_syscall_bytes": (7, 9),
                "children_outstanding": (False, False),
                "descendants_adopted": (True, True),
                "children_auto_reaped": (False, False)}
    return Meter(**{name: source(series.get(name, values)) for name, values in defaults.items()})


def run(meter):
    with meter.phase() as sample:
        pass
    return sample


def reap_all():
    with contextlib.suppress(ChildProcessError):
        while True:
            os.wait()


class ArithmeticTests(unittest.TestCase):
    def test_elapsed_and_cpu_are_separate_and_children_add_once(self):
        self.assertEqual(run(scripted()), {
            "elapsed_ns": 1000, "cpu_self_ns": 300, "cpu_children_ns": 40,
            "cpu_total_ns": 340, "read_syscall_bytes": 2, "unavailable": {}})

    def test_cpu_can_exceed_elapsed_without_being_clamped(self):
        sample = run(scripted(elapsed_ns=(0, 100), cpu_children_ns=(0, 900)))
        self.assertEqual((sample["elapsed_ns"], sample["cpu_total_ns"]), (100, 1200))

    def test_measured_zero_differs_from_unavailable(self):
        zero = run(scripted(cpu_children_ns=(5, 5)))
        self.assertEqual((zero["cpu_children_ns"], zero["cpu_total_ns"]), (0, 300))
        self.assertEqual(zero["unavailable"], {})

        missing = run(scripted(cpu_children_ns=(5, Unavailable("no_children_rusage"))))
        self.assertIsNone(missing["cpu_children_ns"])
        self.assertIsNone(missing["cpu_total_ns"])
        self.assertEqual(missing["cpu_self_ns"], 300)
        self.assertEqual(missing["elapsed_ns"], 1000)
        self.assertEqual(missing["unavailable"], {
            "cpu_children_ns": "no_children_rusage",
            "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})

    def test_missing_self_clock_keeps_children_but_withholds_total(self):
        sample = run(scripted(cpu_self_ns=(Unavailable("no_process_cpu_clock"), 310)))
        self.assertEqual((sample["cpu_self_ns"], sample["cpu_children_ns"]), (None, 40))
        self.assertEqual(sample["unavailable"]["cpu_total_ns"], "incomplete_cpu:cpu_self_ns")

    def test_outstanding_child_at_either_edge_withholds_tree_counters(self):
        for states in ((True, False), (False, True)):
            with self.subTest(states=states):
                sample = run(scripted(children_outstanding=states))
                self.assertEqual(sample["cpu_self_ns"], 300)
                for name in ("cpu_children_ns", "cpu_total_ns", "read_syscall_bytes"):
                    self.assertIsNone(sample[name])
                self.assertEqual(sample["unavailable"], {
                    "cpu_children_ns": "children_outstanding",
                    "read_syscall_bytes": "children_outstanding",
                    "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})

    def test_uninspectable_children_withhold_tree_counters(self):
        sample = run(scripted(children_outstanding=(False, Unavailable("no_child_inspection"))))
        self.assertEqual(sample["unavailable"]["cpu_children_ns"], "no_child_inspection")
        self.assertIsNone(sample["cpu_total_ns"])

    def test_failed_adoption_withholds_tree_counters_and_total(self):
        for states in ((False, False), (True, False), (False, True)):
            with self.subTest(states=states):
                sample = run(scripted(descendants_adopted=states))
                self.assertEqual((sample["elapsed_ns"], sample["cpu_self_ns"]), (1000, 300))
                self.assertEqual(sample["unavailable"], {
                    "cpu_children_ns": "descendant_adoption_failed",
                    "read_syscall_bytes": "descendant_adoption_failed",
                    "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})
                for name in ("cpu_children_ns", "cpu_total_ns", "read_syscall_bytes"):
                    self.assertIsNone(sample[name])

    def test_auto_reaped_children_withhold_tree_counters_and_total(self):
        for states, reason in (((True, False), "children_auto_reaped"),
                               ((False, True), "children_auto_reaped"),
                               ((False, Unavailable("no_sigchld_inspection")),
                                "no_sigchld_inspection")):
            with self.subTest(states=states):
                sample = run(scripted(children_auto_reaped=states))
                self.assertEqual((sample["elapsed_ns"], sample["cpu_self_ns"]), (1000, 300))
                self.assertEqual(sample["unavailable"], {
                    "cpu_children_ns": reason, "read_syscall_bytes": reason,
                    "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})
                for name in ("cpu_children_ns", "cpu_total_ns", "read_syscall_bytes"):
                    self.assertIsNone(sample[name])

    def test_scripted_meter_never_touches_a_replaced_source(self):
        with patch.dict(overhead.SOURCES, {name: self.fail for name in overhead.SOURCES}):
            self.assertEqual(run(scripted())["unavailable"], {})

    def test_counter_reads_of_any_length_are_not_charged_to_a_phase(self):
        # Each read of the counter costs a different amount and lands in the next value.
        raw = iter([(1000, 90), (1090 + 500, 97), (1687, 101), (1788, 3)])
        with patch.object(overhead, "_read_io", lambda: next(raw)), \
                patch.object(overhead, "_own_reads", 0):
            first, second, third, fourth = (overhead.read_syscall_bytes() for _ in range(4))
        self.assertEqual((second - first, third - second, fourth - third), (500, 0, 0))

    def test_unreadable_counter_is_unavailable(self):
        def broken():
            raise OSError("absent")
        with patch.object(overhead, "_read_io", broken):
            with self.assertRaisesRegex(Unavailable, "no_process_io_counter"):
                overhead.read_syscall_bytes()

    def test_backward_counter_is_unavailable_not_negative(self):
        sample = run(scripted(cpu_self_ns=(310, 10)))
        self.assertIsNone(sample["cpu_self_ns"])
        self.assertEqual(sample["unavailable"]["cpu_self_ns"], "counter_went_backwards")

    def test_phase_is_recorded_when_the_work_raises(self):
        meter = scripted()
        with self.assertRaises(KeyError):
            with meter.phase() as sample:
                raise KeyError("work failed")
        self.assertEqual(sample["elapsed_ns"], 1000)

    def test_unknown_source_is_rejected(self):
        with self.assertRaises(TypeError):
            Meter(cpu_guess=lambda: 1)

    def test_summary_withholds_a_median_with_any_missing_sample(self):
        work = {"verified_bytes": 8, "reused_bytes": 0, "references": 2, "unique": 2}
        samples = [dict(run(scripted()), **work),
                   dict(run(scripted(cpu_children_ns=(5, Unavailable("no_children_rusage")),
                                     elapsed_ns=(0, 3000))), **{**work, "unique": 3})]
        summary = overhead.summarize(samples)
        self.assertEqual(summary["median_elapsed_ns"], 2000)
        self.assertEqual(summary["median_cpu_self_ns"], 300)
        self.assertIsNone(summary["median_cpu_children_ns"])
        self.assertIsNone(summary["median_cpu_total_ns"])
        self.assertEqual((summary["verified_bytes"], summary["unique"]), (8, None))
        self.assertEqual(summary["unavailable"], {
            "median_cpu_children_ns": "unavailable_samples:no_children_rusage",
            "median_cpu_total_ns": "unavailable_samples:incomplete_cpu:cpu_children_ns",
            "unique": "samples_differ"})


@unittest.skipUnless(hasattr(os, "wait4") and hasattr(os, "waitid"), "needs POSIX wait calls")
class ChildTests(unittest.TestCase):
    def setUp(self):
        reap_all()
        self.addCleanup(reap_all)

    def test_reaped_child_is_counted_once_and_only_as_children(self):
        with Meter().phase() as sample:
            child = subprocess.Popen([sys.executable, "-IBc", BURN])
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        self.assertEqual(child.returncode, 0)
        self.assertEqual(sample["unavailable"], {})
        # The kernel's own bill for that one child, in whole microseconds.
        billed = (round(usage.ru_utime * 1e6) + round(usage.ru_stime * 1e6)) * 1000
        # User and system time are each rounded to a microsecond, so allow two.
        # Counting the child twice, or not at all, would miss by the whole bill.
        self.assertGreater(billed, 1_000_000)
        self.assertAlmostEqual(sample["cpu_children_ns"], billed, delta=2000)
        self.assertEqual(sample["cpu_total_ns"],
                         sample["cpu_self_ns"] + sample["cpu_children_ns"])

    def test_joined_child_with_unavailable_children_meter_is_not_zero_or_self_only(self):
        def absent():
            raise Unavailable("no_children_rusage")
        with Meter(cpu_children_ns=absent).phase() as sample:
            self.assertEqual(subprocess.run([sys.executable, "-IBc", BURN]).returncode, 0)
        # The child really ran, so neither 0 nor the parent's own CPU is the total.
        self.assertIsNone(sample["cpu_children_ns"])
        self.assertIsNone(sample["cpu_total_ns"])
        self.assertGreater(sample["cpu_self_ns"], 0)
        self.assertGreater(sample["elapsed_ns"], 0)
        self.assertEqual(sample["unavailable"], {
            "cpu_children_ns": "no_children_rusage",
            "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})

    def test_joined_child_time_is_never_folded_into_own_cpu_or_from_elapsed(self):
        with Meter().phase() as sample:
            self.assertEqual(subprocess.run([sys.executable, "-IBc", BURN]).returncode, 0)
        self.assertEqual(sample["unavailable"], {})
        self.assertGreater(sample["cpu_children_ns"], 1_000_000)
        # Waiting costs the parent almost nothing; the child's work is not in it.
        self.assertLess(sample["cpu_self_ns"], sample["elapsed_ns"])
        self.assertEqual(sample["cpu_total_ns"],
                         sample["cpu_self_ns"] + sample["cpu_children_ns"])
        self.assertNotEqual(sample["cpu_total_ns"],
                            sample["elapsed_ns"] + sample["cpu_self_ns"] + sample["cpu_children_ns"])

    def test_grandchild_with_failed_adoption_withholds_descendant_cpu(self):
        # The child starts a grandchild and ends first, so nobody here is billed for it.
        with Meter(descendants_adopted=lambda: False).phase() as sample:
            child = subprocess.run([sys.executable, "-IBc", ORPHAN], stdout=subprocess.PIPE)
        self.assertEqual(child.returncode, 0)
        self.assertGreater(int(child.stdout), 0)
        self.assertGreater(sample["cpu_self_ns"], 0)
        self.assertGreater(sample["elapsed_ns"], 0)
        for name in ("cpu_children_ns", "cpu_total_ns", "read_syscall_bytes"):
            self.assertIsNone(sample[name])
        self.assertEqual(sample["unavailable"], {
            "cpu_children_ns": "descendant_adoption_failed",
            "read_syscall_bytes": "descendant_adoption_failed",
            "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})

    def test_adopted_grandchild_is_withheld_until_reaped_then_counted(self):
        if not overhead.adopt_orphans():
            self.skipTest("this host cannot adopt orphaned descendants")
        with Meter().phase() as whole:
            with Meter().phase() as early:
                child = subprocess.run([sys.executable, "-IBc", ORPHAN], stdout=subprocess.PIPE)
            _, status, usage = os.wait4(int(child.stdout), 0)  # The adopted grandchild.
        self.assertEqual(os.waitstatus_to_exitcode(status), 0)
        self.assertIsNone(early["cpu_total_ns"])
        self.assertEqual(early["unavailable"]["cpu_children_ns"], "children_outstanding")
        self.assertEqual(whole["unavailable"], {})
        billed = (round(usage.ru_utime * 1e6) + round(usage.ru_stime * 1e6)) * 1000
        self.assertGreater(billed, 1_000_000)
        self.assertGreaterEqual(whole["cpu_children_ns"], billed)

    def test_running_child_makes_the_total_unavailable(self):
        reader, writer = os.pipe()
        child = subprocess.Popen([sys.executable, "-IBc", "import sys; sys.stdin.read()"],
                                 stdin=reader)
        os.close(reader)
        try:
            sample = run(Meter())
        finally:
            os.close(writer)
            child.wait(timeout=10)
        self.assertIsNotNone(sample["cpu_self_ns"])
        self.assertIsNone(sample["cpu_total_ns"])
        self.assertEqual(sample["unavailable"]["cpu_children_ns"], "children_outstanding")

    def test_inspection_does_not_reap(self):
        child = subprocess.Popen([sys.executable, "-IBc", "pass"])
        os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOWAIT)  # Ended, still unreaped.
        self.assertTrue(overhead.children_outstanding())
        self.assertEqual(child.wait(timeout=10), 0)
        self.assertFalse(overhead.children_outstanding())


@unittest.skipUnless(os.path.exists("/proc/self/io"), "needs the Linux process I/O counter")
class ReadByteTests(unittest.TestCase):
    def setUp(self):
        reap_all()
        self.zero = os.open("/dev/zero", os.O_RDONLY)
        self.addCleanup(os.close, self.zero)

    def read(self, sizes, meter=None):
        with (meter or Meter()).phase() as sample:
            for size in sizes:
                os.read(self.zero, size)
        self.assertEqual(sample["unavailable"], {})
        return sample["read_syscall_bytes"]

    def test_empty_phase_reads_nothing(self):
        for _ in range(3):
            self.assertEqual(self.read([]), 0)

    def test_known_size_reads_are_reported_exactly(self):
        for sizes in ([1], [4096], [12345], [7, 100, 65536]):
            with self.subTest(sizes=sizes):
                self.assertEqual(self.read(sizes), sum(sizes))

    def test_inner_phases_do_not_leak_into_an_outer_one(self):
        outer = Meter()
        with outer.phase() as sample:
            os.read(self.zero, 1000)
            self.assertEqual(self.read([]), 0)
            self.assertEqual(self.read([50]), 50)
        self.assertEqual(sample["read_syscall_bytes"], 1050)


def fresh(body):
    """Run a snippet in a new interpreter where nothing has been measured yet."""
    code = ("import json, os, signal, subprocess, sys\nimport measure_overhead as overhead\n"
            + body + "\nprint(json.dumps(sample))\n")
    done = subprocess.run([sys.executable, "-EsB", "-c", code], cwd=Path(__file__).parent,
                          stdout=subprocess.PIPE, timeout=30)
    if done.returncode:
        raise AssertionError(f"fresh interpreter exited {done.returncode}")
    return json.loads(done.stdout)


FIRST_PHASE = "with overhead.Meter().phase() as sample:\n    {}\n"
CHILD = "subprocess.run([sys.executable, '-IBc', " + repr(BURN) + "])"
SUPPORTED = (sys.platform.startswith("linux") and os.path.exists("/proc/self/io")
             and overhead.adopt_orphans())


@unittest.skipUnless(SUPPORTED, "needs Linux process counters and orphan adoption")
class FreshProcessTests(unittest.TestCase):
    def setUp(self):
        reap_all()
        try:
            overhead.children_auto_reaped()
        except Unavailable as error:
            self.skipTest(str(error))

    def test_first_empty_phase_reads_nothing(self):
        sample = fresh(FIRST_PHASE.format("pass"))
        self.assertEqual(sample["unavailable"], {})
        self.assertEqual(sample["read_syscall_bytes"], 0)
        self.assertEqual(sample["cpu_children_ns"], 0)

    def test_first_phase_reports_a_known_read_exactly(self):
        sample = fresh("zero = os.open('/dev/zero', os.O_RDONLY)\n"
                       + FIRST_PHASE.format("os.read(zero, 12345)"))
        self.assertEqual((sample["read_syscall_bytes"], sample["unavailable"]), (12345, {}))

    def test_first_phase_counts_a_joined_child(self):
        sample = fresh(FIRST_PHASE.format(CHILD))
        self.assertEqual(sample["unavailable"], {})
        self.assertGreater(sample["cpu_children_ns"], 1_000_000)

    def check_withheld(self, sample):
        self.assertGreater(sample["cpu_self_ns"], 0)
        self.assertGreater(sample["elapsed_ns"], 0)
        for name in ("cpu_children_ns", "cpu_total_ns", "read_syscall_bytes"):
            self.assertIsNone(sample[name])
        self.assertEqual(sample["unavailable"], {
            "cpu_children_ns": "children_auto_reaped",
            "read_syscall_bytes": "children_auto_reaped",
            "cpu_total_ns": "incomplete_cpu:cpu_children_ns"})

    def test_ignored_sigchld_withholds_child_cpu(self):
        self.check_withheld(fresh("signal.signal(signal.SIGCHLD, signal.SIG_IGN)\n"
                                  + FIRST_PHASE.format(CHILD)))

    def test_sigchld_ignored_only_during_the_phase_start_is_withheld(self):
        self.check_withheld(fresh(
            "signal.signal(signal.SIGCHLD, signal.SIG_IGN)\n" + FIRST_PHASE.format(
                CHILD + "; signal.signal(signal.SIGCHLD, signal.SIG_DFL)")))

    def test_no_child_wait_flag_set_outside_python_withholds_child_cpu(self):
        # Default handler plus SA_NOCLDWAIT, installed directly so Python cannot know.
        self.check_withheld(fresh(
            "import ctypes\naction = ctypes.create_string_buffer(256)\n"
            "action[136:140] = (2).to_bytes(4, sys.byteorder)\n"
            "assert ctypes.CDLL(None).sigaction(int(signal.SIGCHLD), action, None) == 0\n"
            "assert signal.getsignal(signal.SIGCHLD) == signal.SIG_DFL\n"
            + FIRST_PHASE.format(CHILD)))


class SmokeTests(unittest.TestCase):
    def setUp(self):
        reap_all()
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))

    def test_each_workload_reports_work_and_bytes_per_phase(self):
        for name, unique, references in (("rust", 2, 2), ("npm", 2, 3), ("scratch_rust", 36, 36)):
            with self.subTest(name=name):
                root = self.root / name
                root.mkdir()
                result = overhead.measure(root, name, pairs=2, size=64)
                self.assertEqual((result["fixture"], result["pairs"]), ("synthetic", 2))
                cold, warm = result["summary"]["cold"], result["summary"]["warm"]
                self.assertEqual((cold["verified_bytes"], cold["reused_bytes"]), (64 * unique, 0))
                self.assertEqual((warm["verified_bytes"], warm["reused_bytes"]), (0, 64 * unique))
                for phase in (cold, warm):
                    self.assertEqual((phase["unique"], phase["references"], phase["samples"]),
                                     (unique, references, 2))
                    self.assertGreater(phase["median_elapsed_ns"], 0)
                self.assertEqual(result["samples"]["cold"][0]["counts"], {"verified": unique})
                self.assertEqual(result["samples"]["warm"][1]["counts"], {"reused": unique})
                text = json.dumps(result)
                self.assertNotIn(str(self.root), text)
                for word in ("saving", "saved", "speedup", "ratio", "percent"):
                    self.assertNotIn(word, text)

    def test_scripted_meter_flows_through_unchanged(self):
        def counter(step):
            value = 0

            def read():
                nonlocal value
                value += step
                return value
            return read
        meter = Meter(elapsed_ns=counter(50), cpu_self_ns=counter(7),
                      cpu_children_ns=lambda: 0, children_outstanding=lambda: False,
                      descendants_adopted=lambda: True, children_auto_reaped=lambda: False,
                      read_syscall_bytes=lambda: (_ for _ in ()).throw(Unavailable("no_io")))
        result = overhead.measure(self.root, "rust", pairs=1, size=64, meter=meter)
        for phase in ("cold", "warm"):
            self.assertEqual(result["samples"][phase], [{
                "elapsed_ns": 50, "cpu_self_ns": 7, "cpu_children_ns": 0, "cpu_total_ns": 7,
                "read_syscall_bytes": None, "unavailable": {"read_syscall_bytes": "no_io"},
                "verified_bytes": 128 if phase == "cold" else 0,
                "reused_bytes": 0 if phase == "cold" else 128,
                "references": 2, "unique": 2,
                "counts": {"verified" if phase == "cold" else "reused": 2}}])
            self.assertEqual(result["summary"][phase]["unavailable"],
                             {"median_read_syscall_bytes": "unavailable_samples:no_io"})

    def test_blocked_request_raises_instead_of_reporting(self):
        (self.root / "archives").mkdir()
        with self.assertRaises(Exception):
            overhead.measure(self.root, "rust", pairs=1, size=64)

    def test_command_line_prints_one_json_object(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            overhead.main(["--workload", "npm", "--pairs", "1", "--size", "32",
                           "--dir", str(self.root)])
        report = json.loads(output.getvalue())
        self.assertEqual(set(report), {"note", "orphaned_descendants_visible",
                                       "whole_run_including_setup", "workloads"})
        self.assertEqual(list(report["workloads"]), ["npm"])
        self.assertEqual(list(self.root.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
