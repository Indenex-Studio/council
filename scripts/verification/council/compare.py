"""Compare local GitHub check snapshots with Council selection. No execution or trust."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

# Run with -I from a reviewed copy of this directory outside the candidate.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import adapter


CODEQL = ("github-advanced-security", "CodeQL")
PINS = ("base_revision", "source_revision", "integration_candidate")
RUN_FIELDS = {"id", "head_sha", "app", "name", "status", "conclusion", "started_at", "completed_at"}
FAILURES = {"failure", "timed_out", "startup_failure"}


def selection(repo, pins, witnesses):
    """Use the actual selector. Incomplete path evidence can only suggest all checks."""
    try:
        tree, reasons, _ = adapter.inspect_revisions(repo, *pins)
    except (adapter.Deferred, OSError, ValueError, subprocess.SubprocessError) as exc:
        reason = str(exc) if isinstance(exc, adapter.Deferred) else "Git inspection unavailable."
        # Partial path lists can never justify exclusions or supply Git bindings.
        if witnesses and adapter.select_checks(set(witnesses)).keys() == adapter.RECIPES.keys():
            return "full_catalogue_from_reported_paths", None, list(adapter.RECIPES), reason
        return "unknown", None, None, reason
    return "local_git", tree, [key for key in adapter.RECIPES if key in reasons], None


def outcome(runs):
    # Keep every attempt. An unrelated job or a successful retry cannot erase a failure.
    if any(r["conclusion"] in FAILURES for r in runs):
        return "failure"
    if runs and all(r["status"] == "completed" and r["conclusion"] == "success" for r in runs):
        return "success"
    return "unknown"


def compare(snapshot, repo):
    """Return an inventory of observations, never a decision or execution result."""
    fields = {"origin", "repository", *PINS, "changed_path_witnesses", "total_count", "check_runs"}
    if not isinstance(snapshot, dict) or set(snapshot) != fields:
        raise ValueError
    pins = [snapshot[key] for key in PINS]
    if (snapshot["repository"] != adapter.REPOSITORY
            or snapshot["origin"] not in ("github-check-runs", "synthetic")
            or any(not re.fullmatch("[0-9a-f]{40}", pin) or not int(pin, 16) for pin in pins)):
        raise ValueError

    paths = snapshot["changed_path_witnesses"]
    if not isinstance(paths, list) or any(not isinstance(p, str) or not p for p in paths):
        raise ValueError
    runs = snapshot["check_runs"]
    count = snapshot["total_count"]
    if runs is None and count is None:
        runs = []
    elif not isinstance(runs, list) or type(count) is not int or count != len(runs):
        raise ValueError  # Never compare a silently truncated page.

    by_check = {}
    ids = set()
    for run in runs:
        if (not isinstance(run, dict) or set(run) != RUN_FIELDS
                or run["head_sha"] != snapshot["source_revision"]
                or type(run["id"]) is not int or run["id"] <= 0 or run["id"] in ids
                or any(not isinstance(run[k], str) or not run[k] for k in ("app", "name", "status"))
                or (run["conclusion"] is not None and not isinstance(run["conclusion"], str))):
            raise ValueError
        ids.add(run["id"])
        by_check.setdefault((run["app"], run["name"]), []).append(run)

    basis, tree, required, issue = selection(repo, pins, paths)
    # Exact job names are at most a label comparison. No title, language or
    # security-related substring can stand in for a Council recipe or CodeQL.
    labels = {("github-actions", name): name for name in required or ()}
    observed = []
    for key, attempts in sorted(by_check.items()):
        observed.append({
            "app": key[0], "name": key[1], "outcome": outcome(attempts),
            "run_ids": sorted(r["id"] for r in attempts),
            "matching_planned_name": labels.get(key),
        })
    return {
        "comparison_only": True,
        "origin": snapshot["origin"],
        "repository": adapter.REPOSITORY,
        **dict(zip(PINS, pins)),
        "selection_basis": basis,
        "inspection_issue": issue,
        "reported_run_count": count,
        "local_candidate_tree": tree,
        "required_checks": required,
        "head_check_runs": observed,
        "codeql_verdict": outcome(by_check.get(CODEQL, [])),
        "failed_run_ids": sorted(r["id"] for r in runs if r["conclusion"] in FAILURES),
        "unmatched_failure_ids": sorted(
            r["id"] for r in runs
            if r["conclusion"] in FAILURES and (r["app"], r["name"]) not in labels
        ) if required is not None else None,
        "planned_name_outcomes_at_head": {
            name: outcome(by_check.get(key, [])) for key, name in labels.items()
        } if required is not None else None,
        "candidate_verification": "unknown",
    }


def unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("snapshots", type=Path)
    parser.add_argument("--repo", default=".", help="local Studio Council Git repository")
    args = parser.parse_args(argv)
    try:
        with args.snapshots.open("rb") as source:
            raw = source.read(256 * 1024 + 1)
        if len(raw) > 256 * 1024:
            raise ValueError
        cases = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
        if not isinstance(cases, list) or not 1 <= len(cases) <= 16:
            raise ValueError
        reports = [compare(case, args.repo) for case in cases]
        if len({r["origin"] for r in reports}) != 1:
            raise ValueError  # Historical observations and simulations use separate inputs.
        if len({r["source_revision"] for r in reports}) != len(reports):
            raise ValueError  # All attempts at a head belong together.
    except (KeyError, TypeError, ValueError, OSError, RecursionError):
        print("Invalid or incomplete local check snapshots", file=sys.stderr)
        return 2
    print(json.dumps(reports, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
