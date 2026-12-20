"""Generate a headless Cargo test target. No actual desktop IPC or provider access."""
from pathlib import Path

root = Path(__file__).resolve().parents[1] / "src-tauri"
out = root / "target/core"
out.mkdir(exist_ok=True, parents=True)
manifest = (root / "Cargo.toml").read_text()
manifest = manifest[:manifest.index("crate-type")] + 'path = "lib.rs"\n\n' + manifest[manifest.index("[dependencies]"):]
manifest = manifest.replace("[dependencies]", '[dependencies]\nhttp = "1"\nurl = "2"')
(out / "Cargo.toml").write_text("\n".join(line for line in manifest.splitlines()
    if not line.startswith(("tauri", "webkit", "whisper"))))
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
    if line.startswith('pub mod ') or line == 'mod selftest;':
        name = line.split()[-1][:-1]
        if name in ('voice', 'updater', 'remote'):
            continue
        path = name+'.rs' if (root / 'src' / (name+'.rs')).exists() else name+'/mod.rs'
        code += f'#[path="../../src/{path}"] pub mod {name};\n'
# Compile the production handler bodies against a borrowed state wrapper.
# Deliberately exclude the desktop attribute macros and native event loop.
source = (root / "src/commands.rs").read_text()
code += """
mod orchestration_commands {
 use crate::{AppHandle, projects, chats, store::Thread, state::Shared};
 use serde::Deserialize;
 use serde_json::json;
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
