"""Compare first and repeated preflight in one batch using private RAM fixtures."""
import base64
import hashlib
import json
from pathlib import Path
from statistics import median
import tempfile
from time import perf_counter_ns

import preflight


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def fixture(root: Path, kind: str, size: int = 4096) -> tuple[Path, Path]:
    """Create non-runnable stand-ins for tool binaries and opaque registry bytes."""
    workspace, archives, tools = root / "workspace", root / "archives", root / "tools"
    for directory in (workspace, archives, tools):
        directory.mkdir()

    dependencies = {"alpha": "1.0.0", "beta": "1.0.0"}
    if kind == "rust":
        package = 'name = "fixture"\nversion = "1.0.0"\n'
        manifest = '[package]\n' + package + '[dependencies]\nalpha = "=1.0.0"\nbeta = "=1.0.0"\n'
        lock = 'version = 3\n[[package]]\n' + package + 'dependencies = ["alpha", "beta"]\n'
        flags = ["--lib", "--frozen"]
    else:
        package = {"name": "fixture", "version": "1.0.0", "dependencies": dependencies}
        manifest = json.dumps(package)
        packages = {"": package}
        flags = ["--offline", "--ignore-scripts"]

    for name, version in dependencies.items():
        data = name[0].encode() * size
        if kind == "rust":
            path = archives / f"{name}-{version}.crate"
            lock += (f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
                     'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                     f'checksum = "{sha256(data)}"\n')
        else:
            digest = hashlib.sha512(data).digest()
            key = digest.hex()
            path = archives / "sha512" / key[:2] / key[2:4] / key[4:]
            path.parent.mkdir(parents=True, exist_ok=True)
            packages[f"node_modules/{name}"] = {
                "version": version,
                "resolved": f"https://registry.npmjs.org/{name}/-/{name}-{version}.tgz",
                "integrity": "sha512-" + base64.b64encode(digest).decode(),
            }
        path.write_bytes(data)
        path.chmod(0o444)

    if kind == "npm":
        packages["node_modules/alpha"]["hasInstallScript"] = True
        packages["node_modules/alpha/node_modules/beta"] = packages["node_modules/beta"]
        lock = json.dumps({"lockfileVersion": 3, "packages": packages})
    manifest_name, lock_name = preflight.FILES[kind]
    (workspace / manifest_name).write_text(manifest)
    (workspace / lock_name).write_text(lock)

    versions = {}
    for name in sorted(preflight.TOOLS[kind]):
        tool = tools / name
        content = f"fake {name}".encode()
        tool.write_bytes(content)
        tool.chmod(0o555)
        versions[name] = {"path": str(tool), "version": "1.0.0", "sha256": sha256(content)}
    profile = root / "profile.json"
    profile.write_text(json.dumps({
        "kind": kind, "workspace": str(workspace), "archives": str(archives),
        "project": "council", "runner": "fixture", "trust_domain": "test",
        "target": "x86_64-unknown-linux-gnu", "policy_sha256": sha256(b"fixture-policy"),
        "runner_image_sha256": sha256(b"fixture-image"), "flags": flags, "tools": versions,
        "manifest_sha256": sha256(manifest.encode()), "lock_sha256": sha256(lock.encode()),
    }))
    return workspace, profile


def benchmark(root, kind):
    size = 1 << 20
    workspace, profile = fixture(root, kind, size)
    references = 3 if kind == "npm" else 2
    timings = {"cold": [], "warm": []}
    for _ in range(5):
        batch = preflight.Batch()
        for phase in timings:
            start = perf_counter_ns()
            report = batch.prepare(kind, workspace, profile)
            timings[phase].append((perf_counter_ns() - start) / 1e6)
            if not report["eligible"]:
                raise RuntimeError(report["reason"])
            expected = 2 * size if phase == "cold" else 0
            if (report["references"] != references or report["unique"] != 2
                    or report["verified_bytes"] != expected
                    or report["reused_bytes"] != 2 * size - expected):
                raise RuntimeError("unexpected deduplication counters")
            if phase == "cold":
                cold = dict(batch.inputs)
                fingerprint = report["fingerprint"]
                if len(cold) != 2 or not all(isinstance(b, bytes) and len(b) == size
                                             for b in cold.values()):
                    raise RuntimeError("expected two immutable inputs")
            elif (report["fingerprint"] != fingerprint or batch.inputs.keys() != cold.keys()
                  or any(batch.inputs[key] is not value for key, value in cold.items())):
                raise RuntimeError("warm pass failed to reuse the verified bytes")
    # Fail a warm request, then a fresh request. Neither may expose a partial set.
    _, refs = preflight.inventory(kind, workspace)
    sample = root / "archives" / next(iter(refs)).relative
    failures = {}
    for reason in ("corrupt_archive", "missing_archive"):
        if reason == "corrupt_archive":
            sample.chmod(0o644)
            sample.write_bytes(b"!" * size)
            sample.chmod(0o444)
        else:
            sample.rename(root / "absent")
        start = perf_counter_ns()
        result = batch.prepare(kind, workspace, profile)
        failures[reason] = round((perf_counter_ns() - start) / 1e6, 3)
        if result["eligible"] or result.get("reason") != reason or batch.inputs:
            raise RuntimeError("failed to block " + reason)
    return {
        "pairs": len(timings["cold"]), "references": references, "unique": 2,
        "cold_verified_bytes": 2 * size, "warm_reused_bytes": 2 * size,
        "warm_verified_bytes": 0, "blocked_ms": failures,
        "median_ms": {phase: round(median(times), 3) for phase, times in timings.items()},
    }


if __name__ == "__main__":
    results = {}
    for kind in ("rust", "npm"):
        with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="preflight-") as directory:
            results[kind] = benchmark(Path(directory), kind)
    print(json.dumps(results, sort_keys=True))
