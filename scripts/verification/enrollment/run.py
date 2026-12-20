"""Offline differential fixtures. Compile selected pinned functions, never Council."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
T198 = "95a02eb61317e3a110ed6c006375ec88bae391ed"
T208 = "b0e71c48ea7da903ec8c363cd1afb5ce482511ef"


def source(pin, name):
    return subprocess.check_output(
        ["git", "--no-replace-objects", "show", f"{pin}:src-tauri/src/{name}.rs"],
        cwd=ROOT, text=True, timeout=5,
        env=dict(os.environ, GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL=""),
    )


def before(text, marker):
    return text[:text.index(marker)]


def module(pin, name):
    return before(source(pin, name), "\n#[cfg(test)]\nmod tests")


def assemble():
    dispatch = source(T208, "orchestration/dispatch")
    target = source(T198, "github/auto_merge")
    fragments = {
        "schema": module(T208, "store/schema"),
        "projects": module(T208, "store/projects"),
        "signoff": module(T208, "store/signoff"),
        "tickets": module(T198, "store/auto_merge"),
        "target": target[target.index("pub(crate) struct Target"):target.index("fn protections(")],
        "votes": (dispatch[dispatch.index("pub fn facts("):dispatch.index("use crate::")]
                  + dispatch[dispatch.index("pub fn eligible_reviewer("):]),
    }
    template = (HERE / "fixtures.rs").read_text()
    return expand(template, fragments)


def expand(template, fragments):
    for name, content in fragments.items():
        marker = f"// PIN: {name}"
        if template.count(marker) != 1:
            raise ValueError(marker)
        template = template.replace(marker, content)
    return template


def main():
    print(f"T198 {T198}\nT208 {T208}", flush=True)
    build_and_run(assemble(), HERE)


def build_and_run(src, parent, extra=()):
    debug = Path(os.environ.get("COUNCIL_DEBUG", ROOT / "src-tauri/target/debug")).resolve()
    rustc = shutil.which("rustc") or str(Path.home() / ".cargo/bin/rustc")
    args = [rustc, "--edition=2021", "--test", "-Awarnings", "-"]
    for path in [debug / "deps", *sorted(debug.glob("build/*/*/out"))]:
        if path.is_dir():
            args.extend(["-L", str(path)])
    for lib in ["anyhow", "serde", "serde_json", "rusqlite", "uuid", *extra]:
        rlib = debug / f"lib{lib}.rlib"
        if lib == "libc" and not rlib.is_file():
            cached = list(debug.glob("build/libc/*/out/liblibc-*.rlib"))
            if len(cached) == 1:
                rlib = cached[0]
        if not rlib.is_file():
            raise SystemExit(f"Missing cached {rlib}")
        args.extend(["--extern", f"{lib}={rlib}"])

    with tempfile.TemporaryDirectory(dir=parent, prefix=".offline-") as work:
        binary = str(Path(work) / "fixtures")
        env = dict(os.environ, TMPDIR=work, CARGO_NET_OFFLINE="true",
                   RUSTUP_AUTO_INSTALL="0", RUSTUP_NO_UPDATE_CHECK="1")
        build = subprocess.run(args + ["-o", binary], input=src, text=True,
                               cwd=work, env=env, timeout=45)
        build.check_returncode()
        subprocess.run([binary, "--test-threads=1"], cwd=work, env=env,
                       timeout=15, check=True)


if __name__ == "__main__":
    main()
