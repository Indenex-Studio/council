"""Assess paired baseline/candidate Council verification runs. Observation only.

`assess(rows)` is a pure, in-memory function: it runs nothing, reads nothing and
writes nothing. Its result never authorizes activating reuse, skipping a check or
approving anything; `authorizes_activation` is always False.

Each row is one paired trial and has exactly these fields:

    case, revision, recipe   non-empty strings; repeated trials share all three
    baseline_status          "pass", "fail" or "unknown": the full run, the truth
    candidate_status         "pass", "fail" or "unknown": what the candidate answered
    baseline_ms              wall time of the full run
    candidate_ms             wall time of the candidate, selection and restore included
    reused                   True when the candidate served a reused result (a warm
                             run), False when it ran in full (a cold run)

The concepts follow the verify tool's own totals (runs, reused, time saved; see
docs/verification.md) without importing anything from it.

`qualifies` is True only when every rule below holds. There is no savings
target and no tolerance: one row is enough to reject.

    invalid_input         rows is not a list, or a row is malformed
    no_rows               nothing to assess
    unknown_status        a baseline or candidate status is "unknown"
    false_accept          the candidate passed where the baseline failed
    disagreement          both statuses are known and differ
    reused_non_passing    a reused result that is not a pass (only passes are reusable)
    unstable_status       trials of one case/revision/recipe disagree with each other
    no_exercised_reuse    a case (or the whole input) has no warm run
    inadequate_samples    a case has fewer than MIN_WARM_PAIRS warm or MIN_COLD_PAIRS cold pairs
    slowdown              candidate_ms > baseline_ms in any pair, cold or warm
"""
from math import ceil, isfinite
from statistics import median

SCHEMA = "council-pilot-comparison/1"
STATUSES = ("pass", "fail", "unknown")
FIELDS = {"case", "revision", "recipe", "baseline_status", "candidate_status",
          "baseline_ms", "candidate_ms", "reused"}
MAX_LABEL = 200
MIN_WARM_PAIRS = 3
MIN_COLD_PAIRS = 1
TAIL_PERCENTILE = 95


def _invalid(row):
    """Why a row can't be used, or None."""
    if not isinstance(row, dict):
        return "not_an_object"
    if not all(isinstance(key, str) for key in row):
        return "unexpected_fields"
    if FIELDS - row.keys():
        return "missing_fields"
    if row.keys() - FIELDS:
        return "unexpected_fields"
    for key in ("case", "revision", "recipe"):
        value = row[key]
        if not (type(value) is str and 0 < len(value) <= MAX_LABEL and value == value.strip()
                and value.isprintable()):
            return "invalid_" + key
    for key in ("baseline_status", "candidate_status"):
        if not (type(row[key]) is str and row[key] in STATUSES):
            return "invalid_" + key
    for key in ("baseline_ms", "candidate_ms"):
        value = row[key]
        if type(value) not in (int, float) or not isfinite(value) or value < 0:
            return "invalid_" + key
    if type(row["reused"]) is not bool:
        return "invalid_reused"
    return None


def _tail(values):
    """Nearest-rank percentile: always an observed value, never interpolated."""
    ordered = sorted(values)
    return ordered[ceil(TAIL_PERCENTILE * len(ordered) / 100) - 1]


def _timing(pairs):
    """Wall times of (baseline_ms, candidate_ms) pairs. delta = candidate - baseline."""
    if not pairs:
        return {"samples": 0, "baseline_ms": None, "candidate_ms": None, "delta_ms": None,
                "slowdowns": 0}
    columns = {"baseline_ms": [b for b, _ in pairs], "candidate_ms": [c for _, c in pairs],
               "delta_ms": [c - b for b, c in pairs]}
    out = {"samples": len(pairs)}
    for name, values in columns.items():
        out[name] = {"median": median(values), "tail": _tail(values),
                     "min": min(values), "max": max(values)}
    out["slowdowns"] = sum(1 for b, c in pairs if c > b)
    return out


def _split(entries):
    """Timing for all, cold (ran in full) and warm (reused) pairs."""
    def pairs(keep):
        return [(r["baseline_ms"], r["candidate_ms"]) for _, r in entries if keep(r)]
    return {"all": _timing(pairs(lambda r: True)),
            "cold": _timing(pairs(lambda r: not r["reused"])),
            "warm": _timing(pairs(lambda r: r["reused"]))}


