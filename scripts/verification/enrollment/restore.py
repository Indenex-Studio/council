"""Run only the offline, RAM-backed T198/T208 restoration fixtures."""
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
from run import HERE, before, build_and_run, expand, module, source

T198 = "9c58a291d852981e1e9ef89efa386f35f550998a"
T208 = "a9df37bc431aa19351099d81f505859add44f72c"


def assemble():
    # Reuse the lightweight Store adapter without compiling the other tests.
    fixtures = (HERE / "fixtures.rs").read_text()
    adapter = fixtures[fixtures.index("mod backends {"):fixtures.index("mod votes {")]
    orchestration = source(T208, "orchestration/mod")
    init = before(orchestration[orchestration.index("pub fn init("):], "fn key(")
    return expand(adapter + (HERE / "restore.rs").read_text(), {
        "schema": module(T208, "store/schema"),
        "projects": module(T208, "store/projects"),
        "signoff": module(T208, "store/signoff"),
        "tickets": module(T198, "store/auto_merge"),
        "orchestration": init,
    })


if __name__ == "__main__":
    ram = Path("/dev/shm")
    fs, options = subprocess.check_output(
        ["findmnt", "-n", "-o", "FSTYPE,OPTIONS", "--target", str(ram)],
        text=True, timeout=5,
    ).split()
    if fs != "tmpfs" or {"ro", "noexec"} & set(options.split(",")):
        raise SystemExit("Requires writable, executable tmpfs at /dev/shm")
    print(f"T198 {T198}\nT208 {T208}\nSQLite fixtures on {ram}", flush=True)
    build_and_run(assemble(), ram)
