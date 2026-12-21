"""Meter cold and warm preflight: elapsed time, CPU time, work and bytes, kept apart.

benchmark.py and benchmark_scratch.py report wall time alone. This reuses their
synthetic fixtures and adds the CPU the process tree really spent. Every value
is either measured or listed under "unavailable" with a reason. Nothing is
estimated, and no saving is derived: the fixtures are opaque stand-ins in RAM.

CPU is the sum of two kernel counters that never overlap.
  cpu_self_ns      this process, all threads (CLOCK_PROCESS_CPUTIME_ID)
  cpu_children_ns  descendants that ended and were waited for (RUSAGE_CHILDREN)
The kernel moves a child's time into the second counter once, when it is
reaped, and never into the first. A phase with a child still running or not yet
reaped therefore has an incomplete total, reported as unavailable, not as zero.
Completeness needs positive evidence, because a child can be started and
discarded unbilled (SIGCHLD ignored for a moment) between two readings. The
namespace's process-id counter is read at both edges. Descendant CPU, read
bytes and the CPU total are reported only if every process started in between
was one this meter joined itself with Meter.join. Anything else, including a
process started by an unrelated program, withholds them with a reason.
While SIGCHLD is ignored at either edge the same counters are withheld. A descendant whose parent ended first is billed to whichever process adopts it.
Unless this process could make itself that adopter, descendant CPU and every
total built on it are withheld, because such a descendant would go unseen.
"""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import platform
import signal
from statistics import median
import sys
import tempfile
import time

# Loaded here, never inside a phase, so their own file reads are not measured.
try:
    import ctypes
    _libc = ctypes.CDLL(None, use_errno=True)
except (ImportError, OSError):
    _libc = None
try:
    import resource
except ImportError:
    resource = None

from benchmark import fixture
from benchmark_scratch import ScratchFixture
import preflight

TIMES = ("elapsed_ns", "cpu_self_ns", "cpu_children_ns", "cpu_total_ns", "read_syscall_bytes")
WORK = ("verified_bytes", "reused_bytes", "references", "unique")
PHASES = ("cold", "warm")
NOTE = ("Synthetic stand-in archives in RAM. cold is the first request of a fresh "
        "in-process Batch, warm the next one. Fixture and workspace setup is outside "
        "both. These numbers describe this run only and show no saving.")


class Unavailable(Exception):
    """A counter this host cannot supply. The argument is a short stable reason."""


def elapsed_ns():
    return time.perf_counter_ns()


def cpu_self_ns():
    try:
        return time.clock_gettime_ns(time.CLOCK_PROCESS_CPUTIME_ID)
    except (AttributeError, OSError):
        raise Unavailable("no_process_cpu_clock") from None


def cpu_children_ns():
    try:
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    except (AttributeError, OSError):
        raise Unavailable("no_children_rusage") from None
    # The kernel reports whole microseconds. Round each back before adding.
    return (round(usage.ru_utime * 1e6) + round(usage.ru_stime * 1e6)) * 1000


def children_outstanding():
    """True while any child is running or unreaped. Looks without reaping."""
    try:
        os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG | os.WNOWAIT)
    except ChildProcessError:
        return False
    except (AttributeError, OSError):
        raise Unavailable("no_child_inspection") from None
    return True


def _read_io():
    """Return the kernel's read counter and how many bytes reading it consumed."""
    descriptor = os.open("/proc/self/io", os.O_RDONLY)
    try:
        chunks = []
        while chunk := os.read(descriptor, 4096):
            chunks.append(chunk)
    finally:
        os.close(descriptor)
    data = b"".join(chunks)
    fields = dict(line.split(b": ") for line in data.splitlines())
    return int(fields[b"rchar"]), len(data)


_own_reads = 0  # Bytes this module itself has read from the counter file so far.


def read_syscall_bytes():
    """Bytes returned by read calls to this process and its reaped children.

    Reading the counter is itself a read, and the kernel adds it once that read
    has returned. Each such read is tallied at its actual length and taken off
    later values, so no phase is charged for the meter's own reads.
    """
    global _own_reads
    try:
        value, consumed = _read_io()
    except (OSError, KeyError, ValueError):
        raise Unavailable("no_process_io_counter") from None
    measured = value - _own_reads
    _own_reads += consumed
    return measured


def process_ids_issued():
    """The last process id handed out in this namespace. It rises with every start."""
    global _own_reads
    try:
        descriptor = os.open("/proc/sys/kernel/ns_last_pid", os.O_RDONLY)
        try:
            data = os.read(descriptor, 64)
            _own_reads += len(data) + len(os.read(descriptor, 64))
        finally:
            os.close(descriptor)
        return int(data)
    except (OSError, ValueError):
        raise Unavailable("no_process_start_counter") from None


