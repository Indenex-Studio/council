//! Videos for the desktop window's player, over HTTP on this computer only.
//!
//! WebKitGTK plays no media from a custom scheme, and it breaks off `blob:` videos above about 2 MB with a
//! decode error although the file is fine. Plain HTTP works at any size. The server listens on 127.0.0.1, on a
//! port the system picks, and answers only addresses that hold a random key made for this run of Council.

use crate::visuals::{design_media, locate, range};
use crate::state::{AppState, Shared};
use anyhow::{ensure, Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Mutex, PoisonError};

/// Where the running server is: `http://127.0.0.1:<port>/<key>`.
static BASE: Mutex<Option<String>> = Mutex::new(None);
const CHUNK: u64 = 256 * 1024;

#[derive(Clone)]
struct Ctx { st: Shared, key: String }

/// The address of a video, by its path in `council-visual://localhost`. Starts the server the first time.
pub fn address(st: &Shared, path: &str) -> Result<String> {
    ensure!(path.starts_with('/') && !path.contains(['?', '#']), "That isn't the address of a video");
    let mut base = BASE.lock().unwrap_or_else(PoisonError::into_inner);
    if base.is_none() {
        *base = Some(start(st.clone()).context("Council couldn't start its video player")?);
    }
    Ok(format!("{}{path}", base.as_deref().unwrap_or_default()))
}

fn start(st: Shared) -> Result<String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let key = uuid::Uuid::new_v4().simple().to_string();
    let router = Router::new().route("/{key}/{*path}", get(video)).with_state(Ctx { st, key: key.clone() });
    tauri::async_runtime::spawn(async move {
        let served = match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => axum::serve(l, router).await,
            Err(e) => Err(e),
        };
        // The next video starts a new one.
        *BASE.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if let Err(e) = served {
            eprintln!("council: the video player stopped: {e}");
        }
    });
    Ok(format!("http://127.0.0.1:{port}/{key}"))
}

enum Source { File(std::fs::File), Memory(Bytes) }

/// A shared video, or one of an imported design: its type, length and content.
fn open(st: &AppState, path: &str) -> Option<(String, u64, Source)> {
    if let Some(rest) = path.strip_prefix("/design/") {
        let (mime, bytes) = design_media(st, rest)?;
        return mime.starts_with("video/").then(|| (mime.to_string(), bytes.len() as u64, Source::Memory(bytes.into())));
    }
    let (file, mime) = locate(st, path).filter(|(_, mime)| mime.starts_with("video/"))?;
    let file = std::fs::File::open(file).ok()?;
    let len = file.metadata().ok()?.len();
    Some((mime, len, Source::File(file)))
}

async fn video(State(ctx): State<Ctx>, Path((key, _)): Path<(String, String)>, headers: HeaderMap, request: Request) -> Response {
    if key != ctx.key {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Still percent-encoded, as `open` splits a design's address before it decodes the parts.
    let path = request.uri().path()[1 + key.len()..].to_string();
    let Ok(Some((mime, len, source))) = tauri::async_runtime::spawn_blocking(move || open(&ctx.st, &path)).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (status, start, end) = match (asked, range(asked, len)) {
        (_, Some((start, last))) => (StatusCode::PARTIAL_CONTENT, start, last + 1),
        (Some(_), None) => return (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{len}"))]).into_response(),
        (None, None) => (StatusCode::OK, 0, len),
    };
    let body = match source {
        Source::Memory(bytes) => Body::from(bytes.slice(start as usize..end as usize)),
        Source::File(file) => stream(file, start, end),
    };
    let mut response = (status, body).into_response();
    let h = response.headers_mut();
    let mut set = |name, value: String| if let Ok(v) = HeaderValue::from_str(&value) { h.insert(name, v); };
    set(header::CONTENT_TYPE, mime);
    set(header::CONTENT_LENGTH, (end - start).to_string());
    set(header::ACCEPT_RANGES, "bytes".into());
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff".into());
    set(header::CACHE_CONTROL, "no-store".into());
    if status == StatusCode::PARTIAL_CONTENT {
        set(header::CONTENT_RANGE, format!("bytes {start}-{}/{len}", end - 1));
    }
    response
}

/// Part of a file, read as the player takes it: a video can be 500 MB.
fn stream(file: std::fs::File, start: u64, end: u64) -> Body {
    Body::from_stream(futures_util::stream::try_unfold((file, start), move |(mut file, at)| async move {
        if at >= end {
            return Ok(None);
        }
        let read = tauri::async_runtime::spawn_blocking(move || {
            let mut part = vec![0u8; CHUNK.min(end - at) as usize];
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut part)?;
            std::io::Result::Ok((file, part))
        });
        let (file, part) = read.await.map_err(std::io::Error::other)??;
        let next = at + part.len() as u64;
        std::io::Result::Ok(Some((Bytes::from(part), (file, next))))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// (status, lowercase headers, body) of one GET.
    fn fetch(url: &str, range: Option<&str>) -> (u16, String, Vec<u8>) {
        let (host, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut s = std::net::TcpStream::connect(host).unwrap();
        let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n{range}Connection: close\r\n\r\n").unwrap();
        let mut all = vec![];
        s.read_to_end(&mut all).unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..at]).to_lowercase();
        (head[9..12].parse().unwrap(), head, all[at + 4..].to_vec())
    }

    #[test]
    fn serves_whole_videos_and_parts_to_whoever_has_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::under(dir.path());
        paths.ensure().unwrap();
        let st: Shared = std::sync::Arc::new(AppState::new(paths, crate::store::Store::in_memory().unwrap(), Default::default()));
        let project = st.store.create_project(&crate::store::ProjectInput { name: "Bell".into(), short: "bell".into(), instructions: String::new(), repo_path: None, base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap().id;
        let mut video = b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm".to_vec();
        video.extend((0..9 * 1024 * 1024 + 7).map(|i: u32| (i % 251) as u8));
        let add = |bytes: &[u8]| crate::visuals::add_bytes(&st, &project, bytes, "progress", "", "Dana").unwrap().id;
        let (id, picture) = (add(&video), add(b"\x89PNG\r\n\x1a\nbell"));
        let url = address(&st, &format!("/{id}")).unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));

        let (status, head, body) = fetch(&url, None);
        assert_eq!(status, 200);
        assert!(head.contains("content-type: video/webm") && head.contains("accept-ranges: bytes"), "{head}");
        assert!(body == video);
        // All of the rest, however long: the player takes the end of an answer for the end of the video.
        let (status, head, body) = fetch(&url, Some("bytes=300000-"));
        assert_eq!(status, 206);
        assert!(head.contains(&format!("content-range: bytes 300000-{}/{}", video.len() - 1, video.len())), "{head}");
        assert!(body == video[300000..]);
        assert!(fetch(&url, Some("bytes=5-9")).2 == video[5..=9]);
        assert_eq!(fetch(&url, Some(&format!("bytes={}-", video.len()))).0, 416);

        let base = url.strip_suffix(&format!("/{id}")).unwrap();
        let port = base.rsplit_once('/').unwrap().0;
        for wrong in [format!("{port}/{}/{id}", "0".repeat(32)), format!("{port}/{id}"), format!("{base}/{picture}"), format!("{base}/../{id}"), format!("{base}/design/{project}/x/a.webm")] {
            assert_eq!(fetch(&wrong, None).0, 404, "{wrong}");
        }
        assert_eq!(address(&st, &format!("/{id}")).unwrap(), url, "one server for the whole run");
        assert!(address(&st, "@example.com/x").is_err());
    }
}
