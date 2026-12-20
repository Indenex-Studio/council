"""Compare simultaneous duplicate requests in isolated and shared host sessions."""
from collections import Counter
from contextlib import ExitStack
import json
import multiprocessing
from pathlib import Path
from statistics import median
import tempfile
import time
from unittest.mock import patch

from benchmark_scratch import ScratchFixture
from claims import Scope, Session
import preflight


WORKERS = 3
PAIRS = 5
SIZE = 128 * 1024


def _worker(session, scope, workspace, profile, keys, barrier, writer):
    # Both arms start together. Wait again just once, after all requests have
    # recorded their arrival, so even very fast failures genuinely overlap.
    original = Session._claim
    prepare = preflight.Batch.prepare
    first = True
    attempts = 0
    verified = 0

    def counted(self, *args, **kwargs):
        nonlocal attempts, verified
        attempts += 1
        result = prepare(self, *args, **kwargs)
        verified += result["verified_bytes"]
        return result

    def together(self, *args, **kwargs):
        nonlocal first
        if first:
            first = False
            barrier.wait(timeout=3)
        return original(self, *args, **kwargs)

    with (writer, patch.object(Session, "_claim", together),
          patch.object(preflight.Batch, "prepare", counted)):
        barrier.wait(timeout=3)
        start = time.monotonic_ns()
        cpu = time.process_time_ns()
        report, inputs = session.prepare(scope, "rust", workspace, profile,
                                         scratch_root=workspace.parent,
                                         lease_ms=3000, wait_ms=5000)
        cpu = time.process_time_ns() - cpu
        finish = time.monotonic_ns()
        if first:
            raise RuntimeError("request missed the claim barrier")
        status = report["status"]
        if attempts != int(status in ("prepared", "failed")):
            raise RuntimeError("unexpected duplicate archive preparation")
        if status == "prepared":
            if inputs.keys() != keys or not all(type(b) is bytes and len(b) == SIZE
                                                 for b in inputs.values()):
                raise RuntimeError("incomplete prepared archive set")
        elif inputs:
            raise RuntimeError("unprepared request received archive bytes")
        # Only a fixed-size summary crosses the pipe. No worker shares inputs.
        writer.send_bytes(json.dumps({
            "status": status, "start": start, "finish": finish, "cpu": cpu,
            "returned": sum(map(len, inputs.values())), "attempts": attempts,
            "verified": verified, "reason": report.get("reason"),
        }).encode())


def _cohort(request, *, shared, failure):
    ctx = multiprocessing.get_context("fork")
    barrier = ctx.Barrier(WORKERS)
    producers = 1 if shared else WORKERS
    children = []
    readers = []
    with ExitStack() as stack:
        sessions = [stack.enter_context(Session()) for _ in range(producers)]
        deadline = time.monotonic() + 10
        try:
            for i in range(WORKERS):
                reader, writer = ctx.Pipe(duplex=False)
                readers.append(stack.enter_context(reader))
                with writer:
                    child = ctx.Process(target=_worker,
                                        args=(sessions[i % producers], *request, barrier, writer))
                    child.start()
                    children.append(child)
            # Each child sends one tiny frame, safely below pipe capacity.
            for child in children:
                child.join(max(0, deadline - time.monotonic()))
                if child.exitcode is None:
                    raise TimeoutError("claim benchmark exceeded cohort deadline")
                if child.exitcode != 0:
                    raise RuntimeError("claim benchmark child failed")
            rows = [json.loads(reader.recv_bytes(512)) for reader in readers]
        finally:
            for child in children:
                if child.is_alive():
                    child.kill()
                    child.join(1)
                child.close()

    roles = Counter(row["status"] for row in rows)
    prepared = sum(row["returned"] for row in rows)
    verified = sum(row["verified"] for row in rows)
    for row in rows:
        if row["reason"] != (failure if row["status"] == "failed" else None):
            raise RuntimeError("incorrect failure reason")
    expected = {"failed" if failure else "prepared": producers}
    if shared:
        expected["duplicate_failed" if failure else "suppressed"] = WORKERS - 1
    if (roles != expected or prepared != (0 if failure else producers * 36 * SIZE)
            or verified != producers * (35 if failure else 36) * SIZE):
        raise RuntimeError(f"unexpected claim outcomes: {roles}, {prepared} bytes")
    return {
        "roles": dict(roles), "prepared_bytes": prepared, "verified_bytes": verified,
        "attempts": sum(row["attempts"] for row in rows),
        "wall_ms": (max(r["finish"] for r in rows) - min(r["start"] for r in rows)) / 1e6,
        "cpu_ms": sum(r["cpu"] for r in rows) / 1e6,
    }


def benchmark(root):
    host = ScratchFixture(root, size=SIZE)
    sample = host.archives[-1]

    def compare(case, pairs):
        samples = {"independent": [], "shared": []}
        for pair in range(pairs):
            ws, profile = host.request(f"{case}-{pair}")
            pins, refs = preflight.inventory("rust", ws)
            key = preflight.environment("rust", ws, pins, profile, host.scratch_root)[1]
            scope = Scope(project=host.spec["project"], trust_domain=host.spec["trust_domain"],
                          runner=host.spec["runner"], host="fixture-host", execution_key=key)
            request = (scope, ws, profile, {a.key for a in refs})
            # Alternate which arm runs first. Every cohort uses fresh sessions.
            for arm in (reversed(samples) if pair % 2 else samples):
                reason = None if case == "complete" else case + "_archive"
                samples[arm].append(_cohort(request, shared=arm == "shared", failure=reason))
        return {
            arm: {"cohorts": pairs, "roles_per_cohort": rows[0]["roles"],
                  "attempts_per_cohort": rows[0]["attempts"],
                  "verified_bytes_per_cohort": rows[0]["verified_bytes"],
                  "prepared_bytes_per_cohort": rows[0]["prepared_bytes"],
                  "median_wall_ms": round(median(r["wall_ms"] for r in rows), 3),
                  "median_cpu_ms": round(median(r["cpu_ms"] for r in rows), 3)}
            for arm, rows in samples.items()
        }

    result = {"workers": WORKERS, "fixture": "synthetic_rust", "complete": compare("complete", PAIRS)}
    sample.rename(root / "original")
    sample.write_bytes(b"!" * SIZE)
    sample.chmod(0o444)
    result["corrupt_archive"] = compare("corrupt", 1)
    sample.rename(root / "corrupt")
    result["missing_archive"] = compare("missing", 1)
    return result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="claims-") as directory:
        print(json.dumps(benchmark(Path(directory)), sort_keys=True))
