"""Offline T226 transition timings. Input contract and source pins in README.md."""

import json
import statistics
import sys

from account import LIMIT, SIDES, count, dimension, label, require
from importer import records, unique

METRICS = ("queue_delay_ms", "worker_idle_ms", "implementation_to_review_ms",
           "review_to_acceptance_ms", "verdict_to_acceptance_ms", "queue_to_acceptance_ms")
PASSIVE = {"wake", "heartbeat", "delivery", "ack", "restart"}
REVIEW = {"registered", "reviewed", "accepted"}


def stamp(event):
    if event.get("epoch") is None or event.get("at_ms") is None:
        return None
    return label(event["epoch"]), count(event["at_ms"])


def interval(start, end):
    if start is None or end is None or start[0] != end[0] or start[1] > end[1]:
        return None
    return end[1] - start[1]


def idle_total(times, expected):
    """A complete independent list of idle starts distinguishes zero from lost data."""
    if expected is None:
        return None
    require(isinstance(expected, list) and len(expected) <= 64, "invalid idle coverage")
    seqs = {count(s) for s in expected}
    if seqs != {key[1] for key in times if isinstance(key, tuple)}:
        return None
    windows = []
    for seq in seqs:
        start, end = times.get(("idle", seq)), times.get(("resumed", seq))
        if interval(start, end) is None:
            return None
        windows.append((start, end))
    # Duplicate replay cannot add time. Count overlapping intervals once.
    total = 0
    last = None
    for start, end in sorted(windows):
        if last is None or last[0] != start[0] or last < start:
            last = start
        if last < end:
            total += end[1] - last[1]
            last = end
    return total


def timings(row, notices):
    result = dict.fromkeys(METRICS)
    if not row.get("dispatch") or not row["dispatch"].get("attempt"):
        return result
    binding = row["dispatch"]
    project = label(row["project"])
    worker, owner = label(binding["id"]), label(binding["owner"])
    attempt, generation = count(binding["attempt"]), count(binding["generation"])
    revision = label(binding["revision"])
    require(attempt > 0, "unbound attempt")
    expected = (project, owner, worker, revision, attempt, generation)
    target = row.get("target") or {}
    if target:
        if target.get("head") is not None:
            label(target["head"])
        if target.get("version") is not None:
            require(count(target["version"]) > 0, "invalid review version")
        if target.get("receipt") is not None:
            label(target["receipt"])
    times = {}
    for e in records(row.get("transitions", []), 256):
        event = e["event"]
        require(e.get("kind", row["kind"]) == row["kind"], "mixed transition evidence")
        if event in PASSIVE or e.get("committed") is not True:
            continue
        if event == "notice" and (e.get("status") != "idle" or not e.get("turn")
                                  or e.get("current") != 1):
            continue  # Includes T220 unpublished-work retries and interrupted workers.
        for field in ("attempt", "generation", "version", "queue_seq"):
            if e.get(field) is not None:
                count(e[field])
        if event == "queued":
            # Enrollment precedes the attempt. Join only by the preserved FIFO ticket.
            if (binding.get("queue_seq") is None or e.get("queue_seq") != count(binding["queue_seq"])
                    or (e.get("project"), e.get("owner"), e.get("worker"), e.get("revision"))
                    != expected[:4]):
                continue
        elif (e.get("project"), e.get("owner"), e.get("worker"), e.get("revision"),
              e.get("attempt"), e.get("generation")) != expected:
            continue
        key = event
        if event == "notice":
            seq = count(e["seq"])
            require(seq > 0, "invalid notice sequence")
            identity = row["side"], project, owner, seq
            payload = expected, label(e["turn"]), stamp(e)
            require(notices.setdefault(identity, payload) == payload, "conflicting notice")
            key = ("idle", seq)
        elif event == "resumed":
            key = ("resumed", count(e["idle_seq"]))
        elif event in REVIEW or event == "implemented":
            if (not target.get("head") or not target.get("version")
                    or e.get("head") != target["head"] or e.get("version") != target["version"]):
                continue
            if event in REVIEW and (not target.get("receipt") or e.get("receipt") != target["receipt"]):
                continue
            if event == "accepted" and (e.get("verified") is not True
                                         or row.get("outcome") not in ("accepted", "merged")):
                continue
            if event == "reviewed" and e.get("passed") is not True:
                continue
        else:
            require(event in ("queued", "running"), "unknown transition")
        value = stamp(e)
        require(times.setdefault(key, value) == value, "conflicting transition")

    queued, running, implemented, registered, reviewed, accepted = (
        times.get(k) for k in ("queued", "running", "implemented", "registered", "reviewed", "accepted")
    )
    result["queue_delay_ms"] = interval(queued, running)
    result["worker_idle_ms"] = idle_total(times, row.get("idle_seqs"))
    result["implementation_to_review_ms"] = interval(implemented, registered)
    result["review_to_acceptance_ms"] = interval(registered, accepted)
    result["verdict_to_acceptance_ms"] = interval(reviewed, accepted)
    result["queue_to_acceptance_ms"] = interval(queued, accepted)
    return result


