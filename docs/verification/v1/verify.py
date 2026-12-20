"""Offline Council verification v1 observer. There is no trust source in the CLI."""

import argparse
from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime, timezone
from graphlib import CycleError, TopologicalSorter
import hashlib
import json
from pathlib import Path
import sys

from jsonschema import Draft202012Validator


ROOT = Path(__file__).resolve().parent
VALIDATORS = {
    kind: Draft202012Validator(json.loads((ROOT / f"{kind}.schema.json").read_bytes()))
    for kind in ("plan", "result", "decision")
}
REVISIONS = ("source_revision", "base_revision", "integration_candidate")
IDENTITY = ("schema_version", "repository", *REVISIONS, "policy_revision")
BUCKETS = ("reused", "invalidated", "missing")


class Invalid(ValueError):
    """Only fixed, safe diagnostics may be reported to the caller."""


def _unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise Invalid("Duplicate JSON key")
    return obj


def _reject_number(_):
    raise Invalid("Invalid JSON number")


def decode(raw: bytes):
    try:
        doc = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique_object,
                         parse_float=_reject_number, parse_constant=_reject_number)
        # Reject unpaired surrogates, which cannot round-trip through UTF-8.
        json.dumps(doc, ensure_ascii=False).encode("utf-8")
        return doc
    except (ValueError, RecursionError):
        raise Invalid("Invalid UTF-8 JSON document") from None


def _shape(kind, doc):
    if not VALIDATORS[kind].is_valid(doc):
        raise Invalid(f"Invalid v1 {kind} document")


def _order(plan):
    graph = {c["check_id"]: c["dependencies"] for c in plan["required_checks"]}
    excluded = {e["check_id"] for e in plan["exclusions"]}
    if len(graph) != len(plan["required_checks"]) or len(excluded) != len(plan["exclusions"]):
        raise Invalid("Duplicate check ID")
    if excluded.intersection(graph):
        raise Invalid("Required check excluded")
    if any(dep not in graph for deps in graph.values() for dep in deps):
        raise Invalid("Dependency absent from required checks")
    try:
        return tuple(TopologicalSorter(graph).static_order())
    except CycleError:
        raise Invalid("Dependency cycle") from None


def _utc(value):
    # The schema allows only UTC and 0–6 digits. Python 3.10 needs a fixed
    # fraction width and an explicit offset. Keep the attested text unchanged.
    seconds, _, fraction = value.removesuffix("Z").removesuffix("+00:00").partition(".")
    try:
        return datetime.fromisoformat(f"{seconds}.{fraction.ljust(6, '0')}+00:00")
    except ValueError:
        raise Invalid("Invalid UTC timestamp") from None


def validate(kind: str, doc: dict) -> None:
    """Check a single document, including constraints beyond JSON Schema."""
    _shape(kind, doc)
    if kind == "plan":
        _order(doc)
    elif kind == "result":
        if _utc(doc["completed_at"]) >= _utc(doc["valid_until"]):
            raise Invalid("Invalid result validity interval")
        if len({a["id"] for a in doc["artifacts"]}) != len(doc["artifacts"]):
            raise Invalid("Duplicate artifact ID")
    else:
        ids = [cid for bucket in BUCKETS for cid in doc[bucket]]
        if len(ids) != len(set(ids)):
            raise Invalid("Overlapping decision lists")


# Only verified required artifact bytes are exposed to the input recipe.
Outputs = dict[str, dict[str, bytes]]


@dataclass(frozen=True)
class Evidence:
    """Supplied independently by a trusted caller, never deserialized from a project."""

    expected_plan: dict
    expected_inputs: Callable[[str, Outputs], dict | None]
    authenticates: Callable[[dict], bool]  # Must cover the complete execution record.
    artifacts: dict[tuple[str, str], bytes]


def _artifacts_match(check, result, evidence):
    records = {a["id"]: a for a in result["artifacts"]}
    for name in check["required_artifacts"]:
        record = records.get(name)
        data = evidence.artifacts.get((check["check_id"], name))
        if record is None or data is None or len(data) != record["size_bytes"]:
            return False
        if "sha256:" + hashlib.sha256(data).hexdigest() != record["digest"]:
            return False
    return True


