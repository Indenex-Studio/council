"""Generate an inert T234 source delta in memory. No checkout, transport or app."""
import difflib
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from run import HERE, before, build_and_run, expand, source

BASE = "3055e62015bcd7686d7fac1fcbf95819ca726515"
LOCAL = "e269281ddc8f27a82ed7a6ae7bf58c1e4eb7628f"
COMMON = "7c9a3479147d88c45d78f40d99be3422bbfe44b5"


def part(s, a, b):
    return before(s[s.index(a):], b)


def once(s, a, b):
    if s.count(a) != 1:
        raise ValueError(a)
    return s.replace(a, b)


def host():
    projects = source(BASE, "store/projects")
    dispatch = source(BASE, "orchestration/dispatch")
    # Keep the same queries, using a borrowed connection instead of locking Store.
    methods = (part(projects, "    pub fn thread(&self,", "    // Caller holds")
               + part(projects, "    pub fn items(&self,", "    /// Latest items"))
    checkpoint = part(projects, "        let project = tx.query_row(&format!(\"SELECT {PROJECT_COLS}", "        tx.commit()")
    checkpoint = checkpoint.replace("super::signoff", "crate::store::signoff")
    policy = (part(dispatch, "pub fn facts(", "use crate::")
              + part(dispatch, "pub fn review_mode(", "// A detached")
              + dispatch[dispatch.index("pub fn critical("):])
    policy = policy.replace("&Store", "&View<'_>").replace("routing::layers(store,", "review_layers(store.conn(),")
    policy = once(policy, "head: &str) -> Result<()>", "head: &str) -> Result<Vec<(String, Mode)>>")
    policy = once(policy, "let mut passes = 0;", "let mut passes = Vec::new();")
    policy = once(policy, "passes += 1;", "passes.push((item.id, mode(store, &r)?));")
    policy = once(policy, "passes >= 2", "passes.len() >= 2")
    policy = once(policy, "independent passing reviews\");\n    Ok(())", "independent passing reviews\");\n    Ok(passes)")
    remote = source(LOCAL, "github/auto_merge")
    return expand((HERE / "t234_host.rs").read_text(), {
        "methods": methods, "checkpoint": checkpoint, "policy": policy,
        "checks": part(remote, "pub(crate) struct Target", "async fn run"),
    })


def delta():
    base = lambda name: source(BASE, name)
    local = lambda name: source(LOCAL, name)
    assert base("backup") == source(COMMON, "backup")
    startup = lambda s: part(s, "pub fn run() {", "    devices::set(")
    assert startup(base("lib")) == startup(source(COMMON, "lib"))
    # Keep T234 handlers, publication and recovery. Never import T198's supervisor,
    # submission code, client commands, ticket refresh or older schema sequence.
    schema = once(base("store/schema"), "pub fn migrate(conn: &Connection)", """// Install the local extension only after T234 has seen the original layout.
pub(crate) fn migrate_with_enrollment(conn: &Connection) -> Result<()> {
    migrate(conn)?;
    let tx = conn.unchecked_transaction()?;
    super::auto_merge::ensure_schema(&tx)?;
    if !has_column(&tx, "auto_merge_draft", "proof")? {
        // Legacy NULL proof is permanently ineligible. Preserve attempt history.
        tx.execute_batch("ALTER TABLE auto_merge_draft ADD COLUMN proof TEXT;")?;
    }
    tx.commit()?;
    Ok(())
}

pub fn migrate(conn: &Connection)""")
    authority = before(local("store/auto_merge"), "pub(crate) struct Draft").rstrip() + "\n"
    authority = once(authority, "super::schema::migrate(", "super::schema::migrate_with_enrollment(")
    store = once(base("store/mod"), "mod chats;", "pub(crate) mod auto_merge;\nmod proof;\nmod chats;")
    store = once(store, "schema::migrate(&conn)?;", "schema::migrate_with_enrollment(&conn)?;")
    snap = lambda s: part(s, "    pub fn snapshot_to(", "    fn init(")
    store = once(store, snap(store), snap(local("store/mod")))
    return {
        "backup": once(local("backup"), "auto_merge_draft VALUES", "auto_merge_draft(worker,epoch,url,sha,review,signoff,attempted) VALUES"),
        "backup/restore": local("backup/restore"),
        "lib": once(base("lib"), startup(base("lib")), startup(local("lib"))),
        "store/mod": store,
        "store/schema": schema,
        "store/auto_merge": authority,
        "store/proof": before(local("github/enrollment_proof"), "\n#[cfg(test)]"),
        "store/projects": base("store/projects") + "\npub(crate) mod enrollment;\n",
        "store/projects/enrollment": host(),
        "orchestration/mod": base("orchestration/mod") + """
pub(crate) fn review_layers(c: &rusqlite::Connection, provider: &str, project: Option<&str>,
    agent: Option<&str>, replacement: Option<&Value>) -> Result<Vec<Value>> {
    routing::layers_on(c, provider, project, agent, replacement)
}
""",
    }


