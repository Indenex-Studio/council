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


def read_release(root=ROOT):
    """Read the five files staged by scripts/release.sh, including both lockfiles."""
    tauri = root / "src-tauri"
    config = json.loads((tauri / "tauri.conf.json").read_bytes())
    npm = json.loads((root / "package-lock.json").read_bytes())
    cargo = tomllib.loads((tauri / "Cargo.toml").read_text())["package"]
    packages = tomllib.loads((tauri / "Cargo.lock").read_text())["package"]
    expected = config["version"]
    version(expected)
    versions = {
        "package.json": json.loads((root / "package.json").read_bytes())["version"],
        "package-lock.json": npm["version"],
        "package-lock.json packages['']": npm["packages"][""]["version"],
        "Cargo.toml": cargo["version"],
    }
    for source, actual in versions.items():
        if actual != expected:
            raise ValueError(f"{source} has {actual!r}, tauri.conf.json has {expected!r}")
    locked = [p["version"] for p in packages if p["name"] == "council"]
    if cargo["name"] != "council" or locked != [expected]:
        raise ValueError(f"expected one council {expected} in Cargo.lock, found {locked}")

    updater = config["plugins"]["updater"]
    if updater["endpoints"] != [f"{RELEASES}/latest/download/latest.json"]:
        raise ValueError("updater endpoint differs from the Council release channel")
    key = base64.b64decode(updater["pubkey"], validate=True)
    lines = key.splitlines()
    if len(lines) != 2 or not lines[0].startswith(b"untrusted comment:") or not lines[1]:
        raise ValueError("missing Minisign public key")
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


def preflight(release, tag, assets, *, current, ready=None):
    """Compare a synthetic workflow out/ tree with running and pending-restart versions."""
    installed = ready if ready is not None else current
    if version(installed) < version(current):
        raise ValueError("ready version precedes the running version")
    report = {
        "current": current, "ready": ready, "tag": tag,
        "rollback": {"automatic": False, "manual_tag": f"v{current}"},
        "signature": "not_checked",
    }
    if tag != f"v{release.version}":
        return dict(report, error="tag_mismatch")
    for name in ("latest.json", BINARY, "council.png", SIDECAR):
        if not assets.get(name):
            return dict(report, error=f"missing_asset:{name}")
    try:
        manifest = json.loads(assets["latest.json"])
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

    candidate, floor = version(release.version), version(installed)
    if candidate < floor:
        return dict(report, error="rollback_candidate", retain=installed)
    if candidate == floor:
        return dict(report, error="already_ready" if ready == release.version else "stale", retain=installed)

    signature = platform.get("signature")
    if not isinstance(signature, str) or not signature.strip():
        return dict(report, error="missing_signature")
    try:
        if signature.encode("ascii") != assets[SIDECAR].strip():
            return dict(report, error="signature_mismatch")
        decoded = base64.b64decode(signature, validate=True)
    except ValueError:
        return dict(report, error="invalid_signature_encoding")
    status = verify_signature(release.public_key, decoded, assets[BINARY])
    return dict(report, signature=status, error=None if status == "verified" else f"signature_{status}")
