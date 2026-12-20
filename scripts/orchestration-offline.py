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
(out / 'lib.rs').write_text(code)
if not (out / 'tests').exists():
    (out / 'tests').symlink_to('../../tests')