ADDED = {"backup/restore", "store/auto_merge", "store/proof", "store/projects/enrollment"}


def verify_delta(files, ram):
    # Apply only to a private RAM tree of exact base files. Compare every
    # resulting byte with the overlay used for the Rust harness.
    with tempfile.TemporaryDirectory(dir=ram, prefix=".t234-") as work:
        root = Path(work) / "src-tauri/src"
        for name in files.keys() - ADDED:
            path = root / (name + ".rs")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source(BASE, name))
        subprocess.run(["git", "apply", "--whitespace=error", "-"], cwd=work,
                       input="".join(patch(files)), text=True, check=True, timeout=5)
        for name, content in files.items():
            if (root / (name + ".rs")).read_text() != content:
                raise ValueError(name)
    print(f"Verified {len(files)} delta paths in RAM", flush=True)


def patch(files):
    for name, content in files.items():
        path = f"src-tauri/src/{name}.rs"
        old = "" if name in ADDED else source(BASE, name)
        yield from difflib.unified_diff(old.splitlines(True), content.splitlines(True),
                                      "/dev/null" if name in ADDED else "a/" + path, "b/" + path)


def assemble(files):
    adapter = part((HERE / "fixtures.rs").read_text(), "mod backends {", "mod tickets {")
    adapter = once(adapter, "    mod projects {", """    pub mod auto_merge { // PIN: authority
    }
    pub mod proof { // PIN: proof
    }
    pub mod projects {
        pub mod enrollment { // PIN: host
        }""")
    orch = files["orchestration/mod"]
    backend = source(BASE, "backends/mod")
    routing = source(BASE, "orchestration/routing")
    module = lambda s: before(s, "\n#[cfg(test)]\nmod tests")
    return expand(adapter + (HERE / "t234_tests.rs").read_text(), {
        "schema": module(files["store/schema"]),
        "projects": module(files["store/projects"]).replace("//!", "//"),
        "signoff": module(source(BASE, "store/signoff")),
        "authority": files["store/auto_merge"], "proof": files["store/proof"],
        "host": files["store/projects/enrollment"],
        "orchestration": part(orch, "pub fn init(", "pub fn save(") + orch[orch.index("pub(crate) fn review_layers("):],
        "parse": part(backend, "    pub fn parse(s: &str)", "    /// Environment variable"),
        "layers": part(routing, "pub(super) fn layers_on(", "fn evidence("),
        "planner": module(source(BASE, "orchestration/planner")),
        "install": files["backup/restore"],
        "response": part(source(LOCAL, "github/auto_merge"), "    const T: Target", "    async fn read_only").replace("fn fixture()", "fn fixture_response()"),
        "snapshot": part(files["store/mod"], "    pub fn snapshot_to(", "    fn init("),
    })


if __name__ == "__main__":
    files = delta()
    if sys.argv[1:] == ["--patch"]:
        sys.stdout.writelines(patch(files))
    elif len(sys.argv) == 1:
        ram = Path("/dev/shm")
        fs, opts = subprocess.check_output(["findmnt", "-n", "-o", "FSTYPE,OPTIONS",
                                             "--target", str(ram)], text=True, timeout=5).split()
        if fs != "tmpfs" or {"noexec", "ro"} & set(opts.split(",")):
            raise SystemExit("Writable executable tmpfs required")
        print(f"T234 {BASE}\nT198 {LOCAL}", flush=True)
        verify_delta(files, ram)
        build_and_run(assemble(files), ram, ("tempfile", "libc"))
    else:
        raise SystemExit("usage: t234.py [--patch]")
