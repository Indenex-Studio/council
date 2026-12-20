"""Bounded host preflight for published T229. No runner discovery or execution."""

from dataclasses import asdict, dataclass
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
from typing import Callable

# Launch with -I from a reviewed host copy outside the candidate.
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import adapter
import shadow


CONTRACT = "council.preflight.v1"
HOST_REVISION = "beab3dc043bea1876646ff53ac607a363ee48b2e"
BASE = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34"
HEAD = "f0182ad1004d7389a40914137f0d1154fd5c6a6a"
TREE = "385db68ae4b73be71bec5010d9935b480f521e1c"
TARGET = {
    "repository": adapter.REPOSITORY, "base_revision": BASE, "source_revision": HEAD,
    "integration_candidate": HEAD, "git_tree": TREE, "fixture_revision": None,
}
DECLARATIONS = ("package.json", "package-lock.json", "src-tauri/Cargo.toml",
                "src-tauri/Cargo.lock", ".github/workflows/release.yml")
SELECTORS_SHA256 = "edab812258126392feed412cb467fb9800bb49819c2eefd1f4be506b2953454b"
HOOKS = {
    "policy_revision": "Independent policy release binding the adapter, rules and complete recipes.",
    "environment": "Enrolled runner image, OS, target, isolation and effective environment manifest.",
    "toolchain": "Measured versions and bytes of the full toolchain, including native build tools.",
    "dependencies": "Verified installed npm, Cargo and native inputs under the approved snapshot.",
}
LIMITS = {
    "policy_revision": "Pinned host files and recipe definitions have no independent policy endorsement.",
    "environment": "The release workflow names a mutable image and supplies no worker measurement.",
    "toolchain": "Workflow channels and package versions cannot identify installed tool bytes.",
    "dependencies": "Matching manifests and locks do not measure installed packages or system libraries.",
}
GAPS = {
    "remote.dispatch": "Standalone generator comparison.",
    "rust.lib": "Complete locked offline library suite, including cases outside the 13 selectors.",
    "rust.integration": "Both integration and devices targets with fakes.",
    "store.migrations": "Nonempty schema upgrade and idempotence tests.",
    "frontend.check": "Svelte and TypeScript diagnostics.",
    "frontend.test": "Complete Vitest run with independent selection and outcome evidence.",
    "frontend.build": "Production assets and verified frontend.dist.",
    "native.build": "Native build and verified native.council-linux-x86_64.",
    "security.review": "Independent candidate-bound security.report.",
    "release.verify": "External update compatibility, artifact and signature verification.",
    "security.codeql": "Independent applicability and exact aggregate context at this head.",
}
LOCAL_ERRORS = (adapter.Deferred, OSError, subprocess.SubprocessError, ValueError, KeyError)


def sha(raw):
    return "sha256:" + hashlib.sha256(raw).hexdigest()


def fingerprints(repo):
    """Source observations only. Never interpret a candidate file as policy."""
    if adapter.git(repo, "rev-list", "-1", "--parents", HEAD).decode().split() != [HEAD, BASE]:
        raise adapter.Deferred("Unexpected published parent.")
    return source_fingerprints(repo, TARGET)


def source_fingerprints(repo, target):
    """Measure declarations for an independently inspected, host-pinned target."""
    base, head, candidate, tree = (target[key] for key in shadow.GIT_PINS)
    host_files = {}
    for name in ("adapter.py", "compare.py", "shadow.py"):
        raw = adapter.git(repo, "cat-file", "blob",
                          f"{HOST_REVISION}:scripts/verification/council/{name}", limit=128 * 1024)
        with (HERE / name).open("rb") as local:
            if local.read(len(raw) + 1) != raw:
                raise adapter.Deferred("Host adapter drift.")
        host_files[name] = sha(raw)

    # Compare regular-file Git entries, including modes, before reading base bytes.
    entries = adapter.git(repo, "ls-tree", "-rz", base, "--", *DECLARATIONS)
    if (entries.count(b"\0") != len(DECLARATIONS)
            or any(entries != adapter.git(repo, "ls-tree", "-rz", pin, "--", *DECLARATIONS)
                   for pin in dict.fromkeys((head, candidate)))):
        raise adapter.Deferred("Declaration drift.")
    declarations = {}
    for line in entries.rstrip(b"\0").split(b"\0"):
        meta, path = line.split(b"\t", 1)
        name = path.decode("ascii")
        if not meta.startswith(b"100644 blob ") or name not in DECLARATIONS:
            raise adapter.Deferred("Unexpected declaration type.")
        declarations[name] = sha(adapter.git(repo, "cat-file", "blob", f"{base}:{name}",
                                             limit=256 * 1024))
    if declarations.keys() != set(DECLARATIONS):
        raise adapter.Deferred("Missing declaration.")
    return {
        "host_revision": HOST_REVISION, "host_files": host_files,
        "recipe_definitions": adapter.digest({k: asdict(v) for k, v in adapter.RECIPES.items()}),
        "source_tree": adapter.digest({"base": base, "head": head, "candidate": candidate, "git_tree": tree}),
        "declarations": declarations,
    }


@dataclass(frozen=True)
class Record:
    """Exact opaque manifest and its authenticated metadata, supplied outside Git."""
    binding: str
    observed_at: int
    expires_at: int
    manifest: bytes


