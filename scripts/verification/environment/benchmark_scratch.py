"""Measure archive preflight across private Rust workspaces using synthetic pins only."""
import json
from pathlib import Path
from statistics import median
import tempfile
from time import perf_counter_ns

from benchmark import fixture, sha256
import preflight


class ScratchFixture:
    """One disposable host snapshot and 36 opaque stand-ins, unrelated to real crates."""

    def __init__(self, root: Path, size=4096):
        _, profile = fixture(root, "rust", size)
        self.spec = json.loads(profile.read_bytes())
        self.scratch_root = root / "scratch"
        self.scratch_root.mkdir(mode=0o700)

        names = ["alpha", "beta"] + [f"dep{i}" for i in range(34)]
        package = 'name = "receipt_harness"\nversion = "0.0.0"\n'
        manifest = '[package]\n' + package + '[lib]\npath = "lib.rs"\n[dependencies]\n'
        lock = 'version = 3\n[[package]]\n' + package + f'dependencies = {json.dumps(names)}\n'
        self.archives = []
        for i, name in enumerate(names):
            path = root / "archives" / f"{name}-1.0.0.crate"
            if i >= 2:  # fixture() already supplied alpha and beta.
                path.write_bytes(bytes([i]) * size)
                path.chmod(0o444)
            self.archives.append(path)
            manifest += f'{name} = "=1.0.0"\n'
            lock += (f'[[package]]\nname = "{name}"\nversion = "1.0.0"\n'
                     'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                     f'checksum = "{sha256(path.read_bytes())}"\n')

        self.files = {"Cargo.toml": (manifest + "[workspace]\n").encode(),
                      "Cargo.lock": lock.encode(), "lib.rs": b"// synthetic source\n"}
        self.spec.update(
            manifest_sha256=sha256(self.files["Cargo.toml"]),
            lock_sha256=sha256(self.files["Cargo.lock"]),
            original_lock_sha256=sha256(lock.replace("receipt_harness", "fixture_app").encode()),
            source_sha256=sha256(self.files["lib.rs"]),
        )

    def request(self, run_id, *, compact=False):
        workspace = Path(tempfile.mkdtemp(prefix="receipt-", dir=self.scratch_root))
        for name, data in self.files.items():
            (workspace / name).write_bytes(data)
        jobs = ["-j2"] if compact else ["-j", "2"]
        flags = ["--lib", "--no-run", "--frozen", *jobs, "--message-format=json-render-diagnostics"]
        profile = self.scratch_root.parent / (workspace.name + ".json")
        profile.write_text(json.dumps(dict(self.spec, workspace=str(workspace),
                                           flags=flags, run_id=run_id)))
        return workspace, profile


def benchmark(root):
    size = 128 * 1024
    host = ScratchFixture(root, size)
    total = 36 * size
    timings = {"cold": [], "warm": []}

    def measure(batch, run_id, *, compact=False):
        workspace, profile = host.request(run_id, compact=compact)
        start = perf_counter_ns()
        report = batch.prepare("rust", workspace, profile)
        return report, (perf_counter_ns() - start) / 1e6

    for pair in range(5):
        batch = preflight.Batch(scratch_root=host.scratch_root)
        cold, elapsed = measure(batch, f"cold-{pair}")
        timings["cold"].append(elapsed)
        inputs = dict(batch.inputs)
        if (not cold["eligible"] or cold["counts"] != {"verified": 36}
                or cold["verified_bytes"] != total or cold["reused_bytes"] != 0
                or len(inputs) != 36 or not all(isinstance(b, bytes) for b in inputs.values())):
            raise RuntimeError(cold.get("reason", "incomplete cold inventory"))

        warm, elapsed = measure(batch, f"warm-{pair}", compact=True)
        timings["warm"].append(elapsed)
        if (not warm["eligible"] or warm["counts"] != {"reused": 36}
                or warm["verified_bytes"] != 0 or warm["reused_bytes"] != total
                or cold["dependency_key"] != warm["dependency_key"]
                or cold["execution_key"] == warm["execution_key"]
                or inputs.keys() != batch.inputs.keys()
                or any(batch.inputs[k] is not b for k, b in inputs.items())):
            raise RuntimeError(warm.get("reason", "incorrect cross-workspace reuse"))

    # Replace one object after a warm hit. Then leave just 23 of the 36 pins.
    sample = host.archives[-1]
    sample.rename(root / "saved")
    sample.write_bytes(b"!" * size)
    sample.chmod(0o444)
    failures = {}
    for reason, expected in (("corrupt_archive", {"corrupt_archive": 1, "reused": 35}),
                             ("missing_archive", {"missing_archive": 13, "verified": 23})):
        if reason == "missing_archive":
            for path in host.archives[23:]:
                path.rename(root / path.name)
        report, elapsed = measure(batch, f"blocked-{expected[reason]}")
        if (report["eligible"] or batch.inputs or report.get("reason") != reason
                or report["counts"] != expected):
            raise RuntimeError("failed to block " + reason)
        failures[reason] = {"counts": report["counts"], "ms": round(elapsed, 3)}
    return {
        "fixture": "synthetic_rust", "pairs": len(timings["cold"]), "unique": len(inputs),
        "same_dependency_key": cold["dependency_key"] == warm["dependency_key"],
        "distinct_execution_keys": cold["execution_key"] != warm["execution_key"],
        "cold_verified_bytes": cold["verified_bytes"], "warm_reused_bytes": warm["reused_bytes"],
        "warm_verified_bytes": warm["verified_bytes"], "blocked": failures,
        "median_ms": {phase: round(median(times), 3) for phase, times in timings.items()},
    }


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="preflight-") as directory:
        print(json.dumps(benchmark(Path(directory)), sort_keys=True))
