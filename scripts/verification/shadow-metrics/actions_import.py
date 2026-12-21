"""Offline importer: saved GitHub Actions run and job JSON exports -> shadow-metrics inputs.

Reads files only. No network, no collector, no status writer, no policy. The
output feeds ``shadow_metrics.compare`` (T329) and inherits its blockers; it
supports no activation or live claim.

Inputs (each file is ONE listing: a page object, an array of pages, or pages
concatenated one after another):

* runs: pages shaped ``{"total_count": N, "workflow_runs": [...]}`` and/or
  single run objects (earlier attempts are only available one by one).
* jobs: pages shaped ``{"total_count": N, "jobs": [...]}`` for one run or one
  run attempt.
* observations (optional, caller-supplied evidence that Actions exports do
  not hold): ``{"revisions": [{"pr", "head_sha"}], "merges": [{"pr",
  "merged"}], "shadow": [{"pr", "head_sha", "decision"}]}``.

Rules:

* Malformed or self-contradicting exports raise ``ImportFailure``.
* A truncated run listing raises: nothing bounds what is missing.
* Anything merely missing or ambiguous stays unknown: merges, shadow
  decisions, attempts absent from the export, runner time of attempts whose
  job listing is absent, truncated, unfinished or implausible.
* One target is one PR at one head revision, alias ``pr<N>@<sha>``. Every
  attempt of every run of the selected workflow on it is one CI attempt, so
  re-runs and re-triggered runs both count as retries.
* ``success`` is a pass, ``failure`` a fail; every other state is unknown.
* Runner milliseconds are job wall time (completed - started), each job once.
  Skipped jobs and jobs carried into a partial re-run add nothing.
"""

import argparse
import importlib.util
import json
import re
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

MAX_EXPORT_BYTES = 64 * 1024 * 1024
DECISIONS = ("ShadowReady", "RequireExistingCi", "Blocked")
UNKNOWN_CONCLUSIONS = (
    "cancelled", "skipped", "timed_out", "neutral", "action_required", "stale", "startup_failure",
)
# Limits that hold for every import, whatever the export contains.
STANDING_GAPS = (
    "exports_are_a_snapshot",
    "failure_provenance_unverified",
    "local_overhead_and_ci_latency_not_imported",
    "runner_ms_is_job_wall_time_not_billed_minutes",
    "selected_workflow_stands_for_required_ci",
    "target_alias_is_pr_and_head_sha_only",
)

_SHA = re.compile(r"[0-9a-f]{40}([0-9a-f]{24})?")
_TIME = re.compile(r"(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d):(\d\d)(?:\.(\d{1,9}))?Z")


class ImportFailure(ValueError):
    """The export is malformed or contradicts itself."""


@dataclass(frozen=True)
class _Run:
    id: int
    attempt: int
    sha: str
    workflow_id: int
    event: str
    status: str
    conclusion: str | None
    created: int
    started: int
    updated: int
    prs: tuple[int, ...] | None  # None when the export's own association is unusable.
    repository: str


@dataclass(frozen=True)
class _Job:
    id: int
    run_id: int
    attempt: int
    sha: str
    status: str
    conclusion: str | None
    started: int | None
    completed: int | None


@dataclass(frozen=True)
class Imported:
    repository: str | None
    workflow_id: int | None
    prs: dict  # "pr<N>" -> {"category", "targets", "merged", "local_overhead_ms", "ci_latency_ms"}
    ci: dict  # alias -> ({"run_id", "run_attempt", "outcome", "runner_ms"}, ...)
    shadow: dict  # alias -> decision, only when exactly one recognized decision was supplied
    diagnostics: dict
    gaps: tuple[str, ...]


# --- parsing -----------------------------------------------------------------


