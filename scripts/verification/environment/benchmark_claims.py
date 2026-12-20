"""Compare simultaneous duplicate requests in isolated and shared host sessions."""
from collections import Counter
from contextlib import ExitStack
import json
import multiprocessing
import os
from pathlib import Path
from statistics import median
import tempfile
import time
from unittest.mock import patch

from benchmark_scratch import ScratchFixture
from claims import Scope, Session, _Lease
import preflight


WORKERS = 3
PAIRS = 5
SIZE = 128 * 1024
CRASH_LEASE_MS = 500


def _worker(session, scope, workspace, profile, keys, barrier, writer, crash):
    # Both arms start together. Wait again just once, after all requests have
    # recorded their arrival, so even very fast failures genuinely overlap.
    original = Session._claim
    prepare = preflight.Batch.prepare
    first = True
    attempts = 0
    verified = 0
    acquired = None

    def send(status, finish, cpu, *, returned=0, reason=None, expires=None):
        # Only one bounded summary crosses each pipe. No worker shares inputs.
        writer.send_bytes(json.dumps({
            "status": status, "start": start, "finish": finish, "cpu": cpu,
            "returned": returned, "attempts": attempts, "verified": verified,
            "reason": reason, "acquired": acquired, "expires": expires,
        }).encode())

    def counted(self, *args, **kwargs):
        nonlocal attempts, verified
        attempts += 1
        result = prepare(self, *args, **kwargs)
        verified += result["verified_bytes"]
        return result

    def together(self, *args, **kwargs):
        nonlocal first, acquired
        if first:
            first = False
            barrier.wait(timeout=3)
        claim = original(self, *args, **kwargs)
        if crash and isinstance(claim, _Lease):
            acquired = time.monotonic_ns()
            if claim.offset == 0:
                send("crashed", acquired, time.process_time_ns() - cpu_start, expires=claim.expires)
                os._exit(73)  # Committed claim, no completion or cleanup.
        return claim

    with (writer, patch.object(Session, "_claim", together),
          patch.object(preflight.Batch, "prepare", counted)):
        barrier.wait(timeout=3)
        start = time.monotonic_ns()
        cpu_start = time.process_time_ns()
        report, inputs = session.prepare(scope, "rust", workspace, profile,
                                         scratch_root=workspace.parent,
                                         lease_ms=CRASH_LEASE_MS if crash else 3000, wait_ms=5000)
        cpu = time.process_time_ns() - cpu_start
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
        send(status, finish, cpu, returned=sum(map(len, inputs.values())), reason=report.get("reason"))


def _cohort(request, *, shared, failure=None, crash=False):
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
                                        args=(sessions[i % producers], *request, barrier, writer, crash))
                    child.start()
                    children.append(child)
            # Each child sends one tiny frame, safely below pipe capacity.
            for child in children:
                child.join(max(0, deadline - time.monotonic()))
                if child.exitcode is None:
                    raise TimeoutError("claim benchmark exceeded cohort deadline")
                if child.exitcode != 0 and not (crash and child.exitcode == 73):
                    raise RuntimeError("claim benchmark child failed")
            rows = [json.loads(reader.recv_bytes(512)) for reader in readers]
            for child, row in zip(children, rows):
                if (child.exitcode == 73) != (row["status"] == "crashed"):
                    raise RuntimeError("missing crash evidence")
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
    if crash:
        expected.update(crashed=1, suppressed=WORKERS - 2)
    elif shared:
        expected["duplicate_failed" if failure else "suppressed"] = WORKERS - 1
    if (roles != expected or prepared != (0 if failure else producers * 36 * SIZE)
            or verified != producers * (35 if failure else 36) * SIZE):
        raise RuntimeError(f"unexpected claim outcomes: {roles}, {prepared} bytes")
    result = {
        "roles": dict(roles), "prepared_bytes": prepared, "verified_bytes": verified,
        "attempts": sum(row["attempts"] for row in rows),
        "wall_ms": (max(r["finish"] for r in rows) - min(r["start"] for r in rows)) / 1e6,
        "cpu_ms": sum(r["cpu"] for r in rows) / 1e6,
    }
    if crash:
        lost = next(r for r in rows if r["status"] == "crashed")
        successor = next(r for r in rows if r["status"] == "prepared")
        if successor["acquired"] < lost["expires"]:
            raise RuntimeError("early takeover")
        result.update(lease_ms=CRASH_LEASE_MS,
                      takeover_after_expiry_ms=(successor["acquired"] - lost["expires"]) / 1e6,
                      claim_to_recovery_ms=(successor["finish"] - lost["acquired"]) / 1e6)
    return result


def benchmark(root):
    host = ScratchFixture(root, size=SIZE)
    sample = host.archives[-1]

    def snapshot(name):
        ws, profile = host.request(name)
        pins, refs = preflight.inventory("rust", ws)
        key = preflight.environment("rust", ws, pins, profile, host.scratch_root)[1]
        scope = Scope(project=host.spec["project"], trust_domain=host.spec["trust_domain"],
                      runner=host.spec["runner"], host="fixture-host", execution_key=key)
        return scope, ws, profile, {a.key for a in refs}

    def compare(case, pairs):
        samples = {"independent": [], "shared": []}
        for pair in range(pairs):
            request = snapshot(f"{case}-{pair}")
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
    result["owner_crash"] = _cohort(snapshot("crash"), shared=True, crash=True)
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
