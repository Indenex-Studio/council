//! `council-artifact://localhost/<token>/…`: serves one artifact version to the sandboxed preview.
//!
//! * Each URL carries a random token mapped to exactly one (artifact, version); nothing else can be
//!   fetched through it, and there are no paths into the file system.
//! * Every response carries a CSP with no network access at all, plus `sandbox allow-scripts`, so the
//!   document is sandboxed even if something loads it outside the iframe.
//! * The iframe that shows it has `sandbox="allow-scripts"` (no same-origin, top navigation, popups or
//!   forms), so it gets an opaque origin: no access to the app, its storage, or Tauri IPC.

use std::collections::HashMap;
use std::sync::Mutex;
use tauri::http::{header, Response, StatusCode};

pub const SCHEME: &str = "council-artifact";
pub const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-src 'none'; worker-src 'none'";

/// Mermaid, bundled at build time and inlined into the page (the sandbox can't load scripts).
const MERMAID_JS: &str = include_str!("../../../node_modules/mermaid/dist/mermaid.min.js");

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub artifact_id: String,
    pub version: i64,
    pub kind: String,
}

/// Token → target. Bounded so it can't grow forever.
#[derive(Default)]
pub struct Tokens(Mutex<HashMap<String, (Target, u64)>>);

const MAX_TOKENS: usize = 500;

impl Tokens {
    pub fn issue(&self, t: Target) -> String {
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((tok, _)) = m.iter().find(|(_, (x, _))| *x == t) {
            return tok.clone();
        }
        if m.len() >= MAX_TOKENS {
            if let Some(oldest) = m.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) {
                m.remove(&oldest);
            }
        }
        let tok = uuid::Uuid::new_v4().simple().to_string();
        let seq = m.values().map(|(_, at)| *at).max().unwrap_or(0) + 1;
        m.insert(tok.clone(), (t, seq));
        tok
    }

    pub fn resolve(&self, token: &str) -> Option<Target> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).get(token).map(|(t, _)| t.clone())
    }
}

pub fn url_for(token: &str, kind: &str) -> String {
    let file = if kind == "svg" { "image.svg" } else { "index.html" };
    format!("{SCHEME}://localhost/{token}/{file}")
}

/// Token from a request path like `/<token>/index.html`.
pub fn token_from_path(path: &str) -> Option<&str> {
    let mut parts = path.trim_start_matches('/').split('/');
    let tok = parts.next()?;
    let file = parts.next()?;
    if parts.next().is_some() || !matches!(file, "index.html" | "image.svg") {
        return None;
    }
    (tok.len() == 32 && tok.chars().all(|c| c.is_ascii_hexdigit())).then_some(tok)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The page body for a version's content.
pub fn page(kind: &str, content: &str) -> (Vec<u8>, &'static str) {
    match kind {
        "svg" => (content.as_bytes().to_vec(), "image/svg+xml"),
        "mermaid" => {
            // The source goes in as text; Mermaid's strict mode keeps diagram labels from becoming HTML.
            let body = format!(
                "<!doctype html><html><head><meta charset=\"utf-8\"><style>body{{margin:0;padding:16px;font-family:system-ui,sans-serif;background:#fff}} .err{{color:#b00;white-space:pre-wrap;font-family:monospace}}</style></head><body><pre class=\"mermaid\">{}</pre><script>{MERMAID_JS}</script><script>mermaid.initialize({{startOnLoad:false,securityLevel:'strict',theme:'default'}});mermaid.run({{querySelector:'.mermaid'}}).then(function(){{parent.postMessage({{councilMermaid:document.querySelector('.mermaid svg')?'ok':'no svg'}},'*');}}).catch(function(e){{var d=document.createElement('div');d.className='err';d.textContent='Mermaid could not draw this diagram: '+(e&&e.message||e);document.body.appendChild(d);parent.postMessage({{councilMermaid:'error: '+(e&&e.message||e)}},'*');}});</script></body></html>",
                escape_html(content)
            );
            (body.into_bytes(), "text/html; charset=utf-8")
        }
        _ => (content.as_bytes().to_vec(), "text/html; charset=utf-8"),
    }
}

pub fn respond(status: StatusCode, body: Vec<u8>, content_type: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header("Content-Security-Policy", format!("{CSP}; sandbox allow-scripts"))
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header("Cache-Control", "no-store")
        .header("Cross-Origin-Resource-Policy", "same-origin")
        .body(body)
        .expect("static response parts are valid")
}

pub fn not_found() -> Response<Vec<u8>> {
    respond(StatusCode::NOT_FOUND, b"Not found".to_vec(), "text/plain; charset=utf-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, v: i64) -> Target {
        Target { artifact_id: id.into(), version: v, kind: "html".into() }
    }

    #[test]
    fn tokens_map_to_one_version() {
        let toks = Tokens::default();
        let a = toks.issue(t("a", 1));
        let b = toks.issue(t("a", 2));
        assert_ne!(a, b);
        assert_eq!(toks.issue(t("a", 1)), a, "same target, same token");
        assert_eq!(toks.resolve(&a), Some(t("a", 1)));
        assert_eq!(toks.resolve("0123456789abcdef0123456789abcdef"), None);
        for i in 0..MAX_TOKENS + 10 {
            toks.issue(t("x", i as i64));
        }
        assert!(toks.0.lock().unwrap().len() <= MAX_TOKENS);
    }

    #[test]
    fn paths_are_strict() {
        let tok = "0123456789abcdef0123456789abcdef";
        assert_eq!(token_from_path(&format!("/{tok}/index.html")), Some(tok));
        assert_eq!(token_from_path(&format!("/{tok}/image.svg")), Some(tok));
        assert_eq!(token_from_path(&format!("/{tok}/../../etc/passwd")), None);
        assert_eq!(token_from_path(&format!("/{tok}/other.js")), None);
        assert_eq!(token_from_path("/short/index.html"), None);
        assert_eq!(token_from_path(&format!("/{tok}/index.html/x")), None);
    }

    #[test]
    fn every_response_has_the_sandbox_policy() {
        let r = respond(StatusCode::OK, b"<p>x</p>".to_vec(), "text/html");
        let csp = r.headers().get("Content-Security-Policy").unwrap().to_str().unwrap();
        assert!(csp.starts_with("default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:"));
        assert!(csp.contains("connect-src 'none'"));
        assert!(csp.ends_with("sandbox allow-scripts"));
        assert!(!csp.contains("allow-same-origin"));
        assert_eq!(r.headers().get("X-Content-Type-Options").unwrap(), "nosniff");
        assert!(not_found().headers().get("Content-Security-Policy").is_some());
    }

    #[test]
    fn mermaid_source_is_escaped_text() {
        let (body, ct) = page("mermaid", "graph TD; A-->B</pre><script>alert(1)</script>");
        let s = String::from_utf8(body).unwrap();
        assert!(ct.starts_with("text/html"));
        assert!(s.contains("A--&gt;B&lt;/pre&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(s.contains("securityLevel:'strict'"));
        assert_eq!(page("svg", "<svg/>").1, "image/svg+xml");
    }
}
