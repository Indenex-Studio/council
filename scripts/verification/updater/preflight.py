"""Offline checks for Council's release output. Candidate files stay in memory."""

import base64
from contextlib import ExitStack
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parents[3]
REPOSITORY = "Indenex/council"
RELEASES = f"https://github.com/{REPOSITORY}/releases"
TARGET = "linux-x86_64"
BINARY = f"council-{TARGET}"
SIDECAR = f"{BINARY}.sig"


def version(value):
    """The release script uses three numeric components. Tauri compares SemVer."""
    if not isinstance(value, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value):
        raise ValueError(f"invalid release version: {value!r}")
    parts = tuple(map(int, value.split(".")))
    if max(parts) >= 2**64 or ".".join(map(str, parts)) != value:
        raise ValueError(f"invalid SemVer components: {value!r}")
    return parts


@dataclass(frozen=True)
class Release:
    version: str
    public_key: bytes


def source(name):
    return (ROOT / name).read_text(encoding="utf-8")


def read_release(read=source):
    """Read the five files staged by scripts/release.sh, including both lockfiles."""
    config = json.loads(read("src-tauri/tauri.conf.json"))
    npm = json.loads(read("package-lock.json"))
    cargo = tomllib.loads(read("src-tauri/Cargo.toml"))
    packages = tomllib.loads(read("src-tauri/Cargo.lock"))["package"]
    if cargo["package"]["name"] != "council" or not any(b["name"] == "council" for b in cargo["bin"]):
        raise ValueError("expected the council package and executable")
    expected = config["version"]
    version(expected)
    versions = {
        "package.json": json.loads(read("package.json"))["version"],
        "package-lock.json": npm["version"],
        "package-lock.json packages['']": npm["packages"][""]["version"],
        "Cargo.toml": cargo["package"]["version"],
    }
    for source, actual in versions.items():
        if actual != expected:
            raise ValueError(f"{source} has {actual!r}, tauri.conf.json has {expected!r}")
    locked = [p["version"] for p in packages if p["name"] == "council"]
    if locked != [expected]:
        raise ValueError(f"expected one council {expected} in Cargo.lock, found {locked}")

    updater = config["plugins"]["updater"]
    if updater["endpoints"] != [f"{RELEASES}/latest/download/latest.json"]:
        raise ValueError("updater endpoint differs from the Council release channel")
    key = base64.b64decode(updater["pubkey"], validate=True)
    lines = key.splitlines()
    if len(lines) != 2 or not lines[0].startswith(b"untrusted comment:"):
        raise ValueError("missing Minisign public key")
    if len(base64.b64decode(lines[1], validate=True)) != 42:
        raise ValueError("invalid Minisign public key length")
    return Release(expected, key)


def verify_signature(public_key, signature, binary):
    """Pass Tauri's decoded files to an existing Minisign verifier via Linux RAM files."""
    verifier = shutil.which("minisign")
    if not verifier:
        return "unavailable"
    with ExitStack() as stack:
        fds = []
        for name, data in (("key", public_key), ("signature", signature), ("binary", binary)):
            file = stack.enter_context(os.fdopen(os.memfd_create(name), "w+b"))
            file.write(data)
            file.seek(0)
            fds.append(file.fileno())
        key, sig, payload = (f"/proc/self/fd/{fd}" for fd in fds)
        result = subprocess.run(
            [verifier, "-V", "-p", key, "-x", sig, "-m", payload],
            pass_fds=fds, stdin=subprocess.DEVNULL, capture_output=True, timeout=10,
        )
    return "verified" if result.returncode == 0 else "rejected"


def unique_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("ambiguous manifest field")
    return fields


def preflight(release, tag, assets, *, current, ready=None):
    """Compare a synthetic workflow out/ tree with running and pending-restart versions."""
    installed = ready if ready is not None else current
    floor = version(installed)
    if floor < version(current):
        raise ValueError("ready version precedes the running version")
    report = {
        "current": current, "ready": ready, "tag": tag, "retain": installed,
        "rollback": {"automatic": False, "manual_tag": f"v{current}"},
        "signature": "not_checked",
    }
    if tag != f"v{release.version}":
        return dict(report, error="tag_mismatch")
    for name in ("latest.json", BINARY, "council.png", SIDECAR):
        if not assets.get(name):
            return dict(report, error=f"missing_asset:{name}")
    try:
        manifest = json.loads(assets["latest.json"], object_pairs_hook=unique_fields)
    except ValueError:
        return dict(report, error="invalid_manifest")
    if not isinstance(manifest, dict) or manifest.get("version") != release.version:
        return dict(report, error="version_mismatch")
    platforms = manifest.get("platforms")
    if not isinstance(platforms, dict) or set(platforms) != {TARGET}:
        return dict(report, error="target_mismatch")
    platform = platforms[TARGET]
    if not isinstance(platform, dict) or platform.get("url") != f"{RELEASES}/download/{tag}/{BINARY}":
        return dict(report, error="asset_url_mismatch")

    candidate = version(release.version)
    if candidate < floor:
        return dict(report, error="rollback_candidate")
    if candidate == floor:
        return dict(report, error="already_ready" if ready == release.version else "stale")

    signature = platform.get("signature")
    if not isinstance(signature, str) or not signature.strip():
        return dict(report, error="missing_signature")
    try:
        if signature.encode("ascii") != assets[SIDECAR].strip():
            return dict(report, error="signature_mismatch")
        decoded = base64.b64decode(signature, validate=True)
    except ValueError:
        return dict(report, error="invalid_signature_encoding")
    try:
        status = verify_signature(release.public_key, decoded, assets[BINARY])
    except (OSError, subprocess.TimeoutExpired):
        status = "verifier_error"
    return dict(report, signature=status, error=None if status == "verified" else f"signature_{status}")
