//! Media shared into Council (images, videos, 3D models): copied from a file the caller names into the
//! project's visuals folder after checking what it really is by its first bytes. Served to the window by
//! `council-visual://localhost/<id>`, with byte ranges so videos can seek.

use crate::state::AppState;
use crate::store::{NewVisual, Visual};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

pub const SCHEME: &str = "council-visual";

pub fn dir(data: &Path, project_id: &str) -> PathBuf {
    data.join("projects").join(project_id).join("visuals")
}

/// Small copies of the pictures, which the app makes when a list shows them (`previews.rs`).
pub fn preview_dir(data: &Path, project_id: &str) -> PathBuf {
    data.join("projects").join(project_id).join("previews")
}

/// Largest file Council takes, by type.
pub fn max_bytes(mime: &str) -> u64 {
    match mime.split('/').next() {
        // The window plays videos from memory (WebKitGTK won't stream media from a custom scheme).
        Some("video") => 500 * 1024 * 1024,
        Some("model") => 300 * 1024 * 1024,
        _ => 50 * 1024 * 1024,
    }
}

/// (mime, extension) from the file's first bytes (64 are enough); None if it isn't a PNG, JPEG, WebP,
/// GIF, MP4/MOV, WebM, GLB or binary FBX.
pub fn sniff(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return Some(if &head[8..10] == b"qt" { ("video/quicktime", "mov") } else { ("video/mp4", "mp4") });
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return head.windows(4).any(|w| w == b"webm").then_some(("video/webm", "webm"));
    }
    if head.starts_with(b"glTF") {
        return Some(("model/gltf-binary", "glb"));
    }
    if head.starts_with(b"Kaydara FBX Binary") {
        return Some(("model/fbx", "fbx"));
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else {
        None
    }
}

/// Where a caller may share images from: under the user's home folder (worktrees, ~/TripoAssets,
/// renders, Codex's generated images) or the project's files. Never outside home.
fn allowed(st: &AppState, path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        bail!("Give the image's absolute path");
    }
    let real = path.canonicalize().with_context(|| format!("No file at {}", path.display()))?;
    let home = st.paths.home.canonicalize().unwrap_or_else(|_| st.paths.home.clone());
    if !real.starts_with(&home) {
        bail!("Images must be under your home folder");
    }
    if !std::fs::metadata(&real)?.is_file() {
        bail!("{} isn't a file", path.display());
    }
    Ok(real)
}

