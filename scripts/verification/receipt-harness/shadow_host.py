"""Trusted child of shadow.rs, staged beside the verified T214 files only."""
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import subprocess
import sys

CONTRACT = "council.shadow.v1"
T229 = "f0182ad1004d7389a40914137f0d1154fd5c6a6a"
TREE = "385db68ae4b73be71bec5010d9935b480f521e1c"
BASE = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34"
TARGET = {
    "repository": "Indenex-Studio/council", "base_revision": BASE,
    "source_revision": T229, "integration_candidate": T229,
    "git_tree": TREE, "fixture_revision": None,
}
# This adapter revision establishes applicability only for the historical
# PR #4 pairs. A changed response cannot establish a new rule for T229.
CODEQL_APPLICABILITY = "unknown"
CONTROLS = ("policy_revision", "environment", "toolchain", "dependencies")
REQUEST = json.dumps({"contract": CONTRACT, **TARGET, "t219": []}).encode()
MAX_BYTES = 1 << 20
ENV = {"PATH": os.defpath, "LC_ALL": "C", "GIT_ALLOW_PROTOCOL": "",
       "GIT_TERMINAL_PROMPT": "0", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}


@dataclass(frozen=True)
class Observation:
    plan: bytes | None = None
    inspected: bool = False
    missing: tuple = ()
    checks: int = 0
    outstanding: int = 0
    applicability: str = "unknown"


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError
        result[key] = value
    return result


def reject(_):
    raise ValueError


def plan_bytes(raw):
    """Return exactly the top-level plan value token in an already validated object."""
    # Scan JSON values, never braces or strings by regex. Decoder indexes are
    # Unicode offsets. Slice the original UTF-8 buffer, preserving all escapes.
    text = raw.decode("utf-8")
    decoder = json.JSONDecoder()

    def skip(pos):
        while text[pos] in " \r\n\t":
            pos += 1
        return pos

    pos = skip(0) + 1
    while text[skip(pos)] != "}":
        key, pos = decoder.raw_decode(text, skip(pos))
        start = skip(skip(pos) + 1)
        _, end = decoder.raw_decode(text, start)
        if key == "plan":
            return raw[len(text[:start].encode()):len(text[:end].encode())]
        pos = skip(end)
        if text[pos] != ",":
            break
        pos += 1
    raise ValueError


def consume(raw, code, pins):
    """Consume only the response to REQUEST from the trusted direct child."""
    if code not in (0, 2) or not 0 < len(raw) <= MAX_BYTES:
        return Observation()
    try:
        doc = json.loads(raw.decode("utf-8"), object_pairs_hook=unique, parse_constant=reject)
        if (set(doc) != {"contract", "shadow_only", "target", "verified_tree", "plan",
                         "deferred", "reason", "missing_pins", "invalid_pins",
                         "required_checks", "selection_reasons", "required_external_gates",
                         "evidence", "fallback"}
                or doc["contract"] != CONTRACT or doc["shadow_only"] is not True
                or doc["target"] != TARGET or doc["verified_tree"] != TARGET["git_tree"]
                or doc["fallback"] != {"required": True, "authority": "existing_ci_and_review"}
                or doc["fallback"]["required"] is not True):
            return Observation()
        checks = doc["required_checks"]
        reasons = doc["selection_reasons"]
        gates = doc["required_external_gates"]
        if (not isinstance(checks, list) or not 1 <= len(checks) <= 10
                or len(set(checks)) != len(checks) or "security.codeql" in checks
                or not isinstance(reasons, dict) or set(reasons) != set(checks)
                or not all(isinstance(i, str) and isinstance(reasons[i], str) for i in checks)
                or not isinstance(gates, list) or not gates):
            return Observation()
        applicability = gates[-1]["applicability"]
        expected = [{"check_id": key, "applicability": "required", "verdict": "unknown"}
                    for key in checks if key in ("security.review", "release.verify")]
        expected.append({"check_id": "security.codeql", "app": "github-advanced-security",
                         "name": "CodeQL", "applicability": CODEQL_APPLICABILITY, "verdict": "unknown"})
        outstanding = [*checks, "security.codeql"]
        if (gates != expected or applicability not in ("unknown", "required")
                or doc["evidence"] != {"authenticated": [], "missing": outstanding, "synthetic": []}):
            return Observation()
        missing = tuple(k for k in CONTROLS if k not in pins)
        plan = doc["plan"]
        if (bool(missing) != (code == 2)
                or doc["reason"] != ("Missing or invalid host inputs." if missing else None)
                or doc["missing_pins"] != list(missing) or doc["invalid_pins"] != []
                or doc["deferred"] is not (code == 2) or (plan is None) != (code == 2)):
            return Observation()
        info = Observation(None, True, missing, len(checks), len(outstanding), applicability)
        if (code or missing or set(pins) != set(CONTROLS) or applicability == "unknown"
                or any(not re.fullmatch(r"sha256:[0-9a-f]{64}", v) or not int(v[7:], 16)
                       for v in pins.values())):
            return info
        if (not isinstance(plan, dict)
                or type(plan["schema_version"]) is not int or plan["schema_version"] != 1
                or any(plan[key] != TARGET[key] for key in
                       ("repository", "source_revision", "base_revision", "integration_candidate"))
                or plan["policy_revision"] != pins["policy_revision"]
                or [s["check_id"] for s in plan["required_checks"]] != checks
                or any(s["selection_reason"] != reasons[s["check_id"]]
                       for s in plan["required_checks"])):
            return Observation()
        # T202 still owns strict v1 validation and evidence evaluation.
        return Observation(plan_bytes(raw), True, (), len(checks), len(outstanding), applicability)
    except (KeyError, IndexError, TypeError, ValueError, RecursionError):
        return Observation()


def observe(work, repo, pins):
    """Use fixed host arguments. No command, path, report or digest comes from a candidate."""
    try:
        if (set(pins) - set(CONTROLS)
                or any(not re.fullmatch(r"sha256:[0-9a-f]{64}", v) or not int(v[7:], 16)
                       for v in pins.values())):
            return Observation()
        parents = subprocess.run(
            ["git", "--no-lazy-fetch", "--no-replace-objects", "rev-list", "-1", "--parents", T229],
            cwd=repo, env=ENV, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, timeout=3)
        if parents.returncode or parents.stdout.split() != [T229.encode(), BASE.encode()]:
            return Observation()
        args = [sys.executable, "-I", "-B", str(work / "shadow.py"), "--repo", str(repo)]
        for key in CONTROLS:
            if key in pins:
                args.extend(["--" + key.replace("_", "-"), pins[key]])
        child = subprocess.run(args, cwd=work, env=ENV, input=REQUEST, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, timeout=15)
        return consume(child.stdout, child.returncode, pins)
    except (OSError, ValueError, TypeError, subprocess.SubprocessError):
        return Observation()


if __name__ == "__main__":
    # Private process interface. Only the trusted Rust host provides the profile.
    if len(sys.argv) != 2 + len(CONTROLS):
        sys.exit(2)
    result = observe(Path(__file__).resolve().parent, Path(sys.argv[1]),
                     dict(zip(CONTROLS, sys.argv[2:])))
    if result.plan is None:
        sys.exit(2)
    sys.stdout.buffer.write(result.plan)
