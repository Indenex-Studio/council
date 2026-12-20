"""Generate a headless Cargo test target. No actual desktop IPC or provider access."""
from pathlib import Path
import re
import subprocess
import sys

root = Path(__file__).resolve().parents[1] / "src-tauri"

# Keep the approved source commit and its exact Git blob together. A later
# integration commit can still contain an older copy of either contract.
QUEUE_CONTRACTS = {
    # T276 adds tombstones and orphan repair to T222 696d8398.
    "work_queue.rs": ("T276", "8fdde6e190ca473212d2bdad7d5bc819dd0d1adf",
                      "7ea465408bc376ed79a6ea8a46d01363fab4fda9"),
    "handoff.rs": ("T224", "242a0ddf38694bd2a9c68400a8a1ec33345ffa1c",
                   "129f8903577322b4540e5409c5c76438a35e8543"),
}


def check_queue_contracts(revision=None):
    def git(*args, data=None):
        return subprocess.check_output(["git", *args], cwd=root, input=data)

    # Resolve once to avoid combining files from different revisions.
    commit = git("rev-parse", "--verify", "--end-of-options",
                 f"{revision}^{{commit}}").decode().strip() if revision else None

    def read(name):
        if commit:
            return git("cat-file", "blob", f"{commit}:src-tauri/src/optimization/{name}")
        return (root / "src/optimization" / name).read_bytes()

    errors = []
    for name, (task, pin, expected) in QUEUE_CONTRACTS.items():
        actual = git("hash-object", "--stdin", data=read(name)).decode().strip()
        if actual != expected:
            errors.append(f"{task} {name} has blob {actual}, expected {expected} from {pin}")

    # Also catch the older host that used a full queue scan with newer modules.
    source = re.sub(r"//[^\n]*", "", read("admission.rs").decode())
    calls = set(re.findall(r"\bqueue::(\w+)\s*\(", source))
    missing = {"lookup", "claim_candidate_in", "begin_launch_candidate"} - calls
    unbounded = calls & {"claim_next", "claim_next_in", "begin_launch", "entries", "inspect"}
    if missing or unbounded:
        errors.append(f"admission.rs missing {sorted(missing)}, full scans {sorted(unbounded)}")
    if errors:
        raise SystemExit("\n".join([f"Rejected queue contracts at {commit or 'working tree'}", *errors]))
    return commit


if sys.argv[1:2] == ["--check-queue-contracts"]:
    if len(sys.argv) > 3:
        raise SystemExit("Usage: orchestration-offline.py --check-queue-contracts [revision]")
    checked = check_queue_contracts(sys.argv[2] if len(sys.argv) == 3 else None)
    print(f"Queue contracts and targeted admission verified at {checked or 'working tree'}")
    for task, pin, blob in QUEUE_CONTRACTS.values():
        print(f"{task} {pin}  blob {blob}")
    raise SystemExit(0)

check_queue_contracts()
out = root / "target/core"
out.mkdir(exist_ok=True, parents=True)
manifest = (root / "Cargo.toml").read_text()
manifest = manifest[:manifest.index("crate-type")] + 'path = "lib.rs"\n\n' + manifest[manifest.index("[dependencies]"):]
manifest = manifest.replace("[dependencies]", '[dependencies]\nhttp = "1"\nurl = "2"')
(out / "Cargo.toml").write_text("\n".join(line for line in manifest.splitlines()
    if not line.startswith(("tauri", "webkit", "whisper", "gtk"))))
