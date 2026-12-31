//! Imports a folder the user picked: every file is checked, then copied into a new revision of the project.
//! The folder is only read. Nothing in it is trusted: no links are followed (each path is opened step by step
//! from the folder itself), no program or page is kept, and its catalog only ever leaves files out.

use super::{store, DesignState, ImportPreview, Skipped, StoredFile};
use crate::state::AppState;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

const MB: u64 = 1024 * 1024;
const MAX_TOTAL: u64 = 1024 * MB;
const MAX_FILES: usize = 5000;
/// Everything looked at, kept or not. Stops an import of, say, a whole home folder early.
const MAX_SEEN: usize = 50_000;
const MAX_DEPTH: usize = 16;
const MAX_SIDE: u32 = 16_384;
const PARTIAL: &str = ".partial-";

// ---- one at a time per project ---------------------------------------------------------------------

static RUNNING: Mutex<BTreeMap<String, Arc<AtomicBool>>> = Mutex::new(BTreeMap::new());

fn running() -> MutexGuard<'static, BTreeMap<String, Arc<AtomicBool>>> {
    RUNNING.lock().unwrap_or_else(|p| p.into_inner())
}

/// A project's claim on its imported files, until dropped.
pub(super) struct Running {
    project: String,
    stop: Arc<AtomicBool>,
}

impl Running {
    pub(super) fn start(project_id: &str) -> Result<Self> {
        let mut all = running();
        ensure!(!all.contains_key(project_id), "Council is still reading a folder for this project. Wait for it, or cancel it.");
        let stop = Arc::new(AtomicBool::new(false));
        all.insert(project_id.into(), stop.clone());
        Ok(Self { project: project_id.into(), stop })
    }

    fn check(&self) -> Result<()> {
        ensure!(!self.stop.load(Ordering::Relaxed), "Cancelled. Nothing was imported.");
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        running().remove(&self.project);
    }
}

pub fn cancel(project_id: &str) {
    if let Some(stop) = running().get(project_id) {
        stop.store(true, Ordering::Relaxed);
    }
}

// ---- opening without following links ---------------------------------------------------------------

fn open_at(dir: &File, name: &str, flags: i32) -> std::io::Result<File> {
    // NONBLOCK: opening a named pipe would otherwise wait for ever.
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | flags).open(format!("/proc/self/fd/{}/{name}", dir.as_raw_fd()))
}

pub(super) fn open_dir(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(path)
}

/// Open a file below `root`, refusing a link at any step.
pub(super) fn open_in(root: &File, path: &str) -> std::io::Result<File> {
    if !safe_path(path) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unsafe path"));
    }
    let mut dir = root.try_clone()?;
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    for f in folders.split('/').filter(|f| !f.is_empty()) {
        dir = open_at(&dir, f, libc::O_DIRECTORY)?;
    }
    open_at(&dir, name, 0)
}

/// A plain relative path: no root, `.`, `..`, empty or hidden step, backslash or control character.
fn safe_path(p: &str) -> bool {
    !p.is_empty() && p.len() <= 1024 && p.split('/').all(safe_name)
}

fn safe_name(n: &str) -> bool {
    !n.is_empty() && !n.starts_with('.') && !n.contains(['/', '\\']) && !n.chars().any(char::is_control)
}

// ---- file types ------------------------------------------------------------------------------------

pub(super) struct FileType {
    pub kind: &'static str,
    pub mime: &'static str,
    max: u64,
}

pub(super) fn type_of(path: &str) -> Option<FileType> {
    let ext = path.rsplit('/').next()?.rsplit_once('.')?.1.to_ascii_lowercase();
    let (kind, mime, max) = match ext.as_str() {
        "json" => ("json", "application/json", 8 * MB),
        "csv" => ("csv", "text/csv", 8 * MB),
        "md" => ("markdown", "text/markdown", 8 * MB),
        "webp" => ("image", "image/webp", 24 * MB),
        "png" => ("image", "image/png", 24 * MB),
        "jpg" => ("image", "image/jpeg", 24 * MB),
        "gif" => ("image", "image/gif", 24 * MB),
        "webm" => ("video", "video/webm", 200 * MB),
        "mp4" => ("video", "video/mp4", 200 * MB),
        _ => return None,
    };
    Some(FileType { kind, mime, max })
}

