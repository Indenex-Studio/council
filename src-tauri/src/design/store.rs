//! What a project's Design Studio holds: the stored revisions (files under `projects/<id>/design/revisions`,
//! never changed after an import) and the entries people write (in the database, so they are backed up).

use super::{import, DesignState, Entry, NewEntry, Revision, StoredFile};
use crate::state::AppState;
use crate::store::now_ms;
use anyhow::{bail, ensure, Context, Result};
use base64::Engine as _;
use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_ENTRY: usize = 64 * 1024;
/// The window gets a picture or video as one text, so a larger one would stall it.
pub(super) const MAX_MEDIA: u64 = 64 * 1024 * 1024;
const MAX_TEXTS: u64 = 128 * 1024 * 1024;

pub(super) fn design_dir(st: &AppState, project_id: &str) -> PathBuf {
    st.paths.projects().join(project_id).join("design")
}

pub(super) fn revisions_dir(st: &AppState, project_id: &str) -> PathBuf {
    design_dir(st, project_id).join("revisions")
}

pub(super) fn changed(st: &AppState, project_id: &str) {
    crate::chats::emit_raw(st, "design-changed", serde_json::json!({"project_id": project_id}));
}

/// The files a revision's folder says it has.
pub(super) fn manifest(dir: &Path) -> Result<Vec<StoredFile>> {
    let text = std::fs::read(dir.join("manifest.json")).context("The copies of this revision are missing. Import the folder again.")?;
    serde_json::from_slice(&text).context("The copies of this revision are damaged. Import the folder again.")
}

