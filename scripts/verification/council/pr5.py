"""Offline PR #5 inventory. Only the reviewed host chooses the pinned request."""

from dataclasses import replace
import io
import json
from pathlib import Path
import sys
from types import MappingProxyType

# Run with -I from the reviewed adapter directory, never from a candidate copy.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import adapter
import preflight
import shadow
# T217 takes this module as its preflight interface. Preserve exact class identity.
from preflight import DECLARATIONS, HOST_REVISION, Host, Record


REQUEST = MappingProxyType({
    "contract": shadow.CONTRACT,
    "repository": adapter.REPOSITORY,
    "base_revision": "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34",
    "source_revision": "3055e62015bcd7686d7fac1fcbf95819ca726515",
    "integration_candidate": "9de455e515c3c18a46f7459cdc45b3009f71068e",
    "git_tree": "c8ce42d206e8f5a384c4fb2a5bd834f85631ee74",
    "fixture_revision": None,
})


def fingerprints(repo):
    shadow.inspect(repo, REQUEST)
    return preflight.source_fingerprints(repo, REQUEST)


def binding(host, facts, key, policy):
    return preflight.binding(host, facts, key, policy, target=REQUEST)


def control_inputs(host, facts):
    return preflight.control_inputs(host, facts, target=REQUEST)


def _host_pins(repo, host, runner_records):
    # Only the host can supply policy. A runner batch cannot replace or augment it.
    if (type(host) is not Host or type(host.records) is not dict
            or host.records.keys() != {"policy_revision"}
            or type(runner_records) is not dict or runner_records.keys() != set(adapter.PROFILE_KEYS)):
        return {}
    batch = replace(host, records=host.records | runner_records)
    try:
        facts = fingerprints(repo)
    except preflight.LOCAL_ERRORS:
        return {}
    pins, _ = control_inputs(batch, facts)
    return pins if pins.keys() == set(shadow.CONTROL_PINS) else {}


def inventory(repo, *, host=None, runner_records=None):
    # No stdin, worker notes, T229 profiles, check snapshots or self-issued digests.
    args = ["--repo", str(repo)]
    for key, value in _host_pins(repo, host, runner_records).items():
        args.extend(["--" + key.replace("_", "-"), value])
    request = io.BytesIO(json.dumps(dict(REQUEST)).encode())
    report = shadow.observe(args, request)
    inspected = report["verified_tree"] == REQUEST["git_tree"]
    required = report["required_checks"]
    missing = report["evidence"]["missing"]
    gates = report["required_external_gates"]

    # With no authenticated outcomes, only roots have no outstanding prerequisite.
    first, waiting = [], {}
    if inspected:
        for name in required:
            recipe = adapter.RECIPES[name]
            if recipe.argv is None or name not in missing:
                continue
            if recipe.dependencies:
                waiting[name] = list(recipe.dependencies)
            else:
                first.append(name)

    return {
        "contract": "council.pr5.v1",
        "pull_request": 5,
        "shadow_only": True,
        "shadow": report,
        "codeql": {
            "check_id": "security.codeql",
            "head_sha": REQUEST["source_revision"],
            "offline_evidence": "absent",
            "verified_outcome": None,
            "live_status_queried": False,
        },
        "next_verification": {
            "needs_candidate_inspection": not inspected,
            "authenticate_first": report["missing_pins"],
            "authorized_executions": [],
            "first_worker_checks_after_authentication": first,
            "waiting_on": waiting,
            "external_evidence_needed": [gate["check_id"] for gate in gates
                                         if gate["check_id"] in missing],
        },
    }


def main(argv=None):
    parser = adapter.Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--repo", required=True, action="append")
    try:
        args = parser.parse_args(argv)
        if len(args.repo) != 1 or not args.repo[0]:
            raise adapter.Deferred("Invalid repository.")
    except adapter.Deferred:
        print("Expected one --repo argument.", file=sys.stderr)
        return 2
    result = inventory(args.repo[0])
    print(json.dumps(result, indent=2))
    return 2 if result["shadow"]["deferred"] else 0


if __name__ == "__main__":
    sys.exit(main())