fn refused_type(path: &str) -> &'static str {
    let ext = path.rsplit('/').next().and_then(|n| n.rsplit_once('.')).map(|e| e.1.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" | "xhtml" => "Interactive pages aren't imported. Open them in your browser.",
        "js" | "mjs" | "cjs" | "ts" | "py" | "sh" | "bat" | "ps1" | "exe" | "rb" | "lua" | "gd" | "cs" | "wasm" | "jar" => "Scripts and programs aren't imported.",
        _ => "Council doesn't import this type of file.",
    }
}

/// Width and height from the first bytes of a PNG, JPEG, GIF or WebP.
fn dimensions(mime: &str, b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| Some(u32::from(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?)));
    let le16 = |i: usize| Some(u32::from(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?)));
    let be32 = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let le32 = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let le24 = |i: usize| Some(le16(i)? | u32::from(*b.get(i + 2)?) << 16);
    match mime {
        "image/png" => (b.get(12..16)? == b"IHDR").then_some((be32(16)?, be32(20)?)),
        "image/gif" => Some((le16(6)?, le16(8)?)),
        "image/webp" => match b.get(12..16)? {
            b"VP8 " => (b.get(23..26)? == [0x9D, 0x01, 0x2A]).then_some((le16(26)? & 0x3FFF, le16(28)? & 0x3FFF)),
            b"VP8L" => {
                let bits = le32(21)?;
                (b[20] == 0x2F).then_some(((bits & 0x3FFF) + 1, (bits >> 14 & 0x3FFF) + 1))
            }
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            _ => None,
        },
        "image/jpeg" => {
            let mut i = 2;
            loop {
                if *b.get(i)? != 0xFF {
                    return None;
                }
                match *b.get(i + 1)? {
                    0xFF => i += 1, // padding
                    0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return Some((be16(i + 7)?, be16(i + 5)?)),
                    0x01 | 0xD0..=0xD8 => i += 2,
                    0xD9 | 0xDA => return None, // the picture starts without having said its size
                    _ => i += 2 + (be16(i + 2)? as usize).max(2),
                }
            }
        }
        _ => None,
    }
}

// ---- the catalog -----------------------------------------------------------------------------------

struct Catalog {
    sha256: String,
    project: Option<String>,
    date: Option<String>,
    /// Size and checksum per path. None: the catalog contradicts itself or gives none.
    files: BTreeMap<String, Option<(u64, String)>>,
    unsafe_paths: Vec<String>,
}

pub(super) fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes))
}