#[allow(clippy::too_many_arguments)]
pub fn share(st: &AppState, project_id: &str, thread_id: Option<&str>, path: &Path, kind: &str, caption: &str, by_label: &str, by_backend: &str) -> Result<Visual> {
    if !["concept", "progress", "final"].contains(&kind) {
        bail!("kind must be concept, progress or final");
    }
    let src = allowed(st, path)?;
    if st.store.is_database(&src) {
        bail!("That file is Council's own database");
    }
    let mut head = [0u8; 64];
    let n = std::io::Read::read(&mut std::fs::File::open(&src)?, &mut head)?;
    let (mime, ext) = sniff(&head[..n]).context("That file isn't a supported image (PNG, JPEG, WebP, GIF), video (MP4, MOV, WebM) or 3D model (GLB, binary FBX). For glTF, export a single .glb")?;
    let len = std::fs::metadata(&src)?.len();
    if len > max_bytes(mime) {
        bail!("That file is {} MB; the limit for this type is {} MB", len / 1_048_576, max_bytes(mime) / 1_048_576);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let d = dir(&st.paths.data, project_id);
    std::fs::create_dir_all(&d)?;
    let file = format!("{id}.{ext}");
    std::fs::copy(&src, d.join(&file))?;
    let caption: String = caption.trim().chars().take(1000).collect();
    st.store.add_visual(NewVisual { id: &id, project_id, thread_id, kind, caption: &caption, file: &file, mime, by_label, by_backend })
}

/// Media the user adds from the Visuals page (bytes from the window, not a path).
pub fn add_bytes(st: &AppState, project_id: &str, bytes: &[u8], kind: &str, caption: &str, by_label: &str) -> Result<Visual> {
    if !["concept", "progress", "final"].contains(&kind) {
        bail!("kind must be concept, progress or final");
    }
    st.store.project(project_id)?;
    let (mime, ext) = sniff(&bytes[..bytes.len().min(64)]).context("That file isn't a supported image (PNG, JPEG, WebP, GIF), video (MP4, MOV, WebM) or 3D model (GLB, binary FBX)")?;
    if bytes.len() as u64 > max_bytes(mime) {
        bail!("That file is too large; the limit for this type is {} MB", max_bytes(mime) / 1_048_576);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let d = dir(&st.paths.data, project_id);
    std::fs::create_dir_all(&d)?;
    let file = format!("{id}.{ext}");
    std::fs::write(d.join(&file), bytes)?;
    let caption: String = caption.trim().chars().take(1000).collect();
    st.store.add_visual(NewVisual { id: &id, project_id, thread_id: None, kind, caption: &caption, file: &file, mime, by_label, by_backend: "user" })
}

/// Images the user pasted into a chat (shown in the timeline and sent to the model; not in Visuals).
pub fn chat_dir(data: &Path) -> PathBuf {
    data.join("chat-images")
}

/// Save a pasted image (PNG, JPEG, WebP or GIF, at most 20 MB): its id and file.
pub fn add_chat_image(st: &AppState, bytes: &[u8]) -> Result<(String, PathBuf)> {
    let (mime, ext) = sniff(&bytes[..bytes.len().min(64)]).filter(|(m, _)| m.starts_with("image/")).context("Only images can be pasted (PNG, JPEG, WebP or GIF)")?;
    let _ = mime;
    if bytes.len() > 20 * 1_048_576 {
        bail!("That image is over 20 MB");
    }
    let id = uuid::Uuid::new_v4().to_string();
    let d = chat_dir(&st.paths.data);
    if d.is_symlink() { bail!("Invalid image storage folder"); }
    std::fs::create_dir_all(&d)?;
    let path = d.join(format!("{id}.{ext}"));
    std::fs::write(&path, bytes)?;
    Ok((id, path))
}

/// A pasted image's file by id.
pub fn chat_image(data: &Path, id: &str) -> Option<(PathBuf, String)> {
    uuid::Uuid::parse_str(id).ok()?;
    if chat_dir(data).is_symlink() { return None; }
    for (ext, mime) in [("png", "image/png"), ("jpg", "image/jpeg"), ("webp", "image/webp"), ("gif", "image/gif")] {
        let p = chat_dir(data).join(format!("{id}.{ext}"));
        if p.is_file() && !p.is_symlink() {
            return Some((p, mime.to_string()));
        }
    }
    None
}

/// Validate before recording a user message, including image-only messages.
pub fn chat_prompt(data: &Path, text: &str, ids: &[String]) -> Result<crate::backends::Prompt> {
    if ids.len() > 10 { bail!("At most 10 images per message"); }
    if ids.is_empty() || !text.trim().is_empty() { crate::chats::validate_prompt(text)?; }
    Ok(crate::backends::Prompt { text: text.into(), images: attachment_paths(data, ids)? })
}

pub fn attachment_paths(data: &Path, ids: &[String]) -> Result<Vec<PathBuf>> {
    use std::io::Read;
    ids.iter().map(|id| {
        let (path, mime) = chat_image(data, id).context("An attachment is missing. Paste it again")?;
        let mut file = std::fs::File::open(&path)?;
        if file.metadata()?.len() > 20 * 1_048_576 { bail!("That image is over 20 MB"); }
        let mut head = [0; 64];
        let n = file.read(&mut head)?;
        if sniff(&head[..n]).map(|s| s.0) != Some(mime.as_str()) { bail!("Invalid image attachment"); }
        Ok(path)
    }).collect()
}

/// The stored file and its type for `council-visual://localhost/<id>[/name]`.
pub fn locate(st: &AppState, url_path: &str) -> Option<(PathBuf, String)> {
    let id = url_path.trim_start_matches('/').split('/').next()?;
    uuid::Uuid::parse_str(id).ok()?;
    match st.store.visual(id) {
        Ok(v) => Some((dir(&st.paths.data, &v.project_id).join(&v.file), v.mime)),
        Err(_) => chat_image(&st.paths.data, id),
    }
}

/// Parse `bytes=a-b`, `bytes=a-` or `bytes=-n` against a file length: (start, end inclusive).
pub fn range(header: Option<&str>, len: u64) -> Option<(u64, u64)> {
    let spec = header?.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (len.saturating_sub(n), len.checked_sub(1)?)
        }
        (s, "") => (s.parse().ok()?, len.checked_sub(1)?),
        (s, e) => (s.parse().ok()?, e.parse::<u64>().ok()?.min(len.checked_sub(1)?)),
    };
    (start <= end && end < len).then_some((start, end))
}

