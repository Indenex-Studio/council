//! Council Remote: Council in the browser of the user's own phone or laptop.
//!
//! * Off until the user turns it on. Listens on 127.0.0.1 only. The user carries it to their devices
//!   themselves: `tailscale serve` (their tailnet), and/or a `cloudflared` tunnel on this computer to a
//!   hostname behind Cloudflare Access (for devices that can't run a VPN). Council never calls out.
//! * Every request but the pairing one needs a paired device's key (an HttpOnly, SameSite=Strict
//!   cookie); only a hash of each key is stored. A device pairs with a one-time code shown in Council
//!   on this computer (QR code), valid for 10 minutes.
//! * Changes need the `x-council` header, which a page on another site can't send without CORS.
//! * The Host header must be this computer's tailnet name or localhost, against DNS rebinding.
//! * A paired device runs the same commands as the window, minus the desktop-only ones
//!   (see scripts/gen-remote-dispatch.py), and gets the same events.

mod dispatch;
mod dispatch_util;
pub mod tailscale;
pub mod cloudflare;

use crate::state::Shared;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

pub use dispatch::REMOTE_COMMANDS;

const COOKIE: &str = "council_key";
const PAIR_TTL: Duration = Duration::from_secs(600);
/// Uploads (videos and models) can be large.
const MAX_BODY: usize = 520 * 1024 * 1024;

// ---- events -------------------------------------------------------------------------------------

fn hub() -> &'static broadcast::Sender<Arc<(String, Value)>> {
    static HUB: OnceLock<broadcast::Sender<Arc<(String, Value)>>> = OnceLock::new();
    HUB.get_or_init(|| broadcast::channel(1024).0)
}

/// Pass an event the window gets on to paired devices too (a no-op when none is listening).
pub fn publish(name: &str, payload: &Value) {
    let h = hub();
    if h.receiver_count() > 0 {
        let _ = h.send(Arc::new((name.to_string(), payload.clone())));
    }
}

// ---- keys and pairing ---------------------------------------------------------------------------

fn random_key() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

pub fn hash_key(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

struct Pairing {
    code_hash: String,
    expires: Instant,
    failures: u32,
}

fn pairing() -> &'static Mutex<Option<Pairing>> {
    static P: OnceLock<Mutex<Option<Pairing>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// A new one-time pairing code (replacing any earlier one).
pub fn new_pairing_code() -> (String, Instant) {
    let code = random_key();
    let expires = Instant::now() + PAIR_TTL;
    *pairing().lock().unwrap_or_else(|p| p.into_inner()) = Some(Pairing { code_hash: hash_key(&code), expires, failures: 0 });
    (code, expires)
}

/// Use up the pairing code if it matches. Twenty wrong tries cancel it.
fn take_pairing_code(code: &str) -> bool {
    let mut g = pairing().lock().unwrap_or_else(|p| p.into_inner());
    let Some(p) = g.as_mut() else { return false };
    if p.expires < Instant::now() {
        *g = None;
        return false;
    }
    if p.code_hash == hash_key(code) {
        *g = None;
        return true;
    }
    p.failures += 1;
    if p.failures >= 20 {
        *g = None;
    }
    false
}

/// Hosts a request may be addressed to: this computer's tailnet name, the public name the user gave
/// for their Cloudflare tunnel, or localhost on our port.
pub fn host_allowed(host: &str, port: u16, tailnet_name: Option<&str>, public_host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}") {
        return true;
    }
    let bare = host.strip_suffix(":443").unwrap_or(&host);
    if !public_host.is_empty() && bare == public_host.to_ascii_lowercase() {
        return true;
    }
    match tailnet_name {
        Some(n) => bare == n.trim_end_matches('.').to_ascii_lowercase(),
        None => bare.ends_with(".ts.net") && !bare.contains(':'),
    }
}

/// A request that came through Cloudflare (by its Host or Cloudflare's own headers) must have passed
/// Cloudflare Access, which adds its signed token. That catches a tunnel left open without Access;
/// the device key is still needed after it.
pub fn through_access(headers: &HeaderMap, host: &str, public_host: &str) -> bool {
    let bare = host.to_ascii_lowercase();
    let bare = bare.strip_suffix(":443").unwrap_or(&bare);
    let via_cloudflare = (!public_host.is_empty() && bare == public_host.to_ascii_lowercase()) || headers.contains_key("cf-ray") || headers.contains_key("cf-connecting-ip");
    !via_cloudflare || headers.get("cf-access-jwt-assertion").and_then(|v| v.to_str().ok()).is_some_and(|v| v.split('.').count() == 3)
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).map(str::trim).find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
}