fn hex(d: impl AsRef<[u8]>) -> String {
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// None: there is no catalog.json with a list of files here.
fn catalog(root: &File) -> Result<Option<Catalog>> {
    let Ok(f) = open_in(root, "catalog.json") else { return Ok(None) };
    if !f.metadata()?.is_file() {
        return Ok(None);
    }
    let mut bytes = vec![];
    f.take(8 * MB + 1).read_to_end(&mut bytes).context("Couldn't read catalog.json")?;
    ensure!(bytes.len() as u64 <= 8 * MB, "catalog.json is larger than 8 MB");
    // Importing without its checksums would hide that something is wrong.
    let v: Value = serde_json::from_slice(&bytes).context("catalog.json is damaged, so the files can't be checked against it")?;
    let Some(list) = v["files"].as_array() else { return Ok(None) };
    let mut files = BTreeMap::new();
    let mut unsafe_paths = vec![];
    for e in list {
        let Some(path) = e["path"].as_str() else { continue };
        // A hidden file is left out as such when the folder is looked through.
        if path.len() > 1024 || !path.split('/').all(|n| safe_name(n.strip_prefix('.').filter(|r| *r != ".").unwrap_or(n))) {
            unsafe_paths.push(short(path, 200));
            continue;
        }
        let stated = e["bytes"].as_u64().zip(e["sha256"].as_str().map(str::to_ascii_lowercase).filter(|h| is_hash(h)));
        files.entry(path.to_string()).and_modify(|old| if *old != stated { *old = None }).or_insert(stated);
    }
    let text = |k: &str| v[k].as_str().map(|s| short(s, 80)).filter(|s| !s.is_empty());
    Ok(Some(Catalog { sha256: sha256(&bytes), project: text("project"), date: text("snapshot"), files, unsafe_paths }))
}

fn short(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

// ---- looking through the folder --------------------------------------------------------------------

struct Walk<'a> {
    run: &'a Running,
    seen: usize,
    files: Vec<(String, FileType)>,
    skipped: Vec<Skipped>,
}

impl Walk<'_> {
    fn skip(&mut self, path: &str, reason: impl Into<String>) {
        self.skipped.push(Skipped { path: path.into(), reason: reason.into() });
    }

    fn folder(&mut self, dir: &File, prefix: &str, depth: usize) -> Result<()> {
        for e in fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
            self.run.check()?;
            let e = e?;
            self.seen += 1;
            ensure!(self.seen <= MAX_SEEN, "This folder has more than {MAX_SEEN} files. Pick the design folder itself.");
            let raw = e.file_name();
            let name = raw.to_string_lossy();
            let path = format!("{prefix}{}", name.chars().filter(|c| !c.is_control()).collect::<String>());
            let ty = e.file_type()?;
            if ty.is_symlink() {
                self.skip(&path, "Links aren't followed.");
            } else if name.starts_with('.') {
                self.skip(&path, "Hidden files and folders aren't imported.");
            } else if raw.to_str().is_none_or(|n| !safe_name(n)) || path.len() > 1024 {
                self.skip(&path, "The name has characters that Council doesn't accept, or is too long.");
            } else if ty.is_dir() {
                if depth >= MAX_DEPTH {
                    self.skip(&path, format!("More than {MAX_DEPTH} folders deep."));
                    continue;
                }
                match open_at(dir, &name, libc::O_DIRECTORY) {
                    Ok(d) => self.folder(&d, &format!("{path}/"), depth + 1)?,
                    Err(_) => self.skip(&path, "Couldn't be opened."),
                }
            } else if !ty.is_file() {
                self.skip(&path, "Not a regular file.");
            } else if let Some(t) = type_of(&path) {
                self.files.push((path, t));
                ensure!(self.files.len() <= MAX_FILES, "This folder has more than {MAX_FILES} files to import. Split it, or pick a smaller one.");
            } else {
                self.skip(&path, refused_type(&path));
            }
        }
        Ok(())
    }
}

// ---- reading and copying ---------------------------------------------------------------------------

/// What tells that a file was written to while Council read it.
fn stamp(m: &Metadata) -> (u64, i64, i64, i64, i64, u64) {
    (m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.ino())
}

