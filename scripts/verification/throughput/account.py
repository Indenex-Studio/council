"""Offline task accounting for T203 row batches. See README.md for semantics."""

import json
import sys
from collections import defaultdict

SIDES = ("baseline", "candidate")
FIELDS = ("project", "cohort", "task", "subscription", "provider", "model")
LIMIT = 1 << 20


def require(condition, message):
    if not condition:
        raise ValueError(message)


def count(value):
    require(type(value) is int and 0 <= value <= 100_000_000_000, "invalid measurement")
    return value


def label(value):
    require(isinstance(value, str) and value.strip() and len(value.encode()) <= 128,
            "invalid label")
    return value


def dimension(row):
    model = row.get("model")
    fields = tuple(label(row[f]) for f in FIELDS[:-1]) + (label(model) if model else None,)
    concurrency = count(row["concurrency"])
    require(concurrency > 0, "zero concurrency")
    if row.get("model_confirmed") is not True or any(
        not value or value.casefold() == "unknown" for value in fields
    ):
        return None
    return fields + (concurrency,)


def validate(row):
    attempts = row["attempt_ms"]
    require(isinstance(attempts, list) and 1 <= len(attempts) <= 32, "invalid attempts")
    for ms in attempts:
        count(ms)
    worker = row.get("worker_ms")
    if worker is not None:
        require(isinstance(worker, list) and len(worker) == len(attempts),
                "worker_ms must align with attempt_ms")
        for ms in worker:
            count(ms)
    if row.get("corrections") is not None:
        count(row["corrections"])
    count(row["latency_ms"])
    if "planned" in row:
        require(isinstance(row["planned"], list) and len(row["planned"]) <= 64,
                "invalid planned checks")
    names = row["required"]
    require(isinstance(names, list) and len(names) <= 64 and
            len({label(name) for name in names}) == len(names), "invalid requirements")
    require(isinstance(row["checks"], dict) and len(row["checks"]) <= 64, "invalid checks")
    require(row["outcome"] in ("accepted", "merged", "failed", "unknown"), "invalid outcome")
    require(type(row.get("censored", False)) is bool and
            (not row.get("censored") or row["outcome"] == "unknown"), "invalid censoring")


def complete_checks(row):
    return bool(row["required"]) and all(
        row["checks"].get(name) == "pass" and name in row.get("planned", row["required"])
        for name in row["required"]
    ) and all(status in ("pass", "skipped") for status in row["checks"].values())


def summary(rows, window):
    accepted = [r for r in rows if r["outcome"] in ("merged", "accepted")]
    merged = sum(r["outcome"] == "merged" for r in rows)
    worker = (sum(sum(r["worker_ms"]) for r in rows)
              if rows and all(r.get("worker_ms") is not None for r in rows) else None)
    known = [r for r in accepted if r.get("corrections") is not None]
    return {
        "recorded_tasks": len(rows),
        "accepted": len(accepted),
        "merged": merged,
        "failed": sum(r["outcome"] == "failed" for r in rows),
        "censored": sum(r.get("censored", False) for r in rows),
        "unknown": sum(r["outcome"] == "unknown" and not r.get("censored") for r in rows),
        "attempts": sum(len(r["attempt_ms"]) for r in rows),
        "retries": sum(len(r["attempt_ms"]) - 1 for r in rows),
        "verification_compute_ms": sum(sum(r["attempt_ms"]) for r in rows) if rows else None,
        "worker_ms": worker,
        "worker_ms_per_acceptance": worker / len(accepted) if worker is not None and accepted else None,
        "wall_window_ms": window,
        "accepted_per_hour": len(accepted) * 3_600_000 / window if rows else None,
        "accepted_per_day": len(accepted) * 86_400_000 / window if rows else None,
        "corrections_through_acceptance": (
            sum(r["corrections"] for r in accepted) if accepted and len(known) == len(accepted) else None
        ),
        "accepted_missing_corrections": len(accepted) - len(known),
        "first_pass_count": (sum(r["corrections"] == 0 and len(r["attempt_ms"]) == 1
                                 and complete_checks(r) for r in known)
                             if len(known) == len(accepted) else None),
        "accepted_task_latency_ms": {r["id"]: r["latency_ms"] for r in accepted},
    }


def account(batch):
    kind = batch["kind"]
    require(kind in ("observed", "simulated", "projected"), "invalid kind")
    ids = batch["expected_ids"]
    require(isinstance(ids, list) and 1 <= len(ids) <= 256 and
            len({label(i) for i in ids}) == len(ids), "invalid roster")
    rows = batch["rows"]
    require(isinstance(rows, list) and len(rows) <= 512, "invalid row count")
    indexed = {side: {} for side in SIDES}
    keys = {}
    for row in rows:
        side, task = row["side"], row["id"]
        require(row["kind"] == kind, "mixed evidence")
        require(side in SIDES and task in ids, "outside roster")
        require(task not in indexed[side], "duplicate task side")
        validate(row)
        keys[side, task] = dimension(row)
        indexed[side][task] = row

    report = {"kind": kind, "expected_tasks_per_side": len(ids)}
    for side, records in indexed.items():
        window = count(batch[side + "_window_ms"])
        require(window > 0, "empty window")
        groups = defaultdict(list)
        unconfirmed = []
        for task in sorted(records):
            key = keys[side, task]
            if key is None:
                unconfirmed.append(task)
            else:
                groups[key].append(records[task])
        report[side] = {
            "recorded": summary([records[i] for i in sorted(records)], window),
            "missing_ids": sorted(set(ids) - records.keys()),
            "censored_ids": sorted(i for i, r in records.items() if r.get("censored")),
            "unknown_ids": sorted(i for i, r in records.items()
                                  if r["outcome"] == "unknown" and not r.get("censored")),
            "unconfirmed_dimensions": unconfirmed,
            "cohorts": [
                {**dict(zip(FIELDS + ("concurrency",), key)), **summary(group, window)}
                for key, group in sorted(groups.items())
            ],
        }

    # Never drop unmatched, unfinished or failed tasks to improve a comparison.
    matched = []
    for task in sorted(ids):
        a, b = (indexed[side].get(task) for side in SIDES)
        if (a and b and keys["baseline", task] is not None
                and keys["baseline", task] == keys["candidate", task]
                and set(a["required"]) == set(b["required"])):
            matched.append(task)
    report["matched_ids"] = matched
    report["measured_comparison"] = None
    if (kind == "observed" and not batch.get("compare_models") and len(matched) == len(ids)
            and all(r["outcome"] != "unknown" and r.get("corrections") is not None
                    and r.get("worker_ms") is not None and r["required"] for r in rows)):
        report["measured_comparison"] = {
            side: summary([indexed[side][i] for i in matched], batch[side + "_window_ms"])
            for side in SIDES
        }
    return report


if __name__ == "__main__":
    try:
        data = sys.stdin.buffer.read(LIMIT + 1)
        require(len(data) <= LIMIT, "batch exceeds 1 MiB")
        print(json.dumps(account(json.loads(data)), sort_keys=True, allow_nan=False))
    except (KeyError, TypeError, ValueError, RecursionError) as error:
        sys.exit(f"Invalid throughput batch: {error}")
