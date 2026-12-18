//! Images shared into Council: copied from a file the caller names into the project's visuals folder,
//! after checking it really is an image. Served to the window by `council-visual://localhost/<id>`.

use crate::state::AppState;
use crate::store::{NewVisual, Visual};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

pub const SCHEME: &str = "council-visual";
const MAX_BYTES: u64 = 25 * 1024 * 1024;

pub fn dir(data: &Path, project_id: &str) -> PathBuf {
    data.join("projects").join(project_id).join("visuals")
}

/// (mime, extension) from the file's first bytes; None if it isn't a PNG, JPEG, WebP or GIF.
pub fn sniff(head: &[u8]) -> Option<(&'static str, &'static str)> {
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
    let meta = std::fs::metadata(&real)?;
    if !meta.is_file() {
        bail!("{} isn't a file", path.display());
    }
    if meta.len() > MAX_BYTES {
        bail!("That image is over 25 MB; share a smaller render or screenshot");
    }
    Ok(real)
}

#[allow(clippy::too_many_arguments)]
pub fn share(st: &AppState, project_id: &str, thread_id: Option<&str>, path: &Path, kind: &str, caption: &str, by_label: &str, by_backend: &str) -> Result<Visual> {
    if !["concept", "progress", "final"].contains(&kind) {
        bail!("kind must be concept, progress or final");
    }
    let src = allowed(st, path)?;
    let bytes = std::fs::read(&src)?;
    let (mime, ext) = sniff(&bytes[..bytes.len().min(16)]).context("That file isn't a PNG, JPEG, WebP or GIF image")?;
    let id = uuid::Uuid::new_v4().to_string();
    let d = dir(&st.paths.data, project_id);
    std::fs::create_dir_all(&d)?;
    let file = format!("{id}.{ext}");
    std::fs::write(d.join(&file), &bytes)?;
    let caption: String = caption.trim().chars().take(1000).collect();
    st.store.add_visual(NewVisual { id: &id, project_id, thread_id, kind, caption: &caption, file: &file, mime, by_label, by_backend })
}

/// Bytes and type for `council-visual://localhost/<id>`.
pub fn bytes(st: &AppState, url_path: &str) -> Option<(Vec<u8>, String)> {
    let id = url_path.trim_start_matches('/').split('/').next()?;
    uuid::Uuid::parse_str(id).ok()?;
    let v = st.store.visual(id).ok()?;
    let body = std::fs::read(dir(&st.paths.data, &v.project_id).join(&v.file)).ok()?;
    Some((body, v.mime))
}

pub fn remove(st: &AppState, id: &str) -> Result<()> {
    let v = st.store.visual(id)?;
    let _ = std::fs::remove_file(dir(&st.paths.data, &v.project_id).join(&v.file));
    st.store.delete_visual(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_images_only() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some(("image/png", "png")));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(("image/jpeg", "jpg")));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(("image/webp", "webp")));
        assert_eq!(sniff(b"GIF89a.."), Some(("image/gif", "gif")));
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
        let proj = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "pp".into(), instructions: String::new(), repo_path: None, base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap();
        let png = p.home.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let v = share(&st, &proj.id, None, &png, "concept", "Bridge", "Coordinator", "claude").unwrap();
        assert_eq!((v.mime.as_str(), v.status.as_str()), ("image/png", "new"));
        let (body, mime) = bytes(&st, &format!("/{}", v.id)).unwrap();
        assert_eq!((body.len(), mime.as_str()), (12, "image/png"));
        assert!(bytes(&st, "/../../etc/passwd").is_none());
        // Not an image, outside home, relative, unknown kind.
        let txt = p.home.join("notes.txt");
        std::fs::write(&txt, "secret").unwrap();
        assert!(share(&st, &proj.id, None, &txt, "concept", "", "C", "claude").unwrap_err().to_string().contains("isn't a PNG"));
        let outside = t.path().join("out.png");
        std::fs::write(&outside, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(share(&st, &proj.id, None, &outside, "concept", "", "C", "claude").unwrap_err().to_string().contains("home folder"));
        assert!(share(&st, &proj.id, None, Path::new("shot.png"), "concept", "", "C", "claude").is_err());
        assert!(share(&st, &proj.id, None, &png, "sketch", "", "C", "claude").is_err());
        remove(&st, &v.id).unwrap();
        assert!(st.store.visuals(&proj.id, None).unwrap().is_empty());
    }
}