/// Hash and check one file, and copy exactly the bytes that were checked. Err(reason) leaves the file out.
fn take(run: &Running, root: &File, path: &str, t: &FileType, stated: Option<&Option<(u64, String)>>, copy: Option<&Path>) -> Result<Result<StoredFile, String>> {
    let Ok(mut f) = open_in(root, path) else { return Ok(Err("Couldn't be opened.".into())) };
    let before = f.metadata()?;
    if !before.is_file() {
        return Ok(Err("Not a regular file.".into()));
    }
    let size = before.len();
    if size > t.max {
        return Ok(Err(format!("Larger than {} MB, the most for this type.", t.max / MB)));
    }
    let stated = match stated {
        Some(None) => return Ok(Err("catalog.json gives no usable size and checksum for it.".into())),
        Some(Some(s)) if s.0 != size => return Ok(Err(format!("Its size ({size} bytes) isn't the one in catalog.json ({} bytes).", s.0))),
        Some(Some(s)) => Some(&s.1),
        None => None,
    };
    let mut out = match copy {
        Some(p) => {
            fs::create_dir_all(p.parent().context("no folder")?)?;
            Some(OpenOptions::new().write(true).create_new(true).mode(0o600).open(p).with_context(|| format!("Couldn't store {path}"))?)
        }
        None => None,
    };
    // Texts and pictures are small enough to look at whole; of a video the first bytes say what it is.
    let keep = if t.kind == "video" { 64 } else { size as usize };
    let mut head = Vec::with_capacity(keep);
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        run.check()?;
        let n = match f.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).with_context(|| format!("Couldn't read {path}")),
        };
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure!(done <= size, "{path} changed while Council read it. Try again.");
        hash.update(&buf[..n]);
        let room = keep - head.len();
        head.extend_from_slice(&buf[..n.min(room)]);
        if let Some(o) = &mut out {
            o.write_all(&buf[..n]).with_context(|| format!("Couldn't store {path}"))?;
        }
    }
    ensure!(done == size && stamp(&f.metadata()?) == stamp(&before), "{path} changed while Council read it. Try again.");
    let sha256 = hex(hash.finalize());
    let mut size_of = None;
    let refused = if stated.is_some_and(|s| *s != sha256) {
        Some("Its content isn't what catalog.json lists (the checksums differ).".to_string())
    } else if matches!(t.kind, "image" | "video") {
        if crate::visuals::sniff(&head).map(|s| s.0) != Some(t.mime) {
            Some("Its content doesn't match its file type.".into())
        } else if t.kind == "image" {
            size_of = dimensions(t.mime, &head);
            match size_of {
                None | Some((0, _) | (_, 0)) => Some("The picture is damaged.".into()),
                Some((w, h)) if w > MAX_SIDE || h > MAX_SIDE => Some(format!("The picture is {w} × {h} pixels. The most is {MAX_SIDE} on a side.")),
                _ => None,
            }
        } else {
            None
        }
    } else {
        std::str::from_utf8(&head).is_err().then(|| "Not UTF-8 text.".into())
    };
    if let Some(reason) = refused {
        if let Some(p) = copy {
            fs::remove_file(p)?;
        }
        return Ok(Err(reason));
    }
    Ok(Ok(StoredFile { path: path.into(), bytes: size, sha256, kind: t.kind.into(), width: size_of.map(|s| s.0), height: size_of.map(|s| s.1) }))
}

struct Scan {
    revision: String,
    label: String,
    files: Vec<StoredFile>,
    skipped: Vec<Skipped>,
}

fn source(st: &AppState, input: &str) -> Result<PathBuf> {
    let p = crate::paths::expand_tilde(input.trim(), &st.paths.home);
    ensure!(p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir)), "Pick a folder by its full path");
    let p = p.canonicalize().with_context(|| format!("There is no folder {}", p.display()))?;
    ensure!(p.is_dir(), "{} isn't a folder", p.display());
    Ok(p)
}