@dataclass(frozen=True)
class Host:
    """Trusted in-process boundary. No JSON decoder, CLI flag or default verifier."""
    project: str
    trust_domain: str
    runner: str
    snapshot: str
    head_generation: int
    now: int
    max_age: int
    records: dict[str, Record]
    # Verify the complete record and return its independently approved manifest digest.
    verify_policy: Callable[[Record], str | None]
    verify_runner: Callable[[Record], str | None]


def binding(host, facts, key, policy, *, target=TARGET):
    return adapter.digest({
        "contract": CONTRACT, "target": dict(target), "observations": facts, "input": key,
        "policy_revision": policy, "project": host.project, "trust_domain": host.trust_domain,
        "runner": host.runner, "snapshot": host.snapshot, "head_generation": host.head_generation,
    })


def control_inputs(host, facts, *, target=TARGET):
    """Hash only independently approved bytes. Policy must precede runner evidence."""
    pins = {}
    status = dict.fromkeys(shadow.CONTROL_PINS, "missing")
    if facts is None or host is None:
        return pins, status
    if (type(host) is not Host or type(host.records) is not dict
            or len(host.records) > len(status) or not host.records.keys() <= status.keys()
            or any(type(s) is not str or not re.fullmatch(r"[!-~]{1,256}", s)
                   for s in (host.project, host.trust_domain, host.runner, host.snapshot))
            or any(type(n) is not int or not 0 < n < 2**63
                   for n in (host.head_generation, host.now, host.max_age))):
        return {}, dict.fromkeys(status, "invalid_host_context")

    for key in shadow.CONTROL_PINS:
        if key not in host.records:
            continue
        record = host.records[key]
        policy = pins.get("policy_revision")
        if key != "policy_revision" and policy is None:
            status[key] = "missing_policy"
        elif (type(record) is not Record or type(record.manifest) is not bytes
              or not 0 < len(record.manifest) <= 1024 * 1024
              or type(record.observed_at) is not int or type(record.expires_at) is not int
              or type(record.binding) is not str
              or record.binding != binding(host, facts, key, policy, target=target)):
            status[key] = "invalid_record"
        elif (not 0 <= record.observed_at <= host.now < record.expires_at < 2**63
              or host.now - record.observed_at > host.max_age):
            status[key] = "not_fresh"
        else:
            verify = host.verify_policy if key == "policy_revision" else host.verify_runner
            try:
                approved = verify(record)
            except Exception:
                approved = None  # Never expose external exception text or accept on error.
            measured = sha(record.manifest)
            if type(approved) is str and approved == measured:
                pins[key] = measured
                status[key] = "authenticated"
            else:
                status[key] = "unverified"
    return pins, status


def advisory(repo, result):
    """Coordinator counts describe selected scope only."""
    selectors = None
    if result["verified_tree"] == TREE:
        try:
            manifest = json.loads(shadow.fixture_blob(repo, "manifest.json", shadow.MANIFEST_SHA256))
            raw = shadow.fixture_blob(repo, "selectors.txt", SELECTORS_SHA256)
            names = raw.splitlines()
            if (manifest["candidate_tree"] == TREE and manifest["studio_main_commit"] == BASE
                    and len(set(names)) == len(names) == manifest["selector_count"] == 13):
                selectors = {"fixture_revision": shadow.T208, "sha256": sha(raw), "count": len(names)}
        except LOCAL_ERRORS:
            pass  # Optional scope reference. Never change verification requirements.
    return {
        "advisory_only": True, "source": "coordinator_reported_scope", "authenticated": False,
        "reported_selected": {
            "frontend.test": {"count": 100, "selector_reference": None},
            "rust.lib": {"count": 13, "selector_reference": selectors},
        },
        "remaining": {name: GAPS[name] for name in result["evidence"]["missing"]},
    }


def preflight(repo, host=None):
    def observe(pins):
        args = ["--repo", str(repo)]
        for key, value in pins.items():
            args.extend(["--" + key.replace("_", "-"), value])
        request = json.dumps({"contract": shadow.CONTRACT, **TARGET}).encode()
        return shadow.observe(args, io.BytesIO(request))

    result = observe({})
    facts = None
    issue = "candidate_unavailable"
    if result["verified_tree"] == TREE:
        try:
            facts = fingerprints(repo)
            issue = None
        except LOCAL_ERRORS:
            issue = "pinned_sources_unavailable_or_changed"
    pins, status = control_inputs(host, facts)
    if pins:
        result = observe(pins)
        if result["verified_tree"] != TREE:
            issue = "candidate_unavailable_on_recheck"
            facts = None
            pins, status = control_inputs(None, facts)
            result = result | {"missing_pins": list(shadow.CONTROL_PINS)}
    return {
        "contract": CONTRACT, "shadow_only": True, "inspection_issue": issue,
        "observable_fingerprints": facts,
        "control_inputs": {
            key: {"status": state, "authenticated_digest": pins.get(key),
                  "observation_limit": LIMITS[key], "required_hook": HOOKS[key]}
            for key, state in status.items()
        },
        "advisory": advisory(repo, result),
        "shadow": result,
    }


def main(argv=None):
    parser = adapter.Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--repo", required=True, action="append")
    try:
        args = parser.parse_args(argv)
        if len(args.repo) != 1 or not args.repo[0]:
            raise adapter.Deferred("Invalid repository.")
        report = preflight(args.repo[0])
    except adapter.Deferred:
        print("Expected one --repo argument.", file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2))
    return 2 if report["shadow"]["deferred"] else 0


if __name__ == "__main__":
    sys.exit(main())
