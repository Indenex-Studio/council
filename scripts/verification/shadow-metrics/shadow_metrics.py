"""In-memory comparisons for synthetic fixtures only. No external input or policy."""

import json
from collections import defaultdict
from dataclasses import dataclass
from statistics import median


@dataclass(frozen=True)
class SyntheticPR:
    category: str
    targets: tuple[str, ...]  # Unique aliases for exact T225 targets, including revisions.
    merged: bool | None = None
    local_overhead_ms: int | None = None
    ci_latency_ms: int | None = None


@dataclass(frozen=True)
class Attempt:
    outcome: str | None
    runner_ms: int | None = None  # Sum across runners for this CI attempt alone.


DECISIONS = ("ShadowReady", "RequireExistingCi", "Blocked", "unknown")


def _outcome(attempts):
    # A passing rerun cannot erase a confirmed failure on this target.
    if any(a.outcome == "fail" for a in attempts):
        return "fail"
    if attempts and all(a.outcome == "pass" for a in attempts):
        return "pass"
    return "unknown"


def _classification(outcome, decision):
    if decision == "Blocked":
        return "blocked"
    if decision != "ShadowReady" or outcome == "unknown":
        return "fallback"
    return "false_accepts" if outcome == "fail" else "confirmed"


def _total_ms(values):
    if any(ms is not None and (type(ms) is not int or ms < 0) for ms in values):
        raise ValueError("expected nonnegative integer milliseconds or None")
    return sum(values) if values and None not in values else None


def _timing(values):
    total = _total_ms(values)
    known = sorted(ms for ms in values if ms is not None)
    n = len(known)
    return {
        "known_prs": n,
        "missing_prs": len(values) - n,
        "total_ms": total,
        "median_ms": median(known) if n else None,
        "p99_ms": known[-1 - n // 100] if n else None,  # nearest rank
    }


def _summary(prs, ci, shadow):
    matrix = {outcome: dict.fromkeys(DECISIONS, 0) for outcome in ("pass", "fail", "unknown")}
    counts = dict(confirmed=0, false_accepts=0, fallback=0, blocked=0)
    unknown = attempts_seen = retries = 0
    runner_times = []
    for pr in prs:
        spent = []
        for target in pr.targets:
            attempts = ci.get(target, ())
            attempts_seen += len(attempts)
            retries += max(0, len(attempts) - 1)
            # Missing CI leaves the whole PR's runner total unknown.
            spent.extend([a.runner_ms for a in attempts] or [None])

            outcome = _outcome(attempts)
            decision = shadow.get(target)
            if decision not in DECISIONS:
                decision = "unknown"
            matrix[outcome][decision] += 1
            counts[_classification(outcome, decision)] += 1
            if outcome == "unknown" or decision == "unknown":
                unknown += 1
        runner_times.append(_total_ms(spent))

    merged = sum(pr.merged is True for pr in prs)
    unknown_merges = sum(pr.merged is None for pr in prs)
    runner = _timing(runner_times)
    per_merge = None
    if merged and not unknown_merges and runner["total_ms"] is not None:
        per_merge = runner["total_ms"] / (60_000 * merged)
    return {
        "targets": sum(counts.values()), "matrix": matrix, "unknown_pairs": unknown, **counts,
        "prs": len(prs), "merged_prs": merged, "unknown_merges": unknown_merges,
        "attempts": attempts_seen, "retries": retries,
        "runner": runner, "runner_minutes_per_merged_pr": per_merge,
        "local_overhead": _timing([pr.local_overhead_ms for pr in prs]),
        "ci_latency": _timing([pr.ci_latency_ms for pr in prs]),
    }


def compare(
    prs: dict[str, SyntheticPR],
    ci: dict[str, tuple[Attempt, ...]],
    shadow: dict[str, str | None],
):
    """Compare independent synthetic observations against a fixed PR and target roster."""
    categories = defaultdict(list)
    targets = set()
    for pr in prs.values():
        if not pr.targets or (pr.merged is not None and type(pr.merged) is not bool):
            raise ValueError("invalid synthetic PR")
        for target in pr.targets:
            if not target.strip() or target in targets:
                raise ValueError("missing or duplicate target alias")
            targets.add(target)
        categories[pr.category].append(pr)
    if (ci.keys() | shadow.keys()) - targets:
        raise ValueError("observation outside synthetic roster")

    overall = _summary(prs.values(), ci, shadow)
    blockers = ["synthetic_only"]
    if overall["false_accepts"]:
        blockers.append("false_accept")
    if overall["unknown_pairs"]:
        blockers.append("unknown_pair")
    return {
        "kind": "simulated",
        "activation_blockers": blockers,
        "overall": overall,
        "by_category": {name: _summary(group, ci, shadow) for name, group in categories.items()},
    }


def synthetic_example():
    # Both predictions for PR a precede delivery of the failure for its old target.
    prs = {
        "a": SyntheticPR("code", ("old", "new"), merged=True, local_overhead_ms=80, ci_latency_ms=90_000),
        "b": SyntheticPR("docs", ("edit",), merged=True, local_overhead_ms=20, ci_latency_ms=30_000),
        "c": SyntheticPR("code", ("fix",), merged=False, local_overhead_ms=50, ci_latency_ms=40_000),
    }
    ci = {
        "old": (Attempt("fail", 60_000), Attempt("pass", 30_000)),
        "new": (Attempt("pass", 60_000),),
        "edit": (Attempt("pass", 30_000),),
        "fix": (Attempt("cancelled", 60_000),),
    }
    shadow = {
        "old": "ShadowReady",
        "new": "ShadowReady",
        "edit": "RequireExistingCi",
        "fix": "Blocked",
    }
    return compare(prs, ci, shadow)


if __name__ == "__main__":
    print(json.dumps(synthetic_example(), indent=2, sort_keys=True))