/// Check everything in the folder. With `copy`, also store what passes there.
fn scan(st: &AppState, run: &Running, path: &Path, copy: Option<&Path>) -> Result<Scan> {
    let mut root = open_dir(path).with_context(|| format!("Couldn't open {}", path.display()))?;
    let mut folder = path.file_name().map(|n| short(&n.to_string_lossy(), 80)).unwrap_or_default();
    let mut walk = Walk { run, seen: 0, files: vec![], skipped: vec![] };
    let mut catalog_ = catalog(&root)?;
    if catalog_.is_none() {
        // An unpacked archive often is a folder with the real one inside.
        let mut folders = vec![];
        let mut others = vec![];
        for e in fs::read_dir(format!("/proc/self/fd/{}", root.as_raw_fd()))?.take(MAX_SEEN) {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type()?.is_dir() && safe_name(&name) { folders.push(name) } else { others.push(name) }
        }
        if let [only] = folders.as_slice() {
            let inner = open_at(&root, only, libc::O_DIRECTORY)?;
            if let Some(c) = catalog(&inner)? {
                for o in others {
                    walk.skip(&short(&o, 200), "Outside the folder that has catalog.json.");
                }
                (root, folder, catalog_) = (inner, short(only, 80), Some(c));
            }
        }
    }
    walk.folder(&root, "", 0)?;
    let Walk { mut files, mut skipped, .. } = walk;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    if let Some(c) = &catalog_ {
        skipped.extend(c.unsafe_paths.iter().map(|p| Skipped { path: p.clone(), reason: "catalog.json lists a path that isn't inside the folder.".into() }));
        let there: HashSet<&str> = files.iter().map(|f| f.0.as_str()).chain(skipped.iter().map(|s| s.path.as_str())).collect();
        // A file in a folder that was left out isn't missing.
        let known = |p: &str| there.contains(p) || p.match_indices('/').any(|(i, _)| there.contains(&p[..i]));
        let missing: Vec<_> = c.files.keys().filter(|p| !known(p)).cloned().collect();
        skipped.extend(missing.into_iter().map(|path| Skipped { path, reason: "Listed in catalog.json, but not in the folder.".into() }));
    }

    let mut out: Vec<StoredFile> = vec![];
    let mut total = 0;
    for (path, t) in &files {
        run.check()?;
        let stated = catalog_.as_ref().and_then(|c| c.files.get(path));
        match take(run, &root, path, t, stated, copy.map(|d| d.join(path)).as_deref())? {
            Ok(f) => {
                total += f.bytes;
                ensure!(total <= MAX_TOTAL, "This folder has more than 1 GB to import. Split it, or pick a smaller one.");
                if path == "catalog.json" && catalog_.as_ref().is_some_and(|c| c.sha256 != f.sha256) {
                    bail!("catalog.json changed while Council read the folder. Try again.");
                }
                out.push(f);
            }
            Err(reason) => skipped.push(Skipped { path: path.clone(), reason }),
        }
    }
    skipped.sort_by(|a, b| a.path.cmp(&b.path));

    let named = catalog_.as_ref().and_then(|c| c.project.clone()).unwrap_or(folder);
    let date = match catalog_.and_then(|c| c.date) {
        Some(d) => d,
        None => st.store.conn().query_row("SELECT date('now', 'localtime')", [], |r| r.get(0))?,
    };
    Ok(Scan { revision: revision_of(&out), label: format!("{named}, {date}"), files: out, skipped })
}

/// The same files at the same paths are the same revision, wherever the folder is.
fn revision_of(files: &[StoredFile]) -> String {
    let mut h = Sha256::new();
    h.update(b"council design 1\n");
    for f in files {
        // No path has a control character, so this can't be read two ways.
        h.update(format!("{}\n{}\n", f.path, f.sha256));
    }
    hex(h.finalize())
}

// ---- the commands ----------------------------------------------------------------------------------

pub fn preview(st: &AppState, project_id: &str, path: &str) -> Result<ImportPreview> {
    let current = store::state(st, project_id)?.current;
    let run = Running::start(project_id)?;
    let scan = scan(st, &run, &source(st, path)?, None)?;
    let old = current.as_deref().and_then(|c| store::files(st, project_id, c).ok()).unwrap_or_default();
    let before: BTreeMap<&str, &StoredFile> = old.iter().map(|f| (f.path.as_str(), f)).collect();
    let after: BTreeMap<&str, &StoredFile> = scan.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let changed = after.iter().filter(|(p, f)| before.get(*p).is_some_and(|b| b.sha256 != f.sha256)).map(|(p, _)| p.to_string()).collect();
    let mut gone: HashMap<&str, Vec<&str>> = HashMap::new();
    for (p, f) in before.iter().rev().filter(|(p, _)| !after.contains_key(*p)) {
        gone.entry(&f.sha256).or_default().push(p);
    }
    let (mut added, mut renamed) = (vec![], vec![]);
    for (p, f) in after.iter().filter(|(p, _)| !before.contains_key(*p)) {
        match gone.get_mut(f.sha256.as_str()).and_then(Vec::pop) {
            Some(from) => renamed.push((from.to_string(), p.to_string())),
            None => added.push(p.to_string()),
        }
    }
    let mut removed: Vec<String> = gone.into_values().flatten().map(String::from).collect();
    removed.sort();
    Ok(ImportPreview {
        // Damaged copies are not the same: the window then offers to import the folder again.
        same: current.as_ref() == Some(&scan.revision) && complete(&store::revisions_dir(st, project_id).join(&scan.revision), &scan.files),
        files: scan.files.len(),
        bytes: scan.files.iter().map(|f| f.bytes).sum(),
        revision: scan.revision,
        label: scan.label,
        added,
        changed,
        removed,
        renamed,
        skipped: scan.skipped,
    })
}