def _object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ImportFailure(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def _constant(name):
    raise ImportFailure(f"non-finite JSON number {name}")


def parse_documents(text):
    """Parse one export: a JSON value, or several concatenated. Arrays are flattened one level."""
    decoder = json.JSONDecoder(object_pairs_hook=_object, parse_constant=_constant)
    documents, position = [], 0
    while True:
        while position < len(text) and text[position] in " \t\r\n":
            position += 1
        if position == len(text):
            break
        try:
            value, position = decoder.raw_decode(text, position)
        except (json.JSONDecodeError, RecursionError) as error:
            raise ImportFailure(f"invalid JSON: {error}") from None
        documents.extend(value if isinstance(value, list) else [value])
    if not documents:
        raise ImportFailure("empty export")
    return documents


def load_documents(path):
    path = Path(path)
    if path.stat().st_size > MAX_EXPORT_BYTES:
        raise ImportFailure(f"{path.name}: export larger than {MAX_EXPORT_BYTES} bytes")
    try:
        return parse_documents(path.read_bytes().decode("utf-8"))
    except UnicodeDecodeError:
        raise ImportFailure(f"{path.name}: not UTF-8") from None
    except ImportFailure as error:
        raise ImportFailure(f"{path.name}: {error}") from None


def _get(record, key, what):
    if not isinstance(record, dict):
        raise ImportFailure(f"{what}: expected an object")
    return record.get(key)


def _id(record, key, what):
    value = _get(record, key, what)
    if type(value) is not int or not 0 < value < 2**63:
        raise ImportFailure(f"{what}: {key} must be a positive integer")
    return value


def _text(record, key, what, optional=False):
    value = _get(record, key, what)
    if value is None and optional:
        return None
    if type(value) is not str or not value:
        raise ImportFailure(f"{what}: {key} must be a non-empty string")
    return value


def _sha(record, key, what):
    value = _text(record, key, what)
    if not _SHA.fullmatch(value):
        raise ImportFailure(f"{what}: {key} is not a full lowercase commit id")
    return value


def _time(record, key, what, optional=False):
    value = _get(record, key, what)
    if value is None and optional:
        return None
    match = _TIME.fullmatch(value) if type(value) is str else None
    try:
        moment = datetime(*map(int, match.groups()[:6]), tzinfo=timezone.utc)
    except (AttributeError, ValueError):
        raise ImportFailure(f"{what}: {key} is not a UTC timestamp like 2026-01-02T03:04:05Z") from None
    return int(moment.timestamp()) * 1000 + int((match[7] or "0").ljust(3, "0")[:3])


def _run(record):
    run_id = _id(record, "id", "run")
    what = f"run {run_id}"
    created = _time(record, "created_at", what)
    started = _time(record, "run_started_at", what, optional=True)
    started = created if started is None else started
    updated = _time(record, "updated_at", what)
    if started < created or updated < created:
        raise ImportFailure(f"{what}: timestamps precede created_at")
    sha = _sha(record, "head_sha", what)
    listed = _get(record, "pull_requests", what)
    if listed is None:
        listed = []
    if not isinstance(listed, list):
        raise ImportFailure(f"{what}: pull_requests must be an array")
    numbers = set()
    usable = True
    for entry in listed:
        numbers.add(_id(entry, "number", f"{what} pull request"))
        head = _get(entry, "head", what)
        # A PR listed at another revision does not tie this run's revision to it.
        usable = usable and isinstance(head, dict) and head.get("sha") == sha
    return _Run(
        id=run_id,
        attempt=_id(record, "run_attempt", what),
        sha=sha,
        workflow_id=_id(record, "workflow_id", what),
        event=_text(record, "event", what),
        status=_text(record, "status", what),
        conclusion=_text(record, "conclusion", what, optional=True),
        created=created,
        started=started,
        updated=updated,
        prs=tuple(sorted(numbers)) if usable else None,
        repository=_text(_get(record, "repository", what), "full_name", f"{what} repository").casefold(),
    )


def _job(record):
    job_id = _id(record, "id", "job")
    what = f"job {job_id}"
    return _Job(
        id=job_id,
        run_id=_id(record, "run_id", what),
        attempt=_id(record, "run_attempt", what),
        sha=_sha(record, "head_sha", what),
        status=_text(record, "status", what),
        conclusion=_text(record, "conclusion", what, optional=True),
        started=_time(record, "started_at", what, optional=True),
        completed=_time(record, "completed_at", what, optional=True),
    )


def _listing(documents, key, parse, what):
    """Return (records, paged, complete) for one export, dropping exact repeats."""
    totals, paged, single = set(), {}, {}
    for document in documents:
        if isinstance(document, dict) and key in document:
            total = document.get("total_count")
            if type(total) is not int or total < 0 or not isinstance(document[key], list):
                raise ImportFailure(f"{what} page needs an integer total_count and an array of {key}")
            totals.add(total)
            bucket, items = paged, document[key]
        elif isinstance(document, dict) and "id" in document:
            bucket, items = single, [document]
        else:
            raise ImportFailure(f"unrecognized {what} document")
        for item in items:
            record = parse(item)
            identity = (record.id, record.attempt)
            if bucket.setdefault(identity, record) != record:
                raise ImportFailure(f"conflicting copies of {what} {record.id} attempt {record.attempt}")
    # Every page must report the same total and together they must supply exactly that many.
    complete = len(totals) == 1 and len(paged) == next(iter(totals))
    return list(paged.values()) + list(single.values()), bool(totals), complete


# --- observations ------------------------------------------------------------


def _entries(observations, key):
    entries = observations.get(key, [])
    if not isinstance(entries, list):
        raise ImportFailure(f"observations {key} must be an array")
    return entries


def _observations(observations):
    """Return (revision -> PR numbers, PR -> merge values, (PR, sha) -> decisions)."""
    revisions, merges, shadow = defaultdict(set), defaultdict(set), defaultdict(set)
    if observations is None:
        return revisions, merges, shadow
    if not isinstance(observations, dict) or observations.keys() - {"revisions", "merges", "shadow"}:
        raise ImportFailure("observations must be an object with revisions, merges and shadow only")
    for entry in _entries(observations, "revisions"):
        revisions[_sha(entry, "head_sha", "revision")].add(_id(entry, "pr", "revision"))
    for entry in _entries(observations, "merges"):
        merged = _get(entry, "merged", "merge")
        if merged is not None and type(merged) is not bool:
            raise ImportFailure("merge: merged must be true, false or null")
        merges[_id(entry, "pr", "merge")].add(merged)
    for entry in _entries(observations, "shadow"):
        decision = _get(entry, "decision", "shadow")
        if decision is not None and type(decision) is not str:
            raise ImportFailure("shadow: decision must be a string or null")
        shadow[_id(entry, "pr", "shadow"), _sha(entry, "head_sha", "shadow")].add(decision)
    return revisions, merges, shadow


# --- import ------------------------------------------------------------------


def _outcome(run):
    if run.status != "completed":
        return "in_progress"
    if run.conclusion == "success":
        return "pass"
    if run.conclusion == "failure":
        return "fail"
    return run.conclusion if run.conclusion in UNKNOWN_CONCLUSIONS else "unknown"


def _runner_ms(run, jobs, first_attempt, diagnostics):
    total, known = 0, True
    floor = run.started if run.attempt > 1 else run.created
    for job in jobs:
        if first_attempt[job.id] != job.attempt:
            diagnostics["jobs_repeated_across_attempts"] += 1
        elif job.conclusion == "skipped":
            pass  # Never held a runner; its timestamps are not a duration.
        elif job.status != "completed" or job.started is None or job.completed is None:
            diagnostics["unfinished_jobs"] += 1
            known = False
        elif run.attempt > 1 and job.completed <= run.started:
            diagnostics["carried_over_jobs"] += 1  # Finished before this re-run began.
        elif job.completed < job.started or job.started < floor:
            diagnostics["implausible_job_times"] += 1
            known = False
        else:
            total += job.completed - job.started
    return total if known else None


def import_actions(
    run_exports,
    job_exports=(),
    *,
    observations=None,
    workflow_id=None,
    repository=None,
    events=("pull_request",),
    category="uncategorized",
):
    """Turn parsed exports (one list of documents per export) into comparison inputs."""
    diagnostics = Counter()
    revisions, merges, decisions = _observations(observations)

    runs, listed = {}, False
    for documents in run_exports:
        records, paged, complete = _listing(documents, "workflow_runs", _run, "run")
        if paged and not complete:
            raise ImportFailure("run listing is truncated or its pages disagree on total_count")
        listed = listed or paged
        for run in records:
            if runs.setdefault((run.id, run.attempt), run) != run:
                raise ImportFailure(f"conflicting copies of run {run.id} attempt {run.attempt}")

    repositories = {run.repository for run in runs.values()}
    if len(repositories) > 1 or (repository and repositories - {repository.casefold()}):
        raise ImportFailure("runs belong to an unexpected or to more than one repository")

    by_run = defaultdict(dict)
    for run in runs.values():
        by_run[run.id][run.attempt] = run
    for run_id, attempts in by_run.items():
        ordered = [attempts[number] for number in sorted(attempts)]
        if len({(run.sha, run.workflow_id, run.event, run.created) for run in ordered}) > 1:
            raise ImportFailure(f"run {run_id}: attempts disagree on revision, workflow, event or creation")
        if any(later.started < earlier.started for earlier, later in zip(ordered, ordered[1:])):
            raise ImportFailure(f"run {run_id}: attempts are out of order")

    workflows = {run.workflow_id for run in runs.values()}
    if workflow_id is None and len(workflows) > 1:
        raise ImportFailure("several workflows exported: name the one that stands for required CI")
    selected = workflow_id if workflow_id is not None else next(iter(workflows), None)

    jobs, covered = {}, set()
    for documents in job_exports:
        records, paged, complete = _listing(documents, "jobs", _job, "job")
        if paged and not records:
            diagnostics["empty_job_listings"] += 1
        if paged and not complete:
            diagnostics["truncated_job_listings"] += 1
        for job in records:
            if job.run_id not in by_run:
                diagnostics["orphan_jobs"] += 1
                continue
            attempts = by_run[job.run_id]
            if job.sha != next(iter(attempts.values())).sha:
                raise ImportFailure(f"job {job.id}: revision differs from run {job.run_id}")
            if job.attempt > max(attempts):
                raise ImportFailure(f"job {job.id}: attempt {job.attempt} is newer than exported run {job.run_id}")
            if jobs.setdefault((job.id, job.attempt), job) != job:
                raise ImportFailure(f"conflicting copies of job {job.id} attempt {job.attempt}")
            if paged and complete:
                covered.add((job.run_id, job.attempt))
    first_attempt, owner, by_attempt = {}, {}, defaultdict(list)
    for job in sorted(jobs.values(), key=lambda job: (job.id, job.attempt)):
        first_attempt.setdefault(job.id, job.attempt)  # A job seen again later is counted once.
        if owner.setdefault(job.id, job.run_id) != job.run_id:
            raise ImportFailure(f"job {job.id} appears under more than one run")
        by_attempt[job.run_id, job.attempt].append(job)

    targets = defaultdict(list)  # (PR, sha) -> [(sort key, attempt record)]
    for run_id, attempts in by_run.items():
        latest = attempts[max(attempts)]
        if latest.workflow_id != selected or latest.event not in events:
            diagnostics["ignored_runs"] += 1
            continue
        claimed = set(revisions.get(latest.sha, ()))
        usable = all(run.prs is not None for run in attempts.values())
        for run in attempts.values():
            claimed.update(run.prs or ())
        if not usable or len(claimed) != 1:
            diagnostics["unassociated_runs" if usable and not claimed else "ambiguous_pr_runs"] += 1
            continue
        pr_number = next(iter(claimed))
        for number in range(1, max(attempts) + 1):
            run = attempts.get(number)
            record = {"run_id": run_id, "run_attempt": number, "outcome": "missing", "runner_ms": None}
            if run is None:
                diagnostics["missing_attempts"] += 1
            else:
                record["outcome"] = _outcome(run)
                if (run_id, number) in covered:
                    record["runner_ms"] = _runner_ms(run, by_attempt[run_id, number], first_attempt, diagnostics)
            if record["runner_ms"] is None:
                diagnostics["attempts_without_runner_time"] += 1
            targets[pr_number, latest.sha].append(((latest.created, run_id, number), record))

    prs, ci, shadow = {}, {}, {}
    first_seen = {key: min(order for order, _ in records) for key, records in targets.items()}
    for number, sha in sorted(targets, key=first_seen.get):
        alias = f"pr{number}@{sha}"
        ci[alias] = tuple(record for _, record in sorted(targets[number, sha], key=lambda pair: pair[0]))
        diagnostics["retries"] += len(ci[alias]) - 1
        merged = merges.get(number, {None})
        if len(merged) > 1:
            diagnostics["ambiguous_merges"] += 1
        pr = prs.setdefault(f"pr{number}", {
            "category": category, "targets": (), "merged": next(iter(merged)) if len(merged) == 1 else None,
            "local_overhead_ms": None, "ci_latency_ms": None,
        })
        pr["targets"] += (alias,)
        supplied = decisions.get((number, sha), set())
        if len(supplied) == 1 and next(iter(supplied)) in DECISIONS:
            shadow[alias] = next(iter(supplied))
        elif len(supplied) > 1:
            diagnostics["ambiguous_shadow_decisions"] += 1
        elif supplied:
            diagnostics["unrecognized_shadow_decisions"] += 1
    diagnostics["unmatched_merges"] = sum(f"pr{number}" not in prs for number in merges)
    diagnostics["unmatched_shadow_decisions"] = sum(key not in targets for key in decisions)

    gaps = set(STANDING_GAPS)
    conditions = {
        "run_listing_absent": not listed,
        "merge_status_unknown": any(pr["merged"] is None for pr in prs.values()),
        "shadow_decision_unknown": len(shadow) < len(ci),
        "runs_without_one_pr": diagnostics["unassociated_runs"] + diagnostics["ambiguous_pr_runs"] > 0,
        "attempts_missing": diagnostics["missing_attempts"] > 0,
        "runner_time_unknown": diagnostics["attempts_without_runner_time"] > 0,
    }
    gaps.update(name for name, present in conditions.items() if present)
    return Imported(
        repository=next(iter(repositories), None),
        workflow_id=selected,
        prs=prs,
        ci=ci,
        shadow=shadow,
        diagnostics={name: count for name, count in sorted(diagnostics.items()) if count},
        gaps=tuple(sorted(gaps)),
    )


def comparison_inputs(imported, metrics):
    """Build ``metrics.compare`` arguments using the T329 module passed in."""
    prs = {
        key: metrics.SyntheticPR(pr["category"], pr["targets"], merged=pr["merged"])
        for key, pr in imported.prs.items()
    }
    ci = {
        alias: tuple(metrics.Attempt(attempt["outcome"], attempt["runner_ms"]) for attempt in attempts)
        for alias, attempts in imported.ci.items()
    }
    return prs, ci, dict(imported.shadow)


def report(imported, metrics=None):
    result = {
        "kind": "offline_import",
        "live": False,
        "repository": imported.repository,
        "workflow_id": imported.workflow_id,
        "prs": imported.prs,
        "ci": imported.ci,
        "shadow": imported.shadow,
        "diagnostics": imported.diagnostics,
        "gaps": list(imported.gaps),
    }
    if metrics is not None:
        result["comparison"] = metrics.compare(*comparison_inputs(imported, metrics))
    return result


def _load_metrics(path):
    spec = importlib.util.spec_from_file_location("shadow_metrics", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module  # Its dataclasses resolve annotations through sys.modules.
    spec.loader.exec_module(module)
    return module


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", nargs="+", required=True, metavar="FILE", help="saved workflow run exports")
    parser.add_argument("--jobs", nargs="*", default=[], metavar="FILE", help="saved job exports, one listing each")
    parser.add_argument("--observations", metavar="FILE", help="caller-supplied revisions, merges and decisions")
    parser.add_argument("--workflow-id", type=int, help="workflow that stands for required CI")
    parser.add_argument("--repository", help="expected owner/name")
    parser.add_argument("--metrics", metavar="FILE", help="path to T329 shadow_metrics.py to also run compare()")
    args = parser.parse_args(argv)
    try:
        observations = None
        if args.observations:
            observations = load_documents(args.observations)
            if len(observations) != 1:
                raise ImportFailure("observations must be a single JSON object")
            observations = observations[0]
        imported = import_actions(
            [load_documents(path) for path in args.runs],
            [load_documents(path) for path in args.jobs],
            observations=observations,
            workflow_id=args.workflow_id,
            repository=args.repository,
        )
    except (ImportFailure, OSError) as error:
        print(f"actions_import: {error}", file=sys.stderr)
        return 2
    metrics = _load_metrics(args.metrics) if args.metrics else None
    print(json.dumps(report(imported, metrics), indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