(out / "Cargo.lock").write_bytes((root / "Cargo.lock").read_bytes())
code = """extern crate self as tauri;
pub use http;
pub use url::Url;
pub struct AppHandle;
pub trait Emitter { fn emit(&self, _: &str, _: serde_json::Value) {} }
impl Emitter for AppHandle {}
pub mod remote {pub fn publish(_: &str, _: &serde_json::Value){}}
pub mod async_runtime {
 pub use tokio::{spawn,task::spawn_blocking};
 pub fn block_on<F: std::future::Future>(f:F)->F::Output {tokio::runtime::Handle::current().block_on(f)}
}
"""
for line in (root / 'src/lib.rs').read_text().splitlines():
    if line.startswith('pub mod ') or line in ('mod selftest;', 'mod outgoing;'):
        name = line.split()[-1][:-1]
        if name in ('voice', 'updater', 'remote'):
            continue
        path = name+'.rs' if (root / 'src' / (name+'.rs')).exists() else name+'/mod.rs'
        code += f'#[path="../../src/{path}"] pub mod {name};\n'
# Backup tests call the start-up settings loader in the crate root.
lib = (root / 'src/lib.rs').read_text()
start = lib.index("\nfn startup_settings(") + 1
code += lib[start:lib.index("\n}", start) + 2] + "\n"
# Compile the production handler bodies against a borrowed state wrapper.
# Deliberately exclude the desktop attribute macros and native event loop.
source = (root / "src/commands.rs").read_text()
code += """
mod orchestration_commands {
 #[cfg(test)] mod t197_followup { include!("../../src/orchestration/handler_tests.rs"); }
 use crate::{AppHandle, projects, chats, store::Thread, state::Shared};
 use serde::Deserialize;
 #[allow(unused_imports)] use serde_json::json;
 type R<T> = Result<T, String>;
 pub struct State<'a,T>(&'a T);
 impl<'a,T> State<'a,T>{fn inner(&self)->&'a T {self.0}}
 impl<T> std::ops::Deref for State<'_,T>{type Target=T;fn deref(&self)->&T{self.0}}
"""
for marker in ("fn err(", "pub struct NewThreadReq {", "pub async fn thread_create(",
               "pub async fn thread_switch(", "pub fn orchestration_get(", "pub fn orchestration_subscription(",
               "pub fn orchestration_set(", "pub fn orchestration_preview("):
    start = source.index("\n" + marker) + 1
    if marker.startswith("pub struct"):
        code += "#[derive(Deserialize)]\n"
    code += source[start:source.index("\n}", start)+2] + "\n"