def _assess(plan, check, result, now, evidence, outputs):
    """Assess a check once all of its prerequisites have been evaluated."""
    if result is None:
        return "missing", "No result"
    if any(result[k] != plan[k] for k in IDENTITY):
        return "invalidated", "Result belongs to a different plan revision"
    if any(result[k] != check[k] for k in ("input_fingerprint", "platform", "recipe_version")):
        return "invalidated", "Check inputs or recipe changed"
    if evidence is None or evidence.authenticates(result) is not True:
        return "missing", "No independent executor attestation"
    if any(dep not in outputs for dep in check["dependencies"]):
        return "invalidated", "Prerequisite requires verification"
    prerequisites = {dep: outputs[dep] for dep in check["dependencies"]}
    if result["actual_inputs"] != evidence.expected_inputs(check["check_id"], prerequisites):
        return "invalidated", "No complete matching input measurements"
    if not _utc(result["completed_at"]) <= now < _utc(result["valid_until"]):
        return "invalidated", "Result outside validity interval"
    if result["outcome"] == "failed":
        return "blocked", "Authenticated required check failed"
    if result["outcome"] != "passed":
        return "invalidated", "No conclusive pass"
    if not _artifacts_match(check, result, evidence):
        return "invalidated", "Required artifact missing or corrupt"
    return "reused", None


def evaluate(plan: dict, results: list[dict], *, now: datetime,
             evidence: Evidence | None = None) -> dict:
    """Produce an observation for this plan only. Never consume a prior decision."""
    _shape("plan", plan)
    checks = {c["check_id"]: c for c in plan["required_checks"]}
    identity = {k: plan[k] for k in IDENTITY}

    def reject(status, reason):
        return dict(identity, status=status, reasons=[reason], reused=[],
                    invalidated=list(checks), missing=[])

    try:
        order = _order(plan)
        if evidence is not None:
            validate("plan", evidence.expected_plan)
    except Invalid as error:
        return reject("blocked", str(error))

    if evidence is not None:
        current = evidence.expected_plan
        if any(plan[k] != current[k] for k in ("repository", "policy_revision")):
            return reject("blocked", "Repository or policy conflict")
        if any(plan[k] != current[k] for k in REVISIONS):
            return reject("requires_verification", "Revision moved, recompute the plan")
        if plan != current:
            return reject("blocked", "Plan differs from trusted check selection")

    if not checks or now.utcoffset() is None:
        return reject("requires_verification", "No checks or no reliable time")

    # Batch defects forbid reuse, but other records can still establish a failure.
    by_id = {cid: [] for cid in checks}
    invalid_batch = False
    for result in results:
        try:
            validate("result", result)
        except Invalid:
            invalid_batch = True
            continue
        cid = result["check_id"]
        if cid not in checks:
            invalid_batch = True
            continue
        if by_id[cid]:
            invalid_batch = True
        by_id[cid].append(result)

    outputs: Outputs = {}
    buckets = {}
    reasons = []
    blocked = False
    for cid in order:
        check = checks[cid]
        for result in by_id[cid] or (None,):
            try:
                bucket, reason = _assess(plan, check, result, now, evidence, outputs)
            except (LookupError, OSError):
                # A provider may be offline. Never copy its error text.
                bucket, reason = "missing", "Independent evidence unavailable"
            if bucket == "blocked":
                blocked = True
                bucket = "invalidated"
            if bucket == "reused":
                # Even in an invalid batch a verified pass can establish the exact
                # prerequisite bytes needed to authenticate a downstream failure.
                outputs[cid] = {name: evidence.artifacts[cid, name]
                                for name in check["required_artifacts"]}
            buckets[cid] = bucket
            if reason and reason not in reasons:
                reasons.append(reason)

    if invalid_batch:
        if blocked:
            return reject("blocked", "Authenticated required check failed in invalid batch")
        return reject("requires_verification", "Malformed, unexpected or duplicate result")

    status = "ready" if len(outputs) == len(checks) else "requires_verification"
    return {
        **identity,
        "status": "blocked" if blocked else status,
        "reasons": reasons,
        **{b: [cid for cid in checks if buckets[cid] == b] for b in BUCKETS},
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    single = commands.add_parser("validate")
    single.add_argument("kind", choices=VALIDATORS)
    single.add_argument("file", type=Path)
    decide = commands.add_parser("decide")
    decide.add_argument("plan", type=Path)
    decide.add_argument("results", nargs="*", type=Path)
    args = parser.parse_args(argv)
    try:
        if args.command == "validate":
            validate(args.kind, decode(args.file.read_bytes()))
        else:
            plan = decode(args.plan.read_bytes())
            results = []
            for path in args.results:
                try:
                    results.append(decode(path.read_bytes()))
                except (Invalid, OSError):
                    results.append(None)  # Invalid evidence cannot be silently skipped.
            decision = evaluate(plan, results, now=datetime.now(timezone.utc))
            validate("decision", decision)
            print(json.dumps(decision, indent=2))
    except (Invalid, OSError):
        print("Invalid or unreadable verification document", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