def distribution(values):
    if not values:
        return None
    ordered = sorted(values)
    return {"median_ms": statistics.median(ordered), "p95_ms": ordered[-1 - len(ordered) // 20]}


def cohort(row):
    if (row.get("model_confirmed") is not True or not row.get("required")
            or not all(row.get(k) for k in ("project", "provider", "subscription", "task",
                                            "cohort", "model", "concurrency"))):
        return None
    require(isinstance(row["required"], list) and len(row["required"]) <= 64, "invalid requirements")
    dims = dimension(row)
    return (dims, frozenset(label(k) for k in row["required"])) if dims else None


def report(batch):
    kind = batch["kind"]
    require(kind in ("observed", "simulated", "projected"), "invalid evidence kind")
    ids = batch["expected_ids"]
    require(isinstance(ids, list) and 1 <= len(ids) <= 256 and
            len({label(i) for i in ids}) == len(ids), "invalid roster")
    notices, seen, keys, snapshots = {}, {}, {}, {}
    pairs = {i: {} for i in sorted(ids)}
    for row in records(batch["rows"], 512):
        task, side = row["id"], row["side"]
        require(task in pairs and side in SIDES and row["kind"] == kind, "unexpected row")
        if side in pairs[task]:
            require(snapshots[task, side] == row, "conflicting task side")
            continue
        snapshots[task, side] = row
        binding = row.get("dispatch")
        if binding and binding.get("attempt"):
            key = side, label(row["project"]), label(binding["id"]), count(binding["attempt"])
            require(seen.setdefault(key, task) == task, "dispatch reused")
        pairs[task][side] = timings(row, notices)
        keys[task, side] = cohort(row)

    matched = [i for i in pairs if keys.get((i, "baseline")) is not None
               and keys[i, "baseline"] == keys.get((i, "candidate"))]
    metrics = {}
    for name in METRICS:
        sample = [i for i in matched if all(pairs[i][s][name] is not None for s in SIDES)]
        metrics[name] = {
            "comparable_pairs": len(sample),
            "observed_pairs": len(sample) if kind == "observed" else 0,
            **{s: {"known": sum(p.get(s, {}).get(name) is not None for p in pairs.values()),
                   "paired": distribution([pairs[i][s][name] for i in sample])} for s in SIDES},
        }
    return {"kind": kind, "expected_pairs": len(ids), "matched_pairs": len(matched),
            "metrics": metrics, "tasks": pairs}


if __name__ == "__main__":
    try:
        raw = sys.stdin.buffer.read(LIMIT + 1)
        require(len(raw) <= LIMIT, "batch too large")
        print(json.dumps(report(json.loads(raw, object_pairs_hook=unique)), sort_keys=True))
    except (ValueError, TypeError, KeyError, RecursionError, AttributeError):
        sys.exit("Invalid T226 timing batch")
