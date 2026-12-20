"""Run only the offline, RAM-backed T198/T208 restoration fixtures."""
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
from run import ROOT, HERE, before, build_and_run, expand, module, source

T198 = "9c58a291d852981e1e9ef89efa386f35f550998a"
T208 = "a9df37bc431aa19351099d81f505859add44f72c"


def assemble():
    # Reuse the lightweight Store adapter without compiling the other tests.
    fixtures = (HERE / "fixtures.rs").read_text()
    adapter = fixtures[fixtures.index("mod backends {"):fixtures.index("mod votes {")]
    rust = ROOT / "src-tauri/src"
    current = before((rust / "store/auto_merge.rs").read_text(), "\n#[cfg(test)]\nmod tests")
    store = (rust / "store/mod.rs").read_text()
    adapter = adapter.replace("mod store {", "mod store { pub use crate::standalone::auto_merge;")
    orchestration = source(T208, "orchestration/mod")
    init = before(orchestration[orchestration.index("pub fn init("):], "fn key(")
    return expand(adapter + (HERE / "restore.rs").read_text(), {
        "schema": module(T208, "store/schema"),
        "projects": module(T208, "store/projects"),
        "signoff": module(T208, "store/signoff"),
        "tickets": current,
        "standalone_tickets": current,
        "standalone_schema": before((rust / "store/schema.rs").read_text(), "\n#[cfg(test)]\nmod tests"),
        "old": module(T198, "store/auto_merge"),
        "snapshot": store[store.index("    pub fn snapshot_to"):store.index("    fn init(")],
        "install": (rust / "backup/restore.rs").read_text(),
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
    print(f"T198 working tree, negative control {T198}\nT208 {T208}\nSQLite fixtures on {ram}", flush=True)
    src = assemble()
    if sys.argv[1:] in (["--wal"], ["--recovery"]):
        # Only the selected failure windows. Keep production rename semantics, exiting the child
        # immediately after a selected successful syscall.
        src = src.replace("#[test]", "")
        src = src.replace("fs::rename(", "crate::wal::rename(")
        worker = (HERE / "wal.rs").read_text()
        if sys.argv[1:] == ["--recovery"]:
            worker = before(worker, "#[test]\nfn uncheckpointed")
            startup = (ROOT / "src-tauri/src/lib.rs").read_text()
            gate = "    if let Err(e) = backup::check_startup(&paths.data)"
            first = startup.index(gate)
            second = startup.index(gate, first + 1)
            assert first < startup.index("settings::Settings::load") < startup.index("backup::apply_pending")
            assert startup.index("backup::sync_on_start") < second < startup.index("store::Store::open")
            worker += expand((HERE / "recovery.rs").read_text(), {
                "before_settings": before(startup[first:], "    paths.ensure()"),
                "before_store": before(startup[second:], "    // A restore or sync"),
            })
        src += "\nmod wal {" + worker + "}"
    elif sys.argv[1:]:
        raise SystemExit("usage: restore.py [--wal|--recovery]")
    build_and_run(src, ram, ("tempfile", "libc"))