pub fn import(st: &AppState, project_id: &str, path: &str, revision: &str) -> Result<DesignState> {
    import_as(st, &Running::start(project_id)?, path, revision)
}

pub(super) fn import_as(st: &AppState, run: &Running, path: &str, revision: &str) -> Result<DesignState> {
    let project_id = run.project.as_str();
    st.store.project(project_id)?;
    let from = source(st, path)?;
    let dir = store::revisions_dir(st, project_id);
    crate::paths::private_dir(&dir)?;
    // What an import that was cut off left behind. No other one runs for this project.
    for e in fs::read_dir(&dir)?.flatten() {
        if e.file_name().to_string_lossy().starts_with(PARTIAL) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    // Removed again when dropped, so a failed or cancelled import leaves nothing.
    let partial = tempfile::Builder::new().prefix(PARTIAL).tempdir_in(&dir)?;
    let new = partial.path().join("revision");
    crate::paths::private_dir(&new.join("files"))?;
    let scan = scan(st, run, &from, Some(&new.join("files")))?;
    ensure!(!scan.files.is_empty(), "There is nothing in this folder that Council can import");
    ensure!(scan.revision == revision, "The folder changed since the preview. Look at the new preview first.");
    share_unchanged(&dir, &new.join("files"), &scan.files);
    let mut m = OpenOptions::new().write(true).create_new(true).mode(0o600).open(new.join("manifest.json"))?;
    m.write_all(&serde_json::to_vec(&scan.files)?)?;
    // Everything on disk before the name says that it is complete.
    // SAFETY: a plain call on a descriptor that is open for the length of it.
    if unsafe { libc::syncfs(m.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("Couldn't store the files");
    }
    run.check()?;
    let target = dir.join(&scan.revision);
    if !complete(&target, &scan.files) {
        if target.exists() {
            fs::rename(&target, partial.path().join("damaged"))?;
        }
        fs::rename(&new, &target)?;
    }
    if let Err(e) = store::record(st, project_id, &scan.revision, &scan.label, &scan.files) {
        // Deleted while its files were read: leave no folder of a project that is gone.
        if st.store.project(project_id).is_err() {
            let _ = fs::remove_dir_all(store::design_dir(st, project_id));
        }
        return Err(e);
    }
    store::changed(st, project_id);
    store::state(st, project_id)
}

/// Whether a stored revision still has all its files, byte for byte.
fn complete(dir: &Path, files: &[StoredFile]) -> bool {
    store::manifest(dir).is_ok_and(|m| m == files) && files.iter().all(|f| fs::symlink_metadata(dir.join("files").join(&f.path)).is_ok_and(|m| m.is_file() && m.len() == f.bytes) && hash_file(&dir.join("files").join(&f.path)).is_ok_and(|h| h == f.sha256))
}

fn hash_file(p: &Path) -> std::io::Result<String> {
    let mut f = File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hex(h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

/// Files that an earlier revision has too take no space twice. Best effort: the copies are complete without it.
fn share_unchanged(revisions: &Path, new: &Path, files: &[StoredFile]) {
    let mut have: HashMap<String, PathBuf> = HashMap::new();
    for e in fs::read_dir(revisions).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(is_hash) {
            for f in store::manifest(&e.path()).unwrap_or_default() {
                have.insert(f.sha256, e.path().join("files").join(f.path));
            }
        }
    }
    for f in files {
        let Some(old) = have.get(&f.sha256) else { continue };
        // Only a copy that is still intact, or damage would spread to the new revision.
        let intact = hash_file(old).is_ok_and(|h| h == f.sha256);
        let link = new.join(&f.path).with_extension("council-link");
        if intact && !link.exists() && fs::hard_link(old, &link).is_ok() && fs::rename(&link, new.join(&f.path)).is_err() {
            let _ = fs::remove_file(&link);
        }
    }
}