def adopt_orphans():
    """Ask Linux to reparent orphaned descendants here, so they stay visible."""
    try:
        return _libc.prctl(36, 1, 0, 0, 0) == 0  # PR_SET_CHILD_SUBREAPER
    except (OSError, AttributeError):
        return False


def children_auto_reaped():
    """True when the kernel discards ended children without billing them here.

    That happens while SIGCHLD is ignored or carries SA_NOCLDWAIT. The kernel's
    own record is read, since a setting made outside Python is otherwise unseen.
    """
    if (_libc is None or not sys.platform.startswith("linux")
            or platform.machine() not in ("x86_64", "aarch64")):
        raise Unavailable("no_sigchld_inspection")
    # Linux struct sigaction on these machines: handler, 128-byte mask, int flags.
    action = ctypes.create_string_buffer(256)
    try:
        if _libc.sigaction(int(signal.SIGCHLD), None, action) != 0:
            raise OSError
    except (OSError, AttributeError):
        raise Unavailable("no_sigchld_inspection") from None
    handler = int.from_bytes(action.raw[:8], sys.byteorder)
    flags = int.from_bytes(action.raw[136:140], sys.byteorder)
    return handler == 1 or bool(flags & 2)  # SIG_IGN or SA_NOCLDWAIT


SOURCES = {"elapsed_ns": elapsed_ns, "cpu_self_ns": cpu_self_ns,
           "cpu_children_ns": cpu_children_ns, "read_syscall_bytes": read_syscall_bytes,
           "children_outstanding": children_outstanding,
           "descendants_adopted": adopt_orphans,
           "children_auto_reaped": children_auto_reaped,
           "process_ids_issued": process_ids_issued}
# Read outermost. The two clocks are read innermost, right around the work.
CLOCKS = ("cpu_self_ns", "elapsed_ns")
# Counters that also cover reaped children, so an unreaped one leaves them short.
TREE = ("cpu_children_ns", "read_syscall_bytes")


class Meter:
    """Take each counter before and after a phase. Sources can be replaced in tests.

    The default meter makes this process the adopter of orphaned descendants,
    which lasts for the life of the process.
    """

    def __init__(self, **sources):
        unknown = set(sources) - set(SOURCES)
        if unknown:
            raise TypeError("unknown source " + sorted(unknown)[0])
        self._sources = {**SOURCES, **sources}
        self._joined = 0
        # Use every real counter once now, so first-use costs precede any phase.
        for name, source in SOURCES.items():
            if name not in sources:
                try:
                    source()
                except Unavailable:
                    pass

    def join(self, child):
        """Wait for a direct child and note that the kernel billed it here.

        Takes a process id or a subprocess.Popen. Returns the exit status and the
        child's own resource usage. A child the kernel already discarded raises
        ChildProcessError and is not noted, which leaves the phase unverified.
        """
        pid = getattr(child, "pid", child)
        _, status, usage = os.wait4(pid, 0)
        self._joined += 1
        if child is not pid:
            child.returncode = os.waitstatus_to_exitcode(status)
        return status, usage

    def _read(self, names):
        values = {"joined": self._joined}
        for name in names:
            try:
                values[name] = self._sources[name]()
            except Unavailable as error:
                values[name] = error
        return values

    @contextmanager
    def phase(self):
        result = {}
        slow = [name for name in self._sources if name not in CLOCKS]
        # Slow counters first and clocks last, so no probe runs inside a clock interval.
        before = self._read(slow + list(CLOCKS))
        try:
            yield result
        finally:
            after = self._read(list(reversed(CLOCKS)) + slow)
            result.update(self._difference(before, after))

    @staticmethod
    def _difference(before, after):
        values, reasons = {}, {}
        started = (before["process_ids_issued"], after["process_ids_issued"])
        for name in TIMES[:3] + TIMES[4:]:
            first, last = before[name], after[name]
            failure = first if isinstance(first, Unavailable) else last
            if isinstance(failure, Unavailable):
                reasons[name] = str(failure)
            elif last < first:
                reasons[name] = "counter_went_backwards"
            else:
                values[name] = last - first
        adopted = (before["descendants_adopted"], after["descendants_adopted"])
        states = (before["children_outstanding"], after["children_outstanding"])
        discarded = (before["children_auto_reaped"], after["children_auto_reaped"])
        for name in TREE:
            if name not in values:
                continue
            failure = next((s for s in discarded + adopted + states + started
                            if isinstance(s, Unavailable)), None)
            if failure is not None:
                reasons[name] = str(failure)
            elif any(discarded):
                reasons[name] = "children_auto_reaped"
            elif not all(adopted):
                reasons[name] = "descendant_adoption_failed"
            elif any(states):
                reasons[name] = "children_outstanding"
            elif started[1] - started[0] != after["joined"] - before["joined"]:
                reasons[name] = "unaccounted_process_start"
            if name in reasons:
                del values[name]
        if "cpu_self_ns" in values and "cpu_children_ns" in values:
            values["cpu_total_ns"] = values["cpu_self_ns"] + values["cpu_children_ns"]
        else:
            reasons["cpu_total_ns"] = "incomplete_cpu:" + ",".join(
                n for n in ("cpu_self_ns", "cpu_children_ns") if n in reasons)
        return {**{name: values.get(name) for name in TIMES}, "unavailable": reasons}