/// A short name for a device from its browser's user agent.
pub fn device_name(ua: &str) -> String {
    let os = [("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", "Android"), ("Mac OS X", "Mac"), ("Windows", "Windows"), ("CrOS", "Chromebook"), ("Linux", "Linux")]
        .iter()
        .find(|(k, _)| ua.contains(k))
        .map(|(_, v)| *v)
        .unwrap_or("Device");
    let browser = [("Firefox/", "Firefox"), ("Edg/", "Edge"), ("CriOS/", "Chrome"), ("Chrome/", "Chrome"), ("Safari/", "Safari")].iter().find(|(k, _)| ua.contains(k)).map(|(_, v)| *v);
    match browser {
        Some(b) => format!("{os} · {b}"),
        None => os.to_string(),
    }
}

// ---- server -------------------------------------------------------------------------------------

#[derive(Clone)]
struct Ctx {
    app: AppHandle,
    st: Shared,
    port: u16,
}

struct Running {
    port: u16,
    stop: CancellationToken,
}

fn running() -> &'static Mutex<Option<Running>> {
    static R: OnceLock<Mutex<Option<Running>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

fn last_error() -> &'static Mutex<Option<String>> {
    static E: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(None))
}

/// Start, restart or stop the server to match the settings.
pub fn apply(app: &AppHandle, st: &Shared) {
    let s = st.settings();
    let mut r = running().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(cur) = r.as_ref() {
        if s.remote_enabled && cur.port == s.remote_port {
            return;
        }
        cur.stop.cancel();
        *r = None;
    }
    *last_error().lock().unwrap_or_else(|p| p.into_inner()) = None;
    if !s.remote_enabled {
        return;
    }
    let stop = CancellationToken::new();
    *r = Some(Running { port: s.remote_port, stop: stop.clone() });
    let ctx = Ctx { app: app.clone(), st: st.clone(), port: s.remote_port };
    tauri::async_runtime::spawn(async move {
        // Learn the tailnet name for the Host check.
        let _ = tailscale::refresh(&ctx.st).await;
        if let Err(e) = serve(ctx, stop).await {
            eprintln!("council: Council Remote stopped: {e}");
            *last_error().lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string());
            let mut r = running().lock().unwrap_or_else(|p| p.into_inner());
            *r = None;
        }
    });
}

pub fn listening() -> Option<u16> {
    running().lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|r| r.port)
}

pub fn error() -> Option<String> {
    last_error().lock().unwrap_or_else(|p| p.into_inner()).clone()
}

async fn serve(ctx: Ctx, stop: CancellationToken) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", ctx.port)).await.map_err(|e| anyhow::anyhow!("can't listen on 127.0.0.1:{}: {e}", ctx.port))?;
    axum::serve(listener, router(ctx)).with_graceful_shutdown(async move { stop.cancelled().await }).await?;
    Ok(())
}

fn router(ctx: Ctx) -> Router {
    let api = Router::new()
        .route("/api/invoke/{cmd}", post(invoke))
        .route("/api/events", get(events))
        .route("/api/visual/{id}", get(visual))
        .route("/api/upload/visual", post(upload_visual))
        .route("/api/upload/voice", post(upload_voice))
        .route("/api/whoami", get(whoami))
        .route("/artifact/{*path}", get(artifact))
        .route_layer(middleware::from_fn_with_state(ctx.clone(), require_device));
    Router::new()
        .merge(api)
        .route("/api/pair", post(pair))
        .route("/pair", get(pair_page))
        .route("/pair.js", get(pair_script))
        .fallback(get(asset))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(ctx.clone(), guard))
        .with_state(ctx)
}

