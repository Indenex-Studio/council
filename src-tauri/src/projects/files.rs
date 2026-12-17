//! A project's shared files folder: `projects/<id>/files/`. Flat (no sub-folders), names checked.

use anyhow::{bail, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

pub const MAX_FILE: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub modified: i64,
    /// text | markdown | image | pdf | other
    pub kind: String,
}

pub fn dir(data: &Path, project_id: &str) -> PathBuf {
    data.join("projects").join(project_id).join("files")
}

/// A plain file name: no folders, no hidden files, no control characters.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(|c| c.is_control());
    if !ok {
        bail!("{name:?} is not an allowed file name");
    }
    Ok(())
}

pub fn kind_of(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" => "markdown",
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image",
        "pdf" => "pdf",
        "txt" | "json" | "toml" | "yaml" | "yml" | "csv" | "rs" | "ts" | "js" | "py" | "html" | "css" | "svg" | "sh" | "log" | "gd" | "cs" | "c" | "h" | "cpp" | "go" | "java" | "xml" | "ini" | "cfg" | "svelte" | "lua" => "text",
        _ => "other",
    }
}

pub fn list(dir: &Path) -> Result<Vec<FileInfo>> {
    let mut out = vec![];
    if !dir.exists() {
        return Ok(out);
    }
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let meta = e.metadata()?;
        if !meta.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
        out.push(FileInfo { kind: kind_of(&name).into(), name, size: meta.len(), modified });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

pub fn path_of(dir: &Path, name: &str) -> Result<PathBuf> {
    check_name(name)?;
    let p = dir.join(name);
    if !p.is_file() {
        bail!("No file named {name:?}");
    }
    crate::paths::ensure_within(dir, &p)
}

pub fn save(dir: &Path, name: &str, bytes: &[u8]) -> Result<FileInfo> {
    check_name(name)?;
    if bytes.len() > MAX_FILE {
        bail!("{name} is larger than 25 MB");
    }
    crate::paths::private_dir(dir)?;
    let p = dir.join(name);
    if p.exists() && !p.is_file() {
        bail!("{name} exists and is not a file");
    }
    std::fs::write(&p, bytes)?;
    Ok(list(dir)?.into_iter().find(|f| f.name == name).expect("just written"))
}

pub fn remove(dir: &Path, name: &str) -> Result<()> {
    std::fs::remove_file(path_of(dir, name)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for bad in ["", ".hidden", "../x", "a/b", "a\\b", "x\ny"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name("design notes v2.md").is_ok());
        assert_eq!(kind_of("A.PNG"), "image");
        assert_eq!(kind_of("notes.md"), "markdown");
    }

    #[test]
    fn save_list_read_remove() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("files");
        save(&d, "notes.md", b"# hi").unwrap();
        save(&d, "img.png", &[0x89, b'P', b'N', b'G']).unwrap();
        let l = list(&d).unwrap();
        assert_eq!(l.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["img.png", "notes.md"]);
        assert_eq!(std::fs::read_to_string(path_of(&d, "notes.md").unwrap()).unwrap(), "# hi");
        assert!(path_of(&d, "../files/notes.md").is_err());
        assert!(save(&d, "big.bin", &vec![0; MAX_FILE + 1]).is_err());
        remove(&d, "notes.md").unwrap();
        assert!(path_of(&d, "notes.md").is_err());
    }
}
