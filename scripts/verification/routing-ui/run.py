"""Run only the routing UI fixtures against a local, immutable T208 snapshot."""
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

PIN = "b0e71c48ea7da903ec8c363cd1afb5ce482511ef"
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CACHE = ROOT / "node_modules"
SCRATCH = Path("/run/media/system/NVME2TB/WAR/council-test")


def main():
    if not (CACHE / "vitest/vitest.mjs").is_file() or not shutil.which("node"):
        raise SystemExit("Requires Node and the cached Council frontend dependencies.")
    env = dict(os.environ, GIT_NO_LAZY_FETCH="1")
    tree = subprocess.check_output(
        ["git", "archive", "--format=tar", PIN, "--", "src", "package.json",
         "package-lock.json", "tsconfig.json", "svelte.config.js", "vitest.config.ts"],
        cwd=ROOT, env=env,
    )
    with tempfile.TemporaryDirectory(prefix="routing-ui-", dir=SCRATCH if SCRATCH.is_dir() else None) as tmp:
        work = Path(tmp)
        with tarfile.open(fileobj=io.BytesIO(tree)) as archive:
            archive.extractall(work, filter="data")
        versions = json.loads((work / "package-lock.json").read_text())["packages"]
        for package in ("svelte", "vite", "vitest", "jsdom", "@sveltejs/vite-plugin-svelte", "@tauri-apps/api"):
            expected = versions[f"node_modules/{package}"]["version"]
            if json.loads((CACHE / package / "package.json").read_text())["version"] != expected:
                raise SystemExit(f"Expected cached {package} {expected}")
        # Keep Vite and Vitest cache writes out of the source checkout.
        shutil.copytree(CACHE, work / "node_modules", symlinks=True,
                        ignore=shutil.ignore_patterns(".vite*", ".cache"))
        test = HERE.relative_to(ROOT) / "worker.test.ts"
        (work / test.parent).mkdir(parents=True)
        shutil.copyfile(HERE / "worker.fixture.ts", work / test)
        print(f"Mounted worker UI at {PIN}", flush=True)
        result = subprocess.run(
            ["node", "node_modules/vitest/vitest.mjs", "run", str(test),
             "--maxWorkers=1", "--reporter=verbose"],
            cwd=work, env=dict(env, HOME=tmp, TMPDIR=tmp, XDG_CACHE_HOME=tmp), timeout=90,
        )
        return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
