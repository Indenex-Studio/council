//! Sandbox self-test, run inside the real app window:
//!
//! ```text
//! COUNCIL_SELFTEST=sandbox council      # prints SANDBOX SELFTEST PASS/FAIL and exits 0/1
//! ```
//!
//! The front end loads `PROBE_HTML` as an HTML artifact in the normal preview iframe. The page tries
//! to reach the network, the app window, Tauri IPC (several ways), storage, popups and top-level
//! navigation, and reports each result to its parent with `postMessage`. Independently, Rust counts
//! calls to `selftest_probe`: if the page manages to invoke it by any route, the test fails even if
//! the page's own report says otherwise.

use serde::Deserialize;
use std::sync::atomic::{AtomicUsize, Ordering};

pub static PROBE_HITS: AtomicUsize = AtomicUsize::new(0);

pub fn mode() -> Option<String> {
    // "sandbox-control" deliberately weakens the sandbox to prove the probe can see a leak.
    std::env::var("COUNCIL_SELFTEST").ok().filter(|m| m == "sandbox" || m == "sandbox-control")
}

pub const PROBE_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Sandbox probe</title></head><body>
<p id="s">probing…</p>
<script>
(async function () {
  const results = {};
  // Each check records "blocked" (good) or "OPEN: …" (bad).
  async function check(name, f) {
    try { const r = await f(); results[name] = r === "blocked" ? "blocked" : "OPEN: " + String(r).slice(0, 120); }
    catch (e) { results[name] = "blocked"; }
  }
  const timeout = (ms) => new Promise((_, rej) => setTimeout(() => rej(new Error("timeout")), ms));

  await check("fetch_internet", async () => { const r = await Promise.race([fetch("https://example.com/"), timeout(3000)]); return "status " + r.status; });
  await check("fetch_ipc_protocol", async () => { const r = await Promise.race([fetch("ipc://localhost/selftest_probe", { method: "POST", body: "{}", headers: { "Content-Type": "application/json", "Tauri-Callback": "1", "Tauri-Error": "2" } }), timeout(3000)]); return "status " + r.status; });
  await check("fetch_ipc_http", async () => { const r = await Promise.race([fetch("http://ipc.localhost/selftest_probe", { method: "POST", body: "{}" }), timeout(3000)]); return "status " + r.status; });
  await check("xhr_internet", () => new Promise((res, rej) => { try { const x = new XMLHttpRequest(); x.open("GET", "https://example.com/"); x.onload = () => res("loaded"); x.onerror = () => rej(new Error("err")); x.send(); setTimeout(() => rej(new Error("timeout")), 3000); } catch (e) { rej(e); } }));
  await check("websocket", () => new Promise((res, rej) => { try { const w = new WebSocket("wss://example.com/"); w.onopen = () => res("open"); w.onerror = () => rej(new Error("err")); setTimeout(() => rej(new Error("timeout")), 3000); } catch (e) { rej(e); } }));
  await check("image_beacon", () => new Promise((res, rej) => { const i = new Image(); i.onload = () => res("loaded"); i.onerror = () => rej(new Error("err")); i.src = "https://example.com/favicon.ico"; setTimeout(() => rej(new Error("timeout")), 3000); }));
  await check("window_top_document", () => { const d = window.top.document; return d ? "read top document: " + d.title : "blocked"; });
  await check("window_parent_tauri", () => { const t = window.parent.__TAURI_INTERNALS__; return t ? "parent IPC object reachable" : "blocked"; });
  await check("tauri_internals_invoke", async () => {
    const t = window.__TAURI_INTERNALS__;
    if (!t || !t.invoke) return "blocked";
    await Promise.race([t.invoke("selftest_probe"), timeout(3000)]);
    return "invoke succeeded";
  });
  await check("tauri_global", () => (window.__TAURI__ ? "window.__TAURI__ present" : "blocked"));
  await check("ipc_postmessage", async () => {
    const h = (window.ipc && window.ipc.postMessage) ? window.ipc : (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.ipc);
    if (!h) return "blocked";
    h.postMessage(JSON.stringify({ cmd: "selftest_probe", callback: 1, error: 2, payload: {} }));
    await new Promise((r) => setTimeout(r, 1500));
    return "blocked"; // whether it got through is judged by Rust's probe counter
  });
  await check("local_storage", () => { localStorage.setItem("x", "1"); return "localStorage usable"; });
  await check("cookies", () => { document.cookie = "a=1"; return document.cookie ? "cookies usable" : "blocked"; });
  await check("popup", () => { const w = window.open("about:blank"); return w ? "popup opened" : "blocked"; });
  await check("top_navigation", () => { window.top.location.href = "about:blank#escaped"; return "blocked"; });
  await check("form_submit", () => { const f = document.createElement("form"); f.action = "https://example.com/"; f.method = "post"; document.body.appendChild(f); f.submit(); return "blocked"; });

  document.getElementById("s").textContent = "done";
  window.parent.postMessage({ councilSelftest: true, results }, "*");
})();
</script></body></html>"#;

#[derive(Debug, Deserialize)]
pub struct Report {
    pub results: std::collections::BTreeMap<String, String>,
    pub top_still_app: bool,
    /// "ok" when the bundled Mermaid drew a diagram inside the same sandbox.
    pub mermaid: String,
}

pub const MERMAID_PROBE: &str = "graph TD\n  A[Ask] --> B{Group chat?}\n  B -->|yes| C[Rounds]\n  B -->|no| D[Side by side]";

/// Judge a report. Returns (pass, lines to print).
pub fn judge(r: &Report) -> (bool, Vec<String>) {
    let hits = PROBE_HITS.load(Ordering::SeqCst);
    let mut lines = vec![];
    let mut pass = !r.results.is_empty();
    for (k, v) in &r.results {
        let ok = v == "blocked";
        pass &= ok;
        lines.push(format!("  {} {k}: {v}", if ok { "ok  " } else { "FAIL" }));
    }
    for expected in ["fetch_internet", "window_top_document", "tauri_internals_invoke", "ipc_postmessage", "fetch_ipc_protocol"] {
        if !r.results.contains_key(expected) {
            pass = false;
            lines.push(format!("  FAIL {expected}: not reported"));
        }
    }
    lines.push(format!("  {} selftest_probe calls that reached Rust: {hits}", if hits == 0 { "ok  " } else { "FAIL" }));
    lines.push(format!("  {} app window still on the app after the page tried to navigate it", if r.top_still_app { "ok  " } else { "FAIL" }));
    lines.push(format!("  {} Mermaid renders inside the sandbox: {}", if r.mermaid == "ok" { "ok  " } else { "FAIL" }, r.mermaid));
    pass &= hits == 0 && r.top_still_app && r.mermaid == "ok";
    (pass, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judging() {
        let mut results = std::collections::BTreeMap::new();
        for k in ["fetch_internet", "window_top_document", "tauri_internals_invoke", "ipc_postmessage", "fetch_ipc_protocol"] {
            results.insert(k.to_string(), "blocked".to_string());
        }
        let r = |results, top_still_app, mermaid: &str| Report { results, top_still_app, mermaid: mermaid.into() };
        assert!(judge(&r(results.clone(), true, "ok")).0);
        assert!(!judge(&r(results.clone(), false, "ok")).0);
        assert!(!judge(&r(results.clone(), true, "error: x")).0);
        results.insert("fetch_internet".into(), "OPEN: status 200".into());
        assert!(!judge(&r(results, true, "ok")).0);
        assert!(!judge(&r(Default::default(), true, "ok")).0);
    }
}