def _counts(entries):
    known = [r for _, r in entries
             if "unknown" not in (r["baseline_status"], r["candidate_status"])]
    differ = [r for r in known if r["baseline_status"] != r["candidate_status"]]
    return {
        "pairs": len(entries),
        "cold": sum(1 for _, r in entries if not r["reused"]),
        "warm": sum(1 for _, r in entries if r["reused"]),
        "unknown": len(entries) - len(known),
        "agreements": len(known) - len(differ),
        "disagreements": len(differ),
        "false_accepts": sum(1 for r in differ if r["candidate_status"] == "pass"),
        "false_rejects": sum(1 for r in differ if r["candidate_status"] == "fail"),
        "reused_non_passing": sum(1 for _, r in entries
                                  if r["reused"] and r["candidate_status"] != "pass"),
        "slowdowns": sum(1 for _, r in entries if r["candidate_ms"] > r["baseline_ms"]),
    }


def _reasons(entries, counts):
    reasons = set()
    for name, reason in (("unknown", "unknown_status"), ("false_accepts", "false_accept"),
                         ("disagreements", "disagreement"),
                         ("reused_non_passing", "reused_non_passing"),
                         ("slowdowns", "slowdown")):
        if counts[name]:
            reasons.add(reason)
    if not counts["warm"]:
        reasons.add("no_exercised_reuse")
    if counts["warm"] < MIN_WARM_PAIRS or counts["cold"] < MIN_COLD_PAIRS:
        reasons.add("inadequate_samples")
    seen = {}
    for _, r in entries:
        for side in ("baseline_status", "candidate_status"):
            seen.setdefault((r["revision"], r["recipe"], side), set()).add(r[side])
    if any(len(statuses) > 1 for statuses in seen.values()):
        reasons.add("unstable_status")
    return reasons


def _ref(index, row, *extra):
    out = {"row": index, "case": row["case"], "revision": row["revision"], "recipe": row["recipe"]}
    out.update({key: row[key] for key in extra})
    return out


def assess(rows: list[dict]) -> dict:
    """Summarize paired runs and say whether they qualify as an observed success."""
    result = {
        "schema": SCHEMA, "observation_only": True, "authorizes_activation": False,
        "qualifies": False, "reasons": [],
        "thresholds": {"min_warm_pairs_per_case": MIN_WARM_PAIRS,
                       "min_cold_pairs_per_case": MIN_COLD_PAIRS,
                       "tail_percentile_nearest_rank": TAIL_PERCENTILE},
        "counts": {"rows": 0, "invalid_rows": 0, "cases": 0, **_counts([])},
        "invalid_rows": [], "unknown": [], "false_accepts": [], "disagreements": [],
        "slowdowns": [], "overall": _split([]), "cases": {},
    }
    if type(rows) is not list:
        result["reasons"] = ["invalid_input"]
        return result

    reasons, entries = set(), []
    for index, row in enumerate(rows):
        why = _invalid(row)
        if why:
            result["invalid_rows"].append({"row": index, "reason": why})
        else:
            entries.append((index, row))
    if result["invalid_rows"]:
        reasons.add("invalid_input")
    if not rows:
        reasons.add("no_rows")

    by_case = {}
    for index, row in entries:
        by_case.setdefault(row["case"], []).append((index, row))
        statuses = (row["baseline_status"], row["candidate_status"])
        if "unknown" in statuses:
            result["unknown"].append(_ref(index, row, "baseline_status", "candidate_status", "reused"))
        elif statuses[0] != statuses[1]:
            ref = _ref(index, row, "baseline_status", "candidate_status", "reused")
            result["disagreements"].append(ref)
            if statuses[1] == "pass":
                result["false_accepts"].append(ref)
        if row["candidate_ms"] > row["baseline_ms"]:
            ref = _ref(index, row, "baseline_ms", "candidate_ms", "reused")
            ref["delta_ms"] = row["candidate_ms"] - row["baseline_ms"]
            result["slowdowns"].append(ref)

    for case in sorted(by_case):
        group = by_case[case]
        counts = _counts(group)
        why = _reasons(group, counts)
        reasons |= why
        result["cases"][case] = {
            "qualifies": not why, "reasons": sorted(why), "counts": counts,
            "revisions": sorted({r["revision"] for _, r in group}),
            "recipes": sorted({r["recipe"] for _, r in group}),
            "pairs": [{"row": i, "revision": r["revision"], "recipe": r["recipe"],
                       "baseline_ms": r["baseline_ms"], "candidate_ms": r["candidate_ms"],
                       "delta_ms": r["candidate_ms"] - r["baseline_ms"], "reused": r["reused"]}
                      for i, r in group],
            **_split(group),
        }

    totals = _counts(entries)
    if not totals["warm"]:
        reasons.add("no_exercised_reuse")
    result["counts"] = {"rows": len(rows), "invalid_rows": len(result["invalid_rows"]),
                        "cases": len(by_case), **totals}
    result["overall"] = _split(entries)
    result["reasons"] = sorted(reasons)
    result["qualifies"] = not reasons and bool(by_case) and all(
        case["qualifies"] for case in result["cases"].values())
    return result