/// Every request: the Host check, the header that proves a same-site page sent a change, and
/// the response headers.
async fn guard(State(ctx): State<Ctx>, req: Request<Body>, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let public_host = ctx.st.settings().remote_public_host;
    if !host_allowed(host, ctx.port, tailscale::dns_name().as_deref(), &public_host) {
        return (StatusCode::MISDIRECTED_REQUEST, "Unknown host").into_response();
    }
    if !through_access(req.headers(), host, &public_host) {
        return (StatusCode::FORBIDDEN, "This came through Cloudflare without Cloudflare Access. Put an Access application in front of this hostname first.").into_response();
    }
    if req.method() != Method::GET && req.method() != Method::HEAD && req.headers().get("x-council").is_none() {
        return (StatusCode::FORBIDDEN, "Missing x-council header").into_response();
    }
    let is_artifact = req.uri().path().starts_with("/artifact/");
    let is_api = req.uri().path().starts_with("/api/");
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert("Referrer-Policy", HeaderValue::from_static("no-referrer"));
    h.insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
    if is_api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    // Artifacts keep their own sandbox policy (artifacts::protocol).
    if !is_artifact {
        // The window's policy, with this origin in place of the custom schemes.
        h.insert(
            "Content-Security-Policy",
            HeaderValue::from_static("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; frame-src 'self'; media-src 'self' blob:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; worker-src 'self'; manifest-src 'self'"),
        );
    }
    res
}

async fn require_device(State(ctx): State<Ctx>, req: Request<Body>, next: Next) -> Response {
    let ok = cookie_value(req.headers(), COOKIE).map(hash_key).and_then(|h| ctx.st.store.device_by_key(&h).ok().flatten()).is_some();
    if !ok {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "not_paired"}))).into_response();
    }
    next.run(req).await
}

fn device_of(ctx: &Ctx, headers: &HeaderMap) -> Option<crate::store::Device> {
    cookie_value(headers, COOKIE).map(hash_key).and_then(|h| ctx.st.store.device_by_key(&h).ok().flatten())
}

#[derive(Deserialize)]
struct PairReq {
    code: String,
    name: Option<String>,
}

async fn pair(State(ctx): State<Ctx>, headers: HeaderMap, Json(req): Json<PairReq>) -> Response {
    if !take_pairing_code(req.code.trim()) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "That pairing link has expired or was already used. Make a new one in Council on your computer: Settings → Council Remote."}))).into_response();
    }
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = req.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| device_name(ua));
    let key = random_key();
    match ctx.st.store.add_device(&name, &hash_key(&key)) {
        Ok(d) => {
            crate::chats::emit_raw(&ctx.st, "remote-changed", json!({}));
            let cookie = format!("{COOKIE}={key}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=31536000");
            ([(header::SET_COOKIE, cookie)], Json(json!({"device": d}))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn whoami(State(ctx): State<Ctx>, headers: HeaderMap) -> Response {
    Json(json!({"device": device_of(&ctx, &headers)})).into_response()
}

async fn invoke(State(ctx): State<Ctx>, Path(cmd): Path<String>, body: Bytes) -> Response {
    let args: Value = if body.is_empty() { json!({}) } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": format!("bad arguments: {e}")}))).into_response(),
        }
    };
    match dispatch::call(&ctx.app, &cmd, args).await {
        Ok(v) => Json(json!({"ok": v})).into_response(),
        Err(e) => (StatusCode::OK, Json(json!({"error": e}))).into_response(),
    }
}

#[derive(Serialize)]
struct Wire<'a> {
    name: &'a str,
    payload: &'a Value,
}

