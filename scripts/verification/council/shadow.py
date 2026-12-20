"""Inspect one local Council candidate. Shadow output only, no execution or clearance."""

import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

# Run with -I from a reviewed directory outside the candidate.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import adapter
import compare


CONTRACT = "council.shadow.v1"
GIT_PINS = (*compare.PINS, "git_tree")
CONTROL_PINS = ("policy_revision", *adapter.PROFILE_KEYS)
T219_STATUSES = {
    "passed", "sources_staged", "fixture_consistent", "missing_input", "missing_tool",
    "invalid_input", "build_failed", "tests_failed", "timeout", "error",
}
T208 = "5ce227210d73a109c13d00a81e1fb88f7a355be3"
FIXTURE_DIR = "scripts/verification/integration-candidate/"
MANIFEST_SHA256 = "6074a618abc6068b1e818cee021457c43b9a628efa1fc25a5416ba1f093a0032"
MAX_REQUEST = 256 * 1024


def reject_constant(_):
    raise ValueError


def request(stream):
    data = stream.read(MAX_REQUEST + 1)
    if len(data) > MAX_REQUEST:
        raise adapter.Deferred("Request exceeds size limit.")
    doc = json.loads(data.decode("utf-8"), object_pairs_hook=compare.unique,
                     parse_constant=reject_constant)
    if not isinstance(doc, dict):
        raise ValueError
    observations = doc.pop("t219", [])
    if (doc.pop("contract", None) != CONTRACT
            or set(doc) != {"repository", "fixture_revision", *GIT_PINS}
            or doc["repository"] != adapter.REPOSITORY
            or doc["fixture_revision"] not in (None, T208)):
        raise adapter.Deferred("Invalid contract, repository or fixture.")
    for name in GIT_PINS:
        pin = doc[name]
        if (not isinstance(pin, str) or not re.fullmatch("[0-9a-f]{40}([0-9a-f]{24})?", pin)
                or not int(pin, 16)):
            raise adapter.Deferred("Missing or invalid Git pin.")
    if not isinstance(observations, list) or len(observations) > 16:
        raise ValueError
    synthetic = []
    for item in observations:
        if not isinstance(item, dict) or item.get("status") not in T219_STATUSES:
            raise ValueError
        synthetic.append({"source": "T219", "reported_status": item["status"],
                          "candidate_bound": False})
    return doc, synthetic


def fixture_blob(repo, name, expected):
    raw = adapter.git(repo, "cat-file", "blob", f"{T208}:{FIXTURE_DIR}{name}")
    if hashlib.sha256(raw).hexdigest() != expected:
        raise adapter.Deferred("T208 fixture digest mismatch.")
    return raw


def reconstruct(repo, work, base, head, candidate):
    """Materialize only the pinned fixture's Git objects, never a working tree."""
    git = adapter.git
    if git(repo, "rev-parse", "--is-shallow-repository", "--show-object-format",
           "--show-prefix").splitlines() != [b"false", b"sha1", b""]:
        raise adapter.Deferred("T208 requires a complete local repository root.")
    manifest = json.loads(fixture_blob(repo, "manifest.json", MANIFEST_SHA256))
    if (base != manifest["studio_main_commit"] or head != manifest["t208_commit"]
            or candidate != manifest["candidate_tree"]
            or git(repo, "rev-list", "-1", "--parents", T208).decode().split() != [T208, head]
            or git(repo, "merge-base", "--all", base, head).decode().split() != [manifest["merge_base"]]):
        raise adapter.Deferred("Target differs from the pinned T208 fixture.")
    patch = fixture_blob(repo, "combined.patch", manifest["patch_sha256"])

    objects = git(repo, "rev-parse", "--path-format=absolute", "--git-path", "objects")
    if not objects.startswith(b"/") or objects.splitlines() != [objects.removesuffix(b"\n")]:
        raise adapter.Deferred("Invalid local Git object directory.")
    git(work, "init", "--quiet", "--template=", "--object-format=sha1")
    (work / ".git/objects/info/alternates").write_bytes(objects)
    git(work, "read-tree", head)
    with tempfile.TemporaryFile(dir=work) as source:
        source.write(patch)
        source.seek(0)
        git(work, "apply", "--cached", "--whitespace=error-all", stdin=source)
    if git(work, "write-tree").decode().strip() != candidate:
        raise adapter.Deferred("Reconstructed T208 tree mismatch.")


