"""In-memory comparisons for synthetic fixtures only. No external input or policy."""

from collections import defaultdict
from dataclasses import dataclass


@dataclass(frozen=True)
class SyntheticPR:
    category: str
    targets: tuple[str, ...]  # Unique aliases for exact T225 targets, including revisions.


DECISIONS = ("ShadowReady", "RequireExistingCi", "Blocked", "unknown")


def _summary(prs, ci, shadow):
    matrix = {outcome: dict.fromkeys(DECISIONS, 0) for outcome in ("pass", "fail", "unknown")}
    counts = dict(confirmed=0, false_accepts=0, fallback=0, blocked=0)
    unknown = 0
    for pr in prs:
        for target in pr.targets:
            attempts = ci.get(target, ())
            # A passing rerun cannot erase a confirmed failure on this target.
            if "fail" in attempts:
                outcome = "fail"
            elif attempts and all(result == "pass" for result in attempts):
                outcome = "pass"
            else:
                outcome = "unknown"
            decision = shadow.get(target)
            if decision not in DECISIONS:
                decision = "unknown"
            matrix[outcome][decision] += 1
            unknown += outcome == "unknown" or decision == "unknown"

            if decision == "Blocked":
                counts["blocked"] += 1
            elif decision != "ShadowReady" or outcome == "unknown":
                counts["fallback"] += 1
            elif outcome == "fail":
                counts["false_accepts"] += 1
            else:
                counts["confirmed"] += 1

    return dict(targets=sum(counts.values()), matrix=matrix, unknown_pairs=unknown, **counts)


def compare(prs: dict[str, SyntheticPR], ci, shadow):
    """Compare independent synthetic observations against a fixed PR and target roster."""
    categories = defaultdict(list)
    targets = set()
    for pr in prs.values():
        if not pr.targets:
            raise ValueError("empty synthetic PR")
        for target in pr.targets:
            if not target or target in targets:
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