def _standard(kind):
    def build(root, size):
        workspace, profile = fixture(root, kind, size)
        return preflight.Batch, lambda run, phase: (workspace, profile)
    return build


def _scratch(root, size):
    host = ScratchFixture(root, size)
    return (lambda: preflight.Batch(scratch_root=host.scratch_root),
            lambda run, phase: host.request(f"{phase}-{run}", compact=phase == "warm"))


WORKLOADS = {"rust": ("rust", _standard("rust")), "npm": ("npm", _standard("npm")),
             "scratch_rust": ("rust", _scratch)}


def measure(root: Path, name, *, pairs=3, size=4096, meter=None):
    """Run cold then warm requests in fresh batches and return every sample."""
    meter = meter or Meter()
    kind, build = WORKLOADS[name]
    new_batch, request = build(root, size)
    samples = {phase: [] for phase in PHASES}
    for pair in range(pairs):
        batch = new_batch()
        for phase in PHASES:
            arguments = request(pair, phase)
            with meter.phase() as sample:
                report = batch.prepare(kind, *arguments)
            if not report["eligible"]:
                raise RuntimeError(report.get("reason", "blocked"))
            sample.update({key: report[key] for key in WORK}, counts=report["counts"])
            # The label must describe the work done, or the sample means nothing.
            total = sample["verified_bytes"] + sample["reused_bytes"]
            if total == 0 or sample["reused_bytes" if phase == "cold" else "verified_bytes"]:
                raise RuntimeError(f"{phase} request did unexpected work")
            samples[phase].append(sample)
    return {"fixture": "synthetic", "pairs": pairs, "archive_bytes_each": size,
            "summary": {phase: summarize(samples[phase]) for phase in PHASES},
            "samples": samples}


def summarize(samples):
    """Median of each counter, only where every sample measured it."""
    summary, reasons = {}, {}
    for name in TIMES:
        values = [sample[name] for sample in samples]
        if samples and None not in values:
            summary["median_" + name] = int(median(values))
        else:
            summary["median_" + name] = None
            missing = sorted({s["unavailable"][name] for s in samples if s[name] is None})
            reasons["median_" + name] = "unavailable_samples:" + ",".join(missing or ["none"])
    for name in WORK:
        distinct = {sample[name] for sample in samples}
        summary[name] = distinct.pop() if len(distinct) == 1 else None
        if summary[name] is None:
            reasons[name] = "samples_differ" if distinct else "unavailable_samples:none"
    return {**summary, "samples": len(samples), "unavailable": reasons}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--workload", action="append", choices=sorted(WORKLOADS))
    parser.add_argument("--pairs", type=int, default=3)
    parser.add_argument("--size", type=int, default=4096, help="bytes per synthetic archive")
    parser.add_argument("--dir", default="/dev/shm", help="parent of the private scratch area")
    options = parser.parse_args(argv)
    if options.pairs < 1 or options.size < 1:
        parser.error("--pairs and --size must be positive")
    meter = Meter()
    results = {}
    with meter.phase() as run:
        for name in options.workload or sorted(WORKLOADS):
            with tempfile.TemporaryDirectory(dir=options.dir, prefix="overhead-") as directory:
                results[name] = measure(Path(directory), name, pairs=options.pairs,
                                        size=options.size, meter=meter)
    print(json.dumps({"note": NOTE, "orphaned_descendants_visible": adopt_orphans(),
                      "whole_run_including_setup": run, "workloads": results},
                     sort_keys=True))


if __name__ == "__main__":
    main()