pub fn state(st: &AppState, project_id: &str) -> Result<DesignState> {
    st.store.project(project_id)?;
    let c = st.store.conn();
    let row: Option<(bool, Option<String>)> = c
        .query_row("SELECT enabled, current FROM design_projects WHERE project_id = ?1", [project_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (enabled, current) = row.unwrap_or_default();
    let mut revisions: Vec<Revision> = c
        .prepare("SELECT id, label, imported_at, files, bytes FROM design_revisions WHERE project_id = ?1 ORDER BY imported_at DESC, rowid DESC")?
        .query_map([project_id], |r| {
            Ok(Revision { id: r.get(0)?, label: r.get(1)?, imported_at: r.get(2)?, files: r.get::<_, i64>(3)? as usize, bytes: r.get::<_, i64>(4)? as u64 })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let entries = c
        .prepare(&format!("SELECT {COLS} FROM design_entries WHERE project_id = ?1 ORDER BY created_at DESC, rowid DESC"))?
        .query_map([project_id], entry_row)?
        .collect::<rusqlite::Result<_>>()?;
    drop(c);
    // A restored backup has the rows but not the copies of the files.
    let dir = revisions_dir(st, project_id);
    revisions.retain(|r| dir.join(&r.id).join("manifest.json").is_file());
    let current = current.filter(|id| revisions.iter().any(|r| &r.id == id));
    Ok(DesignState { enabled, current, revisions, entries })
}

pub fn enable(st: &AppState, project_id: &str, enabled: bool) -> Result<DesignState> {
    st.store.project(project_id)?;
    st.store.conn().execute(
        "INSERT INTO design_projects(project_id, enabled) VALUES (?1, ?2) ON CONFLICT(project_id) DO UPDATE SET enabled = ?2",
        params![project_id, enabled],
    )?;
    changed(st, project_id);
    state(st, project_id)
}

/// Record a revision whose files are in place, and open it. A revision that is already there keeps its label and date.
pub(super) fn record(st: &AppState, project_id: &str, id: &str, label: &str, files: &[StoredFile]) -> Result<()> {
    let mut c = st.store.conn();
    let tx = c.transaction()?;
    tx.execute(
        "INSERT INTO design_revisions(project_id, id, label, imported_at, files, bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(project_id, id) DO NOTHING",
        params![project_id, id, label, now_ms(), files.len() as i64, files.iter().map(|f| f.bytes).sum::<u64>() as i64],
    )?;
    tx.execute(
        "INSERT INTO design_projects(project_id, current) VALUES (?1, ?2) ON CONFLICT(project_id) DO UPDATE SET current = ?2",
        params![project_id, id],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn switch(st: &AppState, project_id: &str, revision: &str) -> Result<DesignState> {
    files(st, project_id, revision)?;
    st.store.conn().execute("UPDATE design_projects SET current = ?2 WHERE project_id = ?1", params![project_id, revision])?;
    changed(st, project_id);
    state(st, project_id)
}

pub fn clear(st: &AppState, project_id: &str) -> Result<DesignState> {
    st.store.project(project_id)?;
    let _running = import::Running::start(project_id)?;
    {
        let mut c = st.store.conn();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM design_revisions WHERE project_id = ?1", [project_id])?;
        tx.execute("UPDATE design_projects SET current = NULL WHERE project_id = ?1", [project_id])?;
        tx.commit()?;
    }
    let removed = std::fs::remove_dir_all(revisions_dir(st, project_id));
    changed(st, project_id);
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context("Some copies couldn't be removed"),
        _ => state(st, project_id),
    }
}

/// The folder of a revision of this project. Never one of another project.
fn revision_dir(st: &AppState, project_id: &str, revision: &str) -> Result<PathBuf> {
    let known: bool = st.store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM design_revisions WHERE project_id = ?1 AND id = ?2)",
        params![project_id, revision],
        |r| r.get(0),
    )?;
    ensure!(known && import::is_hash(revision), "This project has no such revision");
    Ok(revisions_dir(st, project_id).join(revision))
}

pub fn files(st: &AppState, project_id: &str, revision: &str) -> Result<Vec<StoredFile>> {
    manifest(&revision_dir(st, project_id, revision)?)
}

fn listed<'a>(files: &'a [StoredFile], path: &str) -> Result<&'a StoredFile> {
    files.iter().find(|f| f.path == path).with_context(|| format!("This revision has no file {path:?}"))
}

/// One stored file's bytes, checked against what was imported.
fn read(dir: &Path, f: &StoredFile) -> Result<Vec<u8>> {
    let damaged = || format!("Council's copy of {} is missing or damaged. Import the folder again.", f.path);
    let root = import::open_dir(&dir.join("files")).with_context(damaged)?;
    let mut bytes = Vec::with_capacity(f.bytes as usize);
    import::open_in(&root, &f.path).with_context(damaged)?.take(f.bytes + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == f.bytes && import::sha256(&bytes) == f.sha256, damaged());
    Ok(bytes)
}

pub fn texts(st: &AppState, project_id: &str, revision: &str, paths: &[String]) -> Result<Vec<String>> {
    let dir = revision_dir(st, project_id, revision)?;
    let files = manifest(&dir)?;
    let by_path: std::collections::HashMap<&str, &StoredFile> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut wanted = Vec::with_capacity(paths.len().min(files.len()));
    let mut total = 0;
    for p in paths {
        let f = *by_path.get(p.as_str()).with_context(|| format!("This revision has no file {p:?}"))?;
        ensure!(matches!(f.kind.as_str(), "json" | "csv" | "markdown"), "{p} isn't a text");
        total += f.bytes;
        ensure!(total <= MAX_TEXTS, "These texts are too large to open together");
        wanted.push(f);
    }
    wanted
        .into_iter()
        .map(|f| {
            let text = String::from_utf8(read(&dir, f)?).with_context(|| format!("{} isn't UTF-8 text", f.path))?;
            // A byte order mark is no part of the text, and JSON.parse trips over it.
            Ok(text.strip_prefix('\u{feff}').map(String::from).unwrap_or(text))
        })
        .collect()
}

/// A stored picture or video as text, for a paired device and for videos.
pub fn media(st: &AppState, project_id: &str, revision: &str, path: &str) -> Result<String> {
    let (mime, bytes) = media_bytes(st, project_id, revision, path)?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Its type and bytes, checked against what was imported.
pub fn media_bytes(st: &AppState, project_id: &str, revision: &str, path: &str) -> Result<(&'static str, Vec<u8>)> {
    let dir = revision_dir(st, project_id, revision)?;
    let files = manifest(&dir)?;
    let f = listed(&files, path)?;
    ensure!(matches!(f.kind.as_str(), "image" | "video"), "{path} isn't a picture or video");
    ensure!(f.bytes <= MAX_MEDIA, "{path} is larger than {} MB, too large to show in Council. Open the original file instead.", MAX_MEDIA >> 20);
    let mime = import::type_of(path).context("Unknown file type")?.mime;
    Ok((mime, read(&dir, f)?))
}

// ---- entries ---------------------------------------------------------------------------------------

const COLS: &str = "id, kind, subject, revision, data, by_name, created_at, updated_at";

fn entry_row(r: &rusqlite::Row) -> rusqlite::Result<Entry> {
    let data: String = r.get(4)?;
    Ok(Entry {
        id: r.get(0)?,
        kind: r.get(1)?,
        subject: r.get(2)?,
        revision: r.get(3)?,
        data: serde_json::from_str(&data).unwrap_or(Value::Null),
        by: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn check(e: &NewEntry) -> Result<String> {
    ensure!(e.data.is_object(), "The entry has no content");
    ensure!(e.subject.as_ref().is_none_or(|s| !s.is_empty() && s.len() <= 1024), "The entry's subject is not valid");
    ensure!(e.revision.len() <= 128, "The entry's revision is not valid");
    let one_of = |key: &str, allowed: &[&str]| e.data[key].as_str().is_some_and(|v| allowed.contains(&v));
    match e.kind.as_str() {
        "note" => ensure!(e.data["text"].as_str().is_some_and(|t| !t.trim().is_empty()), "The note is empty"),
        "decision" => ensure!(
            one_of("verdict", &["approve", "revise", "reject", "defer"]) && one_of("scope", &["concept", "design", "in-game"]) && e.data["reason"].is_string(),
            "The decision is incomplete"
        ),
        "preset" => ensure!(
            e.data["name"].as_str().is_some_and(|t| !t.trim().is_empty()) && one_of("tool", &["library", "progression", "economy"]),
            "The preset needs a name"
        ),
        "stage" => ensure!(one_of("stage", &["Concept", "Design", "Development", "Playtest", "Released"]), "Unknown stage"),
        _ => bail!("Unknown kind of entry"),
    }
    let data = e.data.to_string();
    ensure!(data.len() <= MAX_ENTRY, "This is too long. Council stores up to 64 KB per entry.");
    Ok(data)
}

pub fn save_entry(st: &AppState, project_id: &str, e: NewEntry) -> Result<Entry> {
    st.store.project(project_id)?;
    let data = check(&e)?;
    let by = st.settings().user_name;
    let now = now_ms();
    let saved = {
        let mut c = st.store.conn();
        let tx = c.transaction()?;
        let id = match &e.id {
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO design_entries(id, project_id, kind, subject, revision, data, by_name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![id, project_id, e.kind, e.subject, e.revision, data, by, now],
                )?;
                id
            }
            Some(id) => {
                let kind = kind_of(&tx, project_id, id)?;
                ensure!(kind != "decision", "Decisions can't be changed. Add a new one that replaces it.");
                ensure!(kind == e.kind, "An entry can't become another kind");
                tx.execute(
                    "UPDATE design_entries SET subject = ?3, revision = ?4, data = ?5, by_name = ?6, updated_at = ?7 WHERE id = ?1 AND project_id = ?2 AND kind != 'decision'",
                    params![id, project_id, e.subject, e.revision, data, by, now],
                )?;
                id.clone()
            }
        };
        let saved = tx.query_row(&format!("SELECT {COLS} FROM design_entries WHERE id = ?1"), [&id], entry_row)?;
        tx.commit()?;
        saved
    };
    changed(st, project_id);
    Ok(saved)
}

fn kind_of(c: &rusqlite::Connection, project_id: &str, id: &str) -> Result<String> {
    c.query_row("SELECT kind FROM design_entries WHERE id = ?1 AND project_id = ?2", params![id, project_id], |r| r.get(0))
        .optional()?
        .context("This project has no such entry")
}

pub fn delete_entry(st: &AppState, project_id: &str, id: &str) -> Result<()> {
    {
        let c = st.store.conn();
        ensure!(kind_of(&c, project_id, id)? != "decision", "Decisions can't be deleted. Add a new one that replaces it.");
        c.execute("DELETE FROM design_entries WHERE id = ?1 AND project_id = ?2 AND kind != 'decision'", params![id, project_id])?;
    }
    changed(st, project_id);
    Ok(())
}

/// An export goes only to a text file that the person chose, never into Council's own folders.
pub fn export(st: &AppState, path: &Path, text: &str) -> Result<()> {
    let plain = path.is_absolute() && !path.components().any(|c| matches!(c, std::path::Component::ParentDir));
    let known = path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["md", "json", "csv"].contains(&e.to_ascii_lowercase().as_str()));
    if !plain || !known {
        bail!("Pick a full path that ends in .md, .json or .csv");
    }
    let folder = path.parent().context("Pick a full path")?.canonicalize().context("That folder doesn't exist")?;
    let own = |dir: &Path| dir.canonicalize().is_ok_and(|d| folder.starts_with(d));
    if own(&st.paths.data) || own(&st.paths.config) {
        bail!("Pick a folder outside Council's own data");
    }
    if text.len() > 16 * 1024 * 1024 {
        bail!("This export is too large");
    }
    std::fs::write(path, text)?;
    Ok(())
}