def inspect(repo, target):
    base, head, candidate, expected = (target[key] for key in GIT_PINS)
    if target["fixture_revision"] is None:
        tree, reasons, _ = adapter.inspect_revisions(repo, base, head, candidate)
    else:
        if candidate != expected:
            raise adapter.Deferred("T208 requires the exact integration tree.")
        with tempfile.TemporaryDirectory(prefix="council-shadow-", dir="/dev/shm") as scratch:
            work = Path(scratch)
            reconstruct(repo, work, base, head, candidate)
            tree, reasons, _ = adapter.inspect_revisions(work, base, head, candidate)
    if tree != expected:
        raise adapter.Deferred("Candidate does not match the expected Git tree.")
    return tree, reasons


def controls(argv):
    parser = adapter.Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--repo", required=True, action="append")
    for key in CONTROL_PINS:
        parser.add_argument("--" + key.replace("_", "-"), action="append")
    args = parser.parse_args(argv)
    if len(args.repo) != 1 or not args.repo[0]:
        raise adapter.Deferred("Expected one local repository.")
    pins, missing, invalid = {}, [], []
    for key in CONTROL_PINS:
        values = getattr(args, key)
        if not values:
            missing.append(key)
        elif len(values) != 1:
            invalid.append(key)
        else:
            try:
                pins[key] = adapter.pinned_digest(key, values[0])
            except adapter.Deferred:
                invalid.append(key)
    return args.repo[0], pins, missing, invalid


def external_gates(required, verified):
    gates = [{"check_id": name, "applicability": "required", "verdict": "unknown"}
             for name in required if adapter.RECIPES[name].argv is None]
    # A historical PR head check cannot attest this integration candidate.
    app, name = compare.CODEQL
    pr4 = (verified and verified["base_revision"] == compare.PR4_BASE
           and compare.PR4_CANDIDATES.get(verified["source_revision"]) == verified["integration_candidate"])
    gates.append({"check_id": "security.codeql", "app": app, "name": name,
                  "applicability": "required" if pr4 else "unknown", "verdict": "unknown"})
    return gates


def observe(argv, stream):
    target = tree = plan = reason = None
    missing, invalid, synthetic = list(CONTROL_PINS), [], []
    reasons = dict.fromkeys(adapter.RECIPES, "No verified candidate. Retain full coverage.")
    try:
        repo, pins, missing, invalid = controls(argv)
        target, synthetic = request(stream)
        tree, reasons = inspect(repo, target)
        if missing or invalid:
            raise adapter.Deferred("Missing or invalid host inputs.")
        profile = {key: pins[key] for key in adapter.PROFILE_KEYS}
        plan = adapter._plan(target["base_revision"], target["source_revision"],
                             target["integration_candidate"], tree, pins["policy_revision"],
                             profile, reasons)
    except adapter.Deferred as exc:
        reason = str(exc)
    except (TypeError, ValueError, KeyError, RecursionError):
        reason = "Invalid shadow request or local input."
    except (OSError, subprocess.SubprocessError):
        reason = "Could not inspect the candidate in local Git or RAM."

    required = [name for name in adapter.RECIPES if name in reasons]
    gates = external_gates(required, target if tree else None)
    outstanding = list(dict.fromkeys([*required, *(gate["check_id"] for gate in gates)]))
    return {
        "contract": CONTRACT, "shadow_only": True, "target": target, "verified_tree": tree,
        "plan": plan, "deferred": plan is None, "reason": reason,
        "missing_pins": missing, "invalid_pins": invalid,
        "required_checks": required, "selection_reasons": reasons,
        "required_external_gates": gates,
        "evidence": {"authenticated": [], "missing": outstanding, "synthetic": synthetic},
        "fallback": {"required": True, "authority": "existing_ci_and_review"},
    }


def main(argv=None):
    report = observe(argv, sys.stdin.buffer)
    print(json.dumps(report, indent=2))
    return 2 if report["deferred"] else 0


if __name__ == "__main__":
    sys.exit(main())
