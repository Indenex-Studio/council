"""Offline PR #5 inventory. Only the reviewed host chooses the pinned request."""

import io
import json
from pathlib import Path
import sys

# Run with -I from the reviewed adapter directory, never from a candidate copy.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import adapter
import shadow


REQUEST = {
    "contract": shadow.CONTRACT,
    "repository": adapter.REPOSITORY,
    "base_revision": "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34",
    "source_revision": "3055e62015bcd7686d7fac1fcbf95819ca726515",
    "integration_candidate": "9de455e515c3c18a46f7459cdc45b3009f71068e",
    "git_tree": "c8ce42d206e8f5a384c4fb2a5bd834f85631ee74",
    "fixture_revision": None,
}


def inventory(repo):
    # No stdin, worker notes, T229 profiles, check snapshots or self-issued digests.
    request = io.BytesIO(json.dumps(REQUEST).encode())
    report = shadow.observe(["--repo", str(repo)], request)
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