async fn events(State(ctx): State<Ctx>, headers: HeaderMap) -> Response {
    let Some(device) = device_of(&ctx, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let rx = hub().subscribe();
    // Ends when the device is removed (checked at least every 30 s) or Council Remote stops.
    let stream = futures_util::stream::unfold((rx, ctx, device.id), |(mut rx, ctx, id)| async move {
        loop {
            if listening() != Some(ctx.port) || !ctx.st.store.devices().map(|d| d.iter().any(|d| d.id == id)).unwrap_or(false) {
                return None;
            }
            match tokio::time::timeout(Duration::from_secs(30), rx.recv()).await {
                Ok(Ok(ev)) => {
                    let data = serde_json::to_string(&Wire { name: &ev.0, payload: &ev.1 }).unwrap_or_default();
                    return Some((Ok::<_, std::convert::Infallible>(Event::default().data(data)), (rx, ctx, id)));
                }
                // Missed some: the page reloads what it shows.
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    return Some((Ok(Event::default().event("resync").data("{}")), (rx, ctx, id)));
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                Err(_) => continue,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))).into_response()
}

fn to_axum(r: tauri::http::Response<Vec<u8>>) -> Response {
    let (parts, body) = r.into_parts();
    let mut res = Response::new(Body::from(body));
    *res.status_mut() = parts.status;
    for (k, v) in parts.headers.iter() {
        if k.as_str().eq_ignore_ascii_case("access-control-allow-origin") {
            continue;
        }
        res.headers_mut().insert(k.clone(), v.clone());
    }
    res
}

async fn visual(State(ctx): State<Ctx>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(String::from);
    to_axum(crate::visuals::respond(&ctx.st, &format!("/{id}"), range.as_deref()))
}

async fn upload_visual(State(ctx): State<Ctx>, headers: HeaderMap, body: Bytes) -> Response {
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(crate::commands::urlencoding_decode).unwrap_or_default();
    match crate::visuals::add_bytes(&ctx.st, &h("x-project"), &body, &h("x-kind"), &h("x-caption"), &ctx.st.settings().user_name) {
        Ok(v) => {
            crate::chats::emit_raw(&ctx.st, "visual", json!({"visual": v}));
            Json(json!({"ok": v})).into_response()
        }
        Err(e) => Json(json!({"error": e.to_string()})).into_response(),
    }
}

/// Dictation from a paired device: 16 kHz mono f32 samples, transcribed on this computer.
async fn upload_voice(State(ctx): State<Ctx>, headers: HeaderMap, body: Bytes) -> Response {
    let hint = headers.get("x-hint").and_then(|v| v.to_str().ok()).map(crate::commands::urlencoding_decode).unwrap_or_default();
    let fast = headers.get("x-fast").is_some();
    let st = ctx.st.clone();
    match tauri::async_runtime::spawn_blocking(move || crate::voice::transcribe(&st, &body, &hint, fast)).await {
        Ok(Ok(t)) => Json(json!({"ok": t})).into_response(),
        Ok(Err(e)) => Json(json!({"error": e.to_string()})).into_response(),
        Err(e) => Json(json!({"error": e.to_string()})).into_response(),
    }
}

async fn artifact(State(ctx): State<Ctx>, Path(path): Path<String>) -> Response {
    to_axum(crate::serve_artifact(&ctx.st, &format!("/{path}")))
}

async fn asset(State(ctx): State<Ctx>, req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    let resolver = ctx.app.asset_resolver();
    let found = resolver.get(path.clone()).or_else(|| (!path.contains('.')).then(|| resolver.get("/index.html".into())).flatten());
    match found {
        Some(a) => {
            let cache = if path.starts_with("/assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
            let mime = match path.rsplit('.').next() {
                Some("webmanifest") => "application/manifest+json".to_string(),
                Some("js" | "mjs") => "text/javascript".to_string(),
                _ => a.mime_type.clone(),
            };
            ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache.to_string())], a.bytes.clone()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

const PAIR_HTML: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Pair with Council</title>
<style>body{font:16px system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem;background:#16161a;color:#e8e8ea}input,button{font:inherit;padding:.6rem .8rem;border-radius:8px;border:1px solid #444;width:100%;box-sizing:border-box;margin-top:.5rem}button{background:#5b6cff;color:#fff;border:0;margin-top:1rem}p.e{color:#ff8a8a}</style></head>
<body><h1>Pair with Council</h1><p>This device will be able to use Council on your computer. You can remove it any time in Council: Settings → Council Remote.</p>
<label>Name this device<input id="name" maxlength="60"></label><button id="go">Pair this device</button><p id="msg"></p><script src="/pair.js"></script></body></html>"#;

const PAIR_JS: &str = r#"const code = location.hash.slice(1);
history.replaceState(null, "", "/pair");
const msg = document.getElementById("msg");
if (!code) { msg.className = "e"; msg.textContent = "Open the pairing link or QR code from Council on your computer."; }
document.getElementById("go").onclick = async () => {
  const r = await fetch("/api/pair", { method: "POST", headers: { "content-type": "application/json", "x-council": "1" }, body: JSON.stringify({ code, name: document.getElementById("name").value }) });
  const j = await r.json().catch(() => ({}));
  if (r.ok) location.replace("/"); else { msg.className = "e"; msg.textContent = j.error || "Pairing failed"; }
};"#;

async fn pair_page() -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], PAIR_HTML).into_response()
}

async fn pair_script() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], PAIR_JS).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn desktop_and_remote_id_only_controls_reject_seat_replacements_but_stop_workers() {
        use crate::{backends::BackendKind, commands, paths::Paths, projects::worker::Cmd, state::AppState, store::{ProjectInput, Store}};
        use tauri::Manager;
        let app = tauri::test::mock_app();
        let root = std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = Arc::new(AppState::new(Paths::under(root), Store::in_memory().unwrap(), Default::default()));
        app.manage(st.clone());
        let db = &st.store;
        let account = db.add_account(BackendKind::Claude, "Fixture", None).unwrap();
        let p = db.create_project(&ProjectInput {
            name: "Controls".into(), short: "ctrl".into(), coordinator_account_id: Some(account.id.clone()),
            reviewer_account_id: Some(account.id.clone()), ..Default::default()
        }).unwrap();
        for kind in ["coordinator", "reviewer", "worker"] {
            let row = db.create_thread_kind(&p.id, kind, "-", "claude", &account.id, None, "read_only", "user", kind).unwrap();
            let old = db.begin_run(&row, &account.id).unwrap();
            let delayed = json!({"id": old.id});
            let current = db.begin_run(&old, &account.id).unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(current.id.clone(), (account.id.clone(), current.generation, tx));
            let allowed = kind == "worker";
            assert_eq!(commands::thread_interrupt(app.state(), old.id.clone()).await.is_ok(), allowed);
            assert_eq!(commands::thread_stop(app.state(), old.id.clone()).await.is_ok(), allowed);
            for name in ["thread_interrupt", "thread_stop"] {
                assert_eq!(dispatch::worker_control(app.handle(), name, delayed.clone()).await.is_ok(), allowed);
            }
            if allowed {
                for _ in 0..2 {
                    assert!(matches!(rx.try_recv(), Ok(Cmd::Interrupt)));
                    assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
                }
            }
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn pairing_codes_are_single_use() {
        let (code, _) = new_pairing_code();
        assert!(!take_pairing_code("wrong"));
        assert!(take_pairing_code(&code));
        assert!(!take_pairing_code(&code), "used up");
        let (code, _) = new_pairing_code();
        for _ in 0..20 {
            take_pairing_code("guess");
        }
        assert!(!take_pairing_code(&code), "cancelled after 20 wrong tries");
    }

    #[test]
    fn hosts() {
        assert!(host_allowed("127.0.0.1:47613", 47613, None, ""));
        assert!(host_allowed("localhost:47613", 47613, Some("pc.tail1.ts.net."), ""));
        assert!(host_allowed("PC.tail1.ts.net", 47613, Some("pc.tail1.ts.net."), ""));
        assert!(!host_allowed("other.tail1.ts.net", 47613, Some("pc.tail1.ts.net."), ""));
        assert!(!host_allowed("evil.com", 47613, None, ""));
        assert!(!host_allowed("127.0.0.1:1", 47613, None, ""));
        assert!(host_allowed("pc.tail1.ts.net", 47613, None, ""));
        assert!(!host_allowed("pc.tail1.ts.net.evil.com", 47613, None, ""));
        assert!(host_allowed("Council.Example.com", 47613, None, "council.example.com"));
        assert!(!host_allowed("other.example.com", 47613, None, "council.example.com"));
        assert!(!host_allowed("", 47613, None, ""));
    }

    #[test]
    fn cloudflare_requests_need_access() {
        let mut h = HeaderMap::new();
        assert!(through_access(&h, "127.0.0.1:47613", "council.example.com"), "local, not via Cloudflare");
        assert!(!through_access(&h, "council.example.com", "council.example.com"), "public name without Access");
        h.insert("cf-ray", HeaderValue::from_static("abc"));
        assert!(!through_access(&h, "localhost:47613", ""), "Cloudflare headers without Access");
        h.insert("cf-access-jwt-assertion", HeaderValue::from_static("not-a-jwt"));
        assert!(!through_access(&h, "council.example.com", "council.example.com"));
        h.insert("cf-access-jwt-assertion", HeaderValue::from_static("aaa.bbb.ccc"));
        assert!(through_access(&h, "council.example.com", "council.example.com"));
    }

    #[test]
    fn keys_and_cookies() {
        assert_eq!(random_key().len(), 64);
        assert_ne!(random_key(), random_key());
        assert_eq!(hash_key("a").len(), 64);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("x=1; council_key=abc; y=2"));
        assert_eq!(cookie_value(&h, COOKIE), Some("abc"));
        assert_eq!(cookie_value(&h, "council"), None);
        assert_eq!(device_name("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605 Version/18.0 Mobile/15E148 Safari/604.1"), "iPhone · Safari");
        assert_eq!(device_name("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"), "Linux · Firefox");
    }

    #[test]
    fn generated_dispatch_is_current() {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/gen-remote-dispatch.py");
        let ok = std::process::Command::new("python3").arg(script).arg("--check").status().map(|s| s.success()).unwrap_or(true);
        assert!(ok, "remote/dispatch.rs is out of date: run python3 scripts/gen-remote-dispatch.py");
    }
}
