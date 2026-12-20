"""Run only the restart cohort against an offline export of Studio T208."""
import argparse
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

PIN = "a9df37bc431aa19351099d81f505859add44f72c"
TREE = "c9e95aaf7cd06f0746af74db847be25d9cc47d4b"
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SCRATCH = Path("/run/media/system/NVME2TB/WAR/council-test")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--with-fix", action="store_true", help="Apply the proposed UI patch only in the export")
    args = parser.parse_args()
    env = dict(os.environ, GIT_NO_LAZY_FETCH="1", npm_config_offline="true", TZ="UTC")
    if subprocess.check_output(["git", "rev-parse", PIN + "^{tree}"], cwd=ROOT, env=env).decode().strip() != TREE:
        raise SystemExit("Unexpected T208 source tree")
    source = subprocess.check_output(
        ["git", "archive", PIN, "--", "src", "package.json", "package-lock.json",
         "tsconfig.json", "svelte.config.js", "vitest.config.ts"], cwd=ROOT, env=env,
    )
    with tempfile.TemporaryDirectory(prefix="recovery-ui-", dir=SCRATCH if SCRATCH.is_dir() else None) as tmp:
        work = Path(tmp)
        env.update(HOME=tmp, TMPDIR=tmp, XDG_CACHE_HOME=tmp)
        with tarfile.open(fileobj=io.BytesIO(source)) as archive:
            archive.extractall(work, filter="data")
        if args.with_fix:
            subprocess.run(["git", "apply", "--whitespace=error-all", str(HERE / "monitor.patch")],
                           cwd=work, env=env, check=True)
        cache = ROOT / "node_modules"
        versions = json.loads((work / "package-lock.json").read_text())["packages"]
        for package in ("svelte", "vite", "vitest", "jsdom", "@sveltejs/vite-plugin-svelte", "@tauri-apps/api"):
            expected = versions[f"node_modules/{package}"]["version"]
            metadata = cache / package / "package.json"
            if not metadata.is_file() or json.loads(metadata.read_text())["version"] != expected:
                raise SystemExit(f"Expected cached {package} {expected}")
        shutil.copytree(cache, work / "node_modules", symlinks=True,
                        ignore=shutil.ignore_patterns(".vite*", ".cache"))
        test = HERE.relative_to(ROOT) / "recovery.test.ts"
        (work / test.parent).mkdir(parents=True)
        shutil.copyfile(HERE / "recovery.fixture.ts", work / test)
        print("T208", PIN, "+ monitor.patch" if args.with_fix else "(unmodified)", flush=True)
        return subprocess.run(
            ["node", "node_modules/vitest/vitest.mjs", "run", str(test), "--maxWorkers=1", "--reporter=verbose"],
            cwd=work, env=env, timeout=90,
        ).returncode


if __name__ == "__main__":
    raise SystemExit(main())