pub(crate) fn urlencoding_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(n) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(n);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A picture or video of an imported design revision, by `<project>/<revision>/<path>`.
pub(crate) fn design_media(st: &AppState, rest: &str) -> Option<(&'static str, Vec<u8>)> {
    let mut parts = rest.splitn(3, '/').map(urlencoding_decode);
    let (project, revision, path) = (parts.next()?, parts.next()?, parts.next()?);
    crate::design::store::media_bytes(st, &project, &revision, &path).ok()
}

/// A picture of an imported design revision: `council-visual://localhost/design/<project>/<revision>/<path>`, each
/// part percent-encoded. As a file it loads beside the page; as text it would hold the page up while it is read.
fn design_picture(st: &AppState, rest: &str) -> Option<tauri::http::Response<Vec<u8>>> {
    let (mime, bytes) = design_media(st, rest)?;
    if !mime.starts_with("image/") {
        return None;
    }
    tauri::http::Response::builder()
        .header("Content-Type", mime)
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "private, max-age=31536000, immutable")
        .body(bytes)
        .ok()
}

/// A response for one request: the whole file, or the asked range (videos seek with ranges).
pub fn respond(st: &AppState, url_path: &str, range_header: Option<&str>) -> tauri::http::Response<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let not_found = || tauri::http::Response::builder().status(404).body(Vec::new()).expect("valid");
    if let Some(rest) = url_path.strip_prefix("/design/") {
        return design_picture(st, rest).unwrap_or_else(not_found);
    }
    let Some((path, mime)) = locate(st, url_path) else { return not_found() };
    let Ok(mut f) = std::fs::File::open(&path) else { return not_found() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let b = tauri::http::Response::builder()
        .header("Content-Type", &mime)
        .header("X-Content-Type-Options", "nosniff")
        .header("Accept-Ranges", "bytes")
        // The 3D loaders fetch() the file from the app's own page (a different origin than this scheme).
        .header("Access-Control-Allow-Origin", "tauri://localhost")
        .header("Cache-Control", "private, max-age=31536000, immutable");
    match range(range_header, len) {
        Some((start, end)) => {
            // Hand out at most 8 MB per request; the player asks again for the rest.
            let end = end.min(start + 8 * 1024 * 1024 - 1);
            let mut body = vec![0u8; (end - start + 1) as usize];
            if f.seek(SeekFrom::Start(start)).and_then(|_| f.read_exact(&mut body)).is_err() {
                return not_found();
            }
            b.status(206).header("Content-Range", format!("bytes {start}-{end}/{len}")).body(body).expect("valid")
        }
        None => {
            let mut body = Vec::with_capacity(len as usize);
            if f.read_to_end(&mut body).is_err() {
                return not_found();
            }
            b.body(body).expect("valid")
        }
    }
}

