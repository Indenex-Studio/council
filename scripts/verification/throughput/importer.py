"""Read sanitized T191 benchmark rows and optional measurement joins from stdin."""

import json
import math
import re
import sys

from account import LIMIT, SIDES, account, count, label, require

KEY = ("config", "category", "fixture", "phase", "injection", "repeat", "run_id")


def records(items, limit):
    require(isinstance(items, list) and len(items) <= limit and
            all(isinstance(item, dict) for item in items), "invalid record list")
    return items


def identity(row):
    """Use the benchmark's experiment coordinates, never the input order."""
    for field in KEY[:5]:
        label(row[field])
    require(re.fullmatch("[a-f0-9]{64}", row["fixture"]), "invalid fixture")
    require(row["phase"] in ("cold", "warm"), "invalid phase")
    if "repeat" in row:
        count(row["repeat"])
    if "run_id" in row:
        label(row["run_id"])
    return tuple(row.get(k) for k in KEY)


def insert(index, key, value):
    require(index.setdefault(key, value) == value, "conflicting duplicate")


def duration(ms):
    if ms is not None:
        require(type(ms) in (int, float) and 0 <= ms <= 100_000_000_000 and
                math.isfinite(ms), "invalid duration")
    return ms


def terminal(row):
    """Only normalized checker results can establish benchmark acceptance."""
    status = row.get("status")
    require(status in (None, "verified", "failed", "abandoned"), "invalid status")
    tests, passed, escapes, retries, workers = (
        row.get(k) for k in ("tests", "passed", "escapes", "retries", "workers"))
    for n in (tests, passed, escapes, retries, workers):
        if n is not None:
            count(n)
    require(workers in (None, 1, 2) and retries in (None, 0, 1), "outside benchmark limits")
    elapsed = duration(row.get("elapsed_ms"))
    verified = duration(row.get("verified_ms"))
    busy = duration(row.get("worker_ms"))
    if workers and elapsed is not None and busy is not None:
        require(busy <= workers * elapsed, "worker time exceeds capacity")
    accepted = (status == "verified" and tests and passed == tests and verified is not None
                and (escapes == 0 or (row["config"] == "baseline" and escapes is None)))
    if verified is not None and elapsed is not None:
        require(verified <= elapsed, "verification after terminal event")
    outcome = "accepted" if accepted else "failed" if status == "failed" else "unknown"
    return dict(status=status, outcome=outcome, tests=tests, passed=passed, escapes=escapes,
                attempts=None if retries is None else 1 + retries,
                latency_ms=verified if accepted else elapsed, concurrency=workers,
                reported_worker_ms=busy, elapsed_ms=elapsed)


def snapshots(agents):
    # A generation is a monitor identity, not a retry. Never promote requested_model.
    index = {}
    for agent in records(agents, 1024):
        if agent.get("kind", "observed") != "observed":
            continue
        key = label(agent["thread_id"]), count(agent["generation"])
        provider, model = agent.get("provider"), agent.get("confirmed_model")
        if provider in ("claude", "codex") and model and label(model).casefold() != "unknown":
            insert(index, key, (provider, model))
    return index


def worker_readings(ordered, fact):
    """Union independent busy-meter samples per slot, charging overlap once."""
    if not all(m.get("busy_intervals") is not None for m in ordered):
        return None
    if not fact["concurrency"] or fact["elapsed_ms"] is None:
        return None
    covered = {}
    totals = []
    for meter in ordered:
        added = 0
        for interval in records(meter["busy_intervals"], 64):
            slot = count(interval["slot"])
            start, end = count(interval["start_ms"]), count(interval["end_ms"])
            require(slot < fact["concurrency"] and start < end <= fact["elapsed_ms"],
                    "invalid busy meter")
            previous = covered.get(slot, [])
            overlap = sum(max(0, min(b, end) - max(a, start)) for a, b in previous)
            added += end - start - overlap
            merged = []
            for a, b in sorted(previous + [(start, end)]):
                if merged and a <= merged[-1][1]:
                    merged[-1] = (merged[-1][0], max(b, merged[-1][1]))
                else:
                    merged.append((a, b))
            covered[slot] = merged
        totals.append(added)
    return totals


def enrich(fact, entry, agents, observed, owners):
    """Join independent attempt meters. Each attempt is a final, exclusive reading."""
    fact.update(provider=None, model=None, model_confirmed=False, corrections=None,
                worker_ms=None, attempt_ms=None)
    n = fact["attempts"]
    meters = {}
    for meter in records(entry.get("meters", []), 32):
        i = count(meter["attempt"])
        require(n is None or i < n, "meter outside attempt range")
        insert(meters, i, meter)
    if not n or len(meters) != n:
        return
    ordered = [meters[i] for i in range(n)]
    if all(m.get("verification_ms") is not None for m in ordered):
        fact["attempt_ms"] = [count(m["verification_ms"]) for m in ordered]
    fact["worker_ms"] = worker_readings(ordered, fact)
    if fact["worker_ms"] is not None:
        total = sum(fact["worker_ms"])
        reported = fact["reported_worker_ms"]
        require(reported is None or reported == total, "inconsistent worker totals")
        if fact["concurrency"] and fact["elapsed_ms"] is not None:
            require(total <= fact["concurrency"] * fact["elapsed_ms"], "impossible worker total")
    if all(m.get("correction_ids") is not None for m in ordered):
        rounds = set()
        for m in ordered:
            ids = m["correction_ids"]
            require(isinstance(ids, list) and len(ids) <= 64, "invalid corrections")
            rounds.update(label(i) for i in ids)
        fact["corrections"] = len(rounds)
    if not observed or not fact["concurrency"]:
        return
    identities = set()
    for m in ordered:
        links = records(m.get("agents", []), 32)
        refs = {(label(a["thread_id"]), count(a["generation"])) for a in links}
        if len({thread for thread, _ in refs}) != fact["concurrency"]:
            identities.add(None)
        for ref in refs:
            insert(owners, ref, (entry["side"], entry["id"]))
            identities.add(agents.get(ref))
    if len(identities) == 1 and None not in identities:
        fact["provider"], fact["model"] = identities.pop()
        fact["model_confirmed"] = True