code += """
 #[tokio::test]
 async fn subscription_destination_roundtrip() {
    let store=crate::store::Store::in_memory().unwrap();
    let mut config=crate::store::ProjectInput{name:"Offline".into(),short:"of".into(),github_repo:Some("fake/repo".into()),..Default::default()};
    config.worker_tools.cloud_default=true;
    let project=store.create_project(&config).unwrap();
    let a=store.add_account(crate::backends::BackendKind::Codex,"fake",None).unwrap();
    let paths=crate::paths::Paths::under(std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test"));
    let state=std::sync::Arc::new(crate::state::AppState::new(paths,store,Default::default()));
    crate::orchestration::events::catalog(&state.store,&a.id,&json!({"data":[{"model":"fixture","hidden":false,"inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"medium"}]}],"nextCursor":null})).unwrap();
    let mut input=json!({"scope":"project","project_id":project.id,"provider":"codex","account_id":a.id,"policy":{"model":"fixture"}});
    let read=|v:&serde_json::Value|orchestration_get(State(&state),v.clone()).unwrap();
    let preview=|v:&serde_json::Value|orchestration_preview(State(&state),v.clone()).unwrap();
    let mut proof=json!({"action":"confirm","account_id":a.id,"provider":"codex","model":"fixture","transport":"cloud","subscription_only":true,"expires_at_ms":crate::store::now_ms()+60000});
    assert_eq!(read(&input)["models"][0]["can_confirm"],true);
    assert_eq!(preview(&input)["status"],"blocked");
    orchestration_subscription(State(&state),proof.clone()).unwrap();
    assert_eq!(read(&input)["models"][0]["billing_source"],"owner");
    assert_eq!(preview(&input)["effort_source"],"provider_managed");
    assert!(preview(&input)["effort"].is_null());
    input["cloud"]=json!(false);
    assert_eq!(preview(&input)["status"],"blocked");
    proof["transport"]=json!("local");
    orchestration_subscription(State(&state),proof.clone()).unwrap();
    assert_eq!(preview(&input)["effort"],"medium");
    input["cloud"]=json!(true);
    input["task"]=json!({"visual":true});
    assert_eq!(read(&input)["models"][0]["transport"],"local");
    input["task"]=json!({});
    input["policy"]["effort"]=json!("medium");
    assert_eq!(preview(&input)["status"],"blocked");
    let mut req=json!({"project_id":project.id,"title":"held","task":"no launch","model":"fixture","cloud":true,"effort":"medium","account_id":a.id,"profile":"edit_in_worktree"});
    assert!(thread_create(State(&state),AppHandle,serde_json::from_value(req.clone()).unwrap()).await.unwrap_err().contains("effort"));
    req.as_object_mut().unwrap().remove("effort");
    input["policy"]=json!({"effort":"medium","pinned":true});
    orchestration_set(State(&state),input.clone()).unwrap();
    input["policy"]=json!({"model":"fixture"});
    assert_eq!(read(&input)["inherited_effort"],true);
    assert_eq!(preview(&input)["status"],"blocked");
    assert!(thread_create(State(&state),AppHandle,serde_json::from_value(req).unwrap()).await.unwrap_err().contains("effort"));
    assert!(state.store.threads(Some(&project.id)).unwrap().is_empty());
    proof["action"]=json!("revoke");
    orchestration_subscription(State(&state),proof).unwrap();
    input["cloud"]=json!(false);
    assert_eq!(read(&input)["models"][0]["available"],false);
    input["cloud"]=json!(true);
    assert_eq!(read(&input)["models"][0]["available"],true);
    state.store.conn().execute("UPDATE orchestration_subscription SET expires=1",[]).unwrap();
    assert_eq!(read(&input)["models"][0]["available"],false);
 }
 #[tokio::test]
 async fn command_roundtrip() {
    let store=crate::store::Store::in_memory().unwrap();
    let project=store.create_project(&crate::store::ProjectInput{name:"Offline".into(),short:"of".into(),..Default::default()}).unwrap();
    let a=store.add_account(crate::backends::BackendKind::Codex,"fake",None).unwrap();
    let paths=crate::paths::Paths::under(std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test"));
    let state=std::sync::Arc::new(crate::state::AppState::new(paths,store,Default::default()));
    let envelope=json!({"input":{"scope":"project","project_id":project.id,"provider":"codex",
        "policy":{"model":"unverified","pinned":true,"max_parallel":0}}});
    let input=envelope["input"].clone();
    assert!(orchestration_subscription(State(&state),json!({"action":"confirm"})).is_err());
    let set=orchestration_set(State(&state),input.clone()).unwrap();
    let get=orchestration_get(State(&state),input.clone()).unwrap();
    assert_eq!(get["policy"],set["policy"]);
    assert_eq!(orchestration_preview(State(&state),input).unwrap()["status"],"blocked");
    let req=serde_json::from_value(json!({"project_id":project.id,"title":"held","task":"no launch",
       "account_id":a.id,"profile":"read_only","orchestration_task":{"files":[]}})).unwrap();
    assert!(thread_create(State(&state),AppHandle,req).await.unwrap_err().contains("Routing blocked"));
    let t=state.store.create_thread(&project.id,"task","no launch","codex",&a.id,None,"read_only","user").unwrap();
    assert!(thread_switch(State(&state),AppHandle,t.id,a.id,None).await.unwrap_err().contains("Routing blocked"));
 }
}
"""
(out / 'lib.rs').write_text(code)
if not (out / 'tests').exists():
    (out / 'tests').symlink_to('../../tests')
# Tests read recorded CLI output from CARGO_MANIFEST_DIR/../docs/samples, which is target/docs here.
if not (out.parent / 'docs').exists():
    (out.parent / 'docs').symlink_to('../../docs')