pub fn remove(st: &AppState, id: &str) -> Result<()> {
    let v = st.store.visual(id)?;
    let _ = std::fs::remove_file(dir(&st.paths.data, &v.project_id).join(&v.file));
    st.store.delete_visual(id)?;
    let _ = std::fs::remove_file(preview_dir(&st.paths.data, &v.project_id).join(id));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(range(Some("bytes=0-99"), 1000), Some((0, 99)));
        assert_eq!(range(Some("bytes=900-"), 1000), Some((900, 999)));
        assert_eq!(range(Some("bytes=-100"), 1000), Some((900, 999)));
        assert_eq!(range(Some("bytes=0-5000"), 1000), Some((0, 999)));
        assert_eq!(range(Some("bytes=1000-"), 1000), None);
        assert_eq!(range(Some("bytes=5-2"), 1000), None);
        assert_eq!(range(Some("items=0-1"), 1000), None);
        assert_eq!(range(None, 1000), None);
        assert_eq!(range(Some("bytes=0-"), 0), None);
    }

    #[test]
    fn sniffs_media_only() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some(("image/png", "png")));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(("image/jpeg", "jpg")));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(("image/webp", "webp")));
        assert_eq!(sniff(b"GIF89a.."), Some(("image/gif", "gif")));
        assert_eq!(sniff(b"\0\0\0\x20ftypisom\0\0"), Some(("video/mp4", "mp4")));
        assert_eq!(sniff(b"\0\0\0\x14ftypqt  \0\0"), Some(("video/quicktime", "mov")));
        assert_eq!(sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm"), Some(("video/webm", "webm")));
        assert_eq!(sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x88matroska"), None, "plain mkv isn't played");
        assert_eq!(sniff(b"glTF\x02\0\0\0"), Some(("model/gltf-binary", "glb")));
        assert_eq!(sniff(b"Kaydara FBX Binary  \0"), Some(("model/fbx", "fbx")));
        assert_eq!(sniff(b"; FBX 7.4.0 project file"), None, "ASCII FBX isn't supported");
        assert_eq!(sniff(b"<svg xmlns"), None);
        assert_eq!(sniff(b"-----BEGIN"), None);
    }

    #[test]
    fn shares_into_the_project_and_refuses_the_rest() {
        let t = tempfile::tempdir().unwrap();
        let mut p = crate::paths::Paths::under(t.path());
        p.home = t.path().join("home");
        std::fs::create_dir_all(&p.home).unwrap();
        p.ensure().unwrap();
        let st = AppState::new(p.clone(), crate::store::Store::in_memory().unwrap(), crate::settings::Settings::default());
        let proj = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "pp".into(), instructions: String::new(), repo_path: None, base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap();
        let png = p.home.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let v = share(&st, &proj.id, None, &png, "concept", "Bridge", "Coordinator", "claude").unwrap();
        assert_eq!((v.mime.as_str(), v.status.as_str()), ("image/png", "new"));
        let r = respond(&st, &format!("/{}", v.id), None);
        assert_eq!((r.status().as_u16(), r.body().len(), r.headers()["content-type"].to_str().unwrap()), (200, 12, "image/png"));
        let r = respond(&st, &format!("/{}", v.id), Some("bytes=8-"));
        assert_eq!((r.status().as_u16(), r.body().as_slice(), r.headers()["content-range"].to_str().unwrap()), (206, &b"rest"[..], "bytes 8-11/12"));
        assert_eq!(respond(&st, "/../../etc/passwd", None).status().as_u16(), 404);
        // Not an image, outside home, relative, unknown kind.
        let txt = p.home.join("notes.txt");
        std::fs::write(&txt, "secret").unwrap();
        assert!(share(&st, &proj.id, None, &txt, "concept", "", "C", "claude").unwrap_err().to_string().contains("isn't a supported"));
        let outside = t.path().join("out.png");
        std::fs::write(&outside, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(share(&st, &proj.id, None, &outside, "concept", "", "C", "claude").unwrap_err().to_string().contains("home folder"));
        assert!(share(&st, &proj.id, None, Path::new("shot.png"), "concept", "", "C", "claude").is_err());
        assert!(share(&st, &proj.id, None, &png, "sketch", "", "C", "claude").is_err());
        remove(&st, &v.id).unwrap();
        assert!(st.store.visuals(&proj.id, None).unwrap().is_empty());
    }
}