def import_runs(data):
    if isinstance(data, list):
        data = {"runs": data}
    require(isinstance(data, dict), "expected benchmark array or object")
    if "plan" in data:
        data = {"runs": [data], "kind": data.get("kind")}
    runs = {}
    for row in records(data["runs"], 1024):
        require("kind" not in row or row["kind"] == data.get("kind"), "mixed evidence")
        # A redacted pre-check Council terminal event has plan coordinates but
        # no independent checker result. Its verified status alone is insufficient.
        if "plan" in row:
            plan = row["plan"]
            row = {**{k: row.get(k) for k in ("status", "elapsed_ms", "workers",
                                               "worker_ms", "retries")},
                   **{k: plan[k] for k in KEY[:4]}, "injection": "none",
                   **{k: row[k] for k in ("repeat", "run_id") if k in row}}
        key = identity(row)
        if key[5:] == (None, None):
            require(key not in runs, "ambiguous repeated run")
        insert(runs, key, terminal(row))
    require(len(runs) <= 512, "too many runs")
    roster = {}
    slots = set()
    for entry in records(data.get("roster", []), 512):
        slot = entry["side"], label(entry["id"])
        key = identity(entry["run"])
        require(slot[0] in SIDES and slot not in slots and key not in roster, "ambiguous roster")
        require(key[5] is not None or key[6] is not None, "roster needs repeat or run_id")
        roster[key] = entry
        slots.add(slot)
    require(not roster or runs.keys() <= roster.keys(), "unrostered run")
    keys = roster.keys() | runs.keys()
    require(keys and len({i for _, i in slots}) <= 256, "empty or oversized roster")
    kind = data.get("kind")
    require(kind in (None, "observed", "simulated", "projected"), "invalid kind")
    synthetic = {k[0] == "baseline" or k[4] != "none" for k in keys}
    require(len(synthetic) == 1, "mixed fixture and nonfixture runs")
    if True in synthetic:
        require(kind in (None, "simulated"), "fixture cannot supply measured outcomes")
        kind = "simulated"
    agents = snapshots(data.get("agents", []))
    owners = {}
    facts = []
    for key in sorted(keys, key=json.dumps):
        entry = roster.get(key, {})
        run = dict(zip(KEY, key))
        fact = dict(run=run, id=entry.get("id"), side=entry.get("side"), missing=key not in runs)
        fact.update(runs[key] if key in runs else terminal(run))
        enrich(fact, entry, agents, kind == "observed", owners)
        facts.append(fact)
    return {"kind": kind, "facts": facts, "accounting": project(data, facts, kind)}


def project(data, facts, kind):
    """Only fully identified, independently metered paired rosters can be compared."""
    if kind != "observed" or not data.get("roster"):
        return None
    batch = {"kind": kind, "rows": [], "expected_ids": sorted({f["id"] for f in facts})}
    for side in SIDES:
        field = side + "_window_ms"
        if data.get(field) is None:
            return None
        batch[field] = count(data[field])
    if len(facts) != 2 * len(batch["expected_ids"]):
        return None
    contexts = {}
    for f in facts:
        if f["elapsed_ms"] is None or f["elapsed_ms"] > batch[f["side"] + "_window_ms"]:
            return None
        if (not f["model_confirmed"] or f["outcome"] == "unknown"
                or any(f[k] is None for k in ("corrections", "worker_ms", "attempt_ms", "latency_ms"))):
            return None
        run = f["run"]
        context = (run["fixture"], run["phase"], run["repeat"], run["category"])
        if contexts.setdefault(f["id"], context) != context:
            return None
        row = {k: f[k] for k in ("id", "side", "provider", "model", "model_confirmed",
                                  "concurrency", "worker_ms", "attempt_ms", "corrections", "outcome")}
        # The normalized benchmark has one integrated checker and no per-check failure cause.
        row.update(kind=kind, task=run["category"], cohort=run["fixture"] + "/" + run["phase"],
                   latency_ms=round(f["latency_ms"]), required=["benchmark"],
                   checks={"benchmark": "pass" if f["outcome"] == "accepted" else "unknown"})
        for field in ("project", "subscription"):
            if not data.get(field):
                return None
            row[field] = label(data[field])
        batch["rows"].append(row)
    return account(batch)


def unique(pairs):
    obj = {}
    for key, value in pairs:
        require(key not in obj, "duplicate JSON key")
        obj[key] = value
    return obj


if __name__ == "__main__":
    try:
        raw = sys.stdin.buffer.read(LIMIT + 1)
        require(len(raw) <= LIMIT, "too large")
        report = import_runs(json.loads(raw, object_pairs_hook=unique))
        print(json.dumps(report, allow_nan=False, sort_keys=True))
    except (TypeError, ValueError, KeyError, RecursionError, OverflowError):
        sys.exit("Invalid benchmark input")
