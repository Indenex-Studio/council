//! Artifacts: titled, versioned outputs (HTML, Markdown, code, SVG, Mermaid, CSV).
//! Metadata in SQLite; each version is an immutable file `…/artifacts/<id>/v<n>.<ext>`.

pub mod protocol;

use crate::store::{now_ms, Store};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use std::path::{Path, PathBuf};

pub const MAX_CONTENT_BYTES: usize = 5 * 1024 * 1024;
pub const KINDS: &[&str] = &["html", "md", "code", "svg", "mermaid", "csv"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Artifact {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub kind: String,
    pub lang: Option<String>,
    /// message | user | thread
    pub source_kind: String,
    pub source_id: Option<String>,
    pub chat_id: Option<String>,
    /// claude | codex | user
    pub author_backend: Option<String>,
    pub author_label: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub latest: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Version {
    pub n: i64,
    pub note: Option<String>,
    pub author: Option<String>,
    pub created_at: i64,
}

pub struct NewArtifact<'a> {
    pub project_id: Option<&'a str>,
    pub title: &'a str,
    pub kind: &'a str,
    pub lang: Option<&'a str>,
    pub source_kind: &'a str,
    pub source_id: Option<&'a str>,
    pub chat_id: Option<&'a str>,
    pub author_backend: Option<&'a str>,
    pub author_label: &'a str,
}

/// File extension for a version file.
pub fn extension(kind: &str, lang: Option<&str>) -> &'static str {
    match kind {
        "html" => "html",
        "md" => "md",
        "svg" => "svg",
        "mermaid" => "mmd",
        "csv" => "csv",
        _ => match lang.unwrap_or("") {
            "rust" | "rs" => "rs",
            "python" | "py" => "py",
            "javascript" | "js" => "js",
            "typescript" | "ts" => "ts",
            "tsx" => "tsx",
            "jsx" => "jsx",
            "json" => "json",
            "toml" => "toml",
            "yaml" | "yml" => "yaml",
            "bash" | "sh" | "shell" => "sh",
            "c" => "c",
            "cpp" | "c++" => "cpp",
            "go" => "go",
            "java" => "java",
            "css" => "css",
            "sql" => "sql",
            "svelte" => "svelte",
            "gdscript" | "gd" => "gd",
            "csharp" | "cs" => "cs",
            "lua" => "lua",
            _ => "txt",
        },
    }
}

/// Map a code fence's language to an artifact kind.
pub fn kind_for_fence(lang: &str) -> (&'static str, Option<String>) {
    match lang.to_ascii_lowercase().as_str() {
        "html" | "htm" => ("html", None),
        "svg" => ("svg", None),
        "mermaid" | "mmd" => ("mermaid", None),
        "csv" => ("csv", None),
        "md" | "markdown" => ("md", None),
        "" => ("code", None),
        l => ("code", Some(l.to_string())),
    }
}

fn validate(title: &str, kind: &str, lang: Option<&str>, content: &str) -> Result<()> {
    let t = title.trim();
    if t.is_empty() || t.chars().count() > 200 {
        bail!("Title must be 1 to 200 characters");
    }
    if !KINDS.contains(&kind) {
        bail!("Unknown artifact kind {kind:?}");
    }
    if let Some(l) = lang {
        if l.len() > 24 || !l.chars().all(|c| c.is_ascii_alphanumeric() || "+#-._".contains(c)) {
            bail!("Unexpected language name {l:?}");
        }
    }
    check_content(content)
}

fn check_content(content: &str) -> Result<()> {
    if content.len() > MAX_CONTENT_BYTES {
        bail!("Artifact is too large (over 5 MB)");
    }
    Ok(())
}

fn row(r: &Row) -> rusqlite::Result<Artifact> {
    Ok(Artifact {
        id: r.get(0)?,
        project_id: r.get(1)?,
        title: r.get(2)?,
        kind: r.get(3)?,
        lang: r.get(4)?,
        source_kind: r.get(5)?,
        source_id: r.get(6)?,
        chat_id: r.get(7)?,
        author_backend: r.get(8)?,
        author_label: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        latest: r.get(12)?,
    })
}
const COLS: &str = "a.id, a.project_id, a.title, a.kind, a.lang, a.source_kind, a.source_id, a.chat_id, a.author_backend, a.author_label, a.created_at, a.updated_at, (SELECT COALESCE(MAX(n), 0) FROM artifact_versions v WHERE v.artifact_id = a.id)";

/// Artifacts on disk and in the database. `root` is the folder for artifacts without a project;
/// project artifacts live under `projects/<id>/artifacts` (milestone 5).
pub struct Artifacts<'a> {
    pub store: &'a Store,
    pub data: &'a Path,
}

impl<'a> Artifacts<'a> {
    fn dir(&self, a: &Artifact) -> PathBuf {
        match &a.project_id {
            Some(p) => self.data.join("projects").join(p).join("artifacts").join(&a.id),
            None => self.data.join("artifacts").join(&a.id),
        }
    }

    pub fn create(&self, n: NewArtifact, content: &str) -> Result<Artifact> {
        validate(n.title, n.kind, n.lang, content)?;
        let id = uuid::Uuid::new_v4().to_string();
        let t = now_ms();
        let inserted = self.store.conn().execute(
            "INSERT INTO artifacts(id, project_id, title, kind, lang, source_kind, source_id, chat_id, author_backend, author_label, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11
             WHERE ?6 <> 'message' OR EXISTS (
                 SELECT 1 FROM messages m JOIN chats c ON c.id=m.chat_id
                 WHERE m.id=?7 AND c.id=?8 AND c.project_id IS ?2
             )",
            params![id, n.project_id, n.title.trim(), n.kind, n.lang, n.source_kind, n.source_id, n.chat_id, n.author_backend, n.author_label, t],
        )?;
        anyhow::ensure!(inserted == 1, "The artifact source changed. Reopen the chat before saving.");
        self.add_version(&id, content, Some("Created"), Some(n.author_label))?;
        self.get(&id)
    }

    pub fn get(&self, id: &str) -> Result<Artifact> {
        self.store
            .conn()
            .query_row(&format!("SELECT {COLS} FROM artifacts a WHERE a.id = ?1"), params![id], row)
            .optional()?
            .with_context(|| format!("no artifact with id {id}"))
    }

    pub fn list(&self, project_id: Option<&str>) -> Result<Vec<Artifact>> {
        let c = self.store.conn();
        let mut st = c.prepare(&format!("SELECT {COLS} FROM artifacts a WHERE a.project_id IS ?1 ORDER BY a.updated_at DESC"))?;
        let rows = st.query_map(params![project_id], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn versions(&self, id: &str) -> Result<Vec<Version>> {
        self.get(id)?;
        let c = self.store.conn();
        let mut st = c.prepare("SELECT n, note, author, created_at FROM artifact_versions WHERE artifact_id = ?1 ORDER BY n")?;
        let rows = st.query_map(params![id], |r| Ok(Version { n: r.get(0)?, note: r.get(1)?, author: r.get(2)?, created_at: r.get(3)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Versions are immutable: every change is a new file `v<n+1>`.
    pub fn add_version(&self, id: &str, content: &str, note: Option<&str>, author: Option<&str>) -> Result<i64> {
        check_content(content)?;
        let a = self.get(id)?;
        let n = a.latest + 1;
        let dir = self.dir(&a);
        crate::paths::private_dir(&dir)?;
        let path = dir.join(format!("v{n}.{}", extension(&a.kind, a.lang.as_deref())));
        if path.exists() {
            bail!("version {n} already exists");
        }
        std::fs::write(&path, content)?;
        let note = note.map(|s| s.chars().take(500).collect::<String>());
        let t = now_ms();
        let c = self.store.conn();
        c.execute(
            "INSERT INTO artifact_versions(artifact_id, n, path, note, author, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, n, path.to_string_lossy(), note, author, t],
        )?;
        c.execute("UPDATE artifacts SET updated_at = ?1 WHERE id = ?2", params![t, id])?;
        Ok(n)
    }

    pub fn version_path(&self, id: &str, n: i64) -> Result<PathBuf> {
        let a = self.get(id)?;
        let p: String = self
            .store
            .conn()
            .query_row("SELECT path FROM artifact_versions WHERE artifact_id = ?1 AND n = ?2", params![id, n], |r| r.get(0))
            .optional()?
            .with_context(|| format!("artifact has no version {n}"))?;
        // The stored path must still be inside this artifact's own folder.
        crate::paths::ensure_within(&self.dir(&a), Path::new(&p))
    }

    pub fn read(&self, id: &str, n: i64) -> Result<String> {
        Ok(std::fs::read_to_string(self.version_path(id, n)?)?)
    }

    pub fn rename(&self, id: &str, title: &str) -> Result<()> {
        let a = self.get(id)?;
        validate(title, &a.kind, a.lang.as_deref(), "")?;
        self.store.conn().execute("UPDATE artifacts SET title = ?1 WHERE id = ?2", params![title.trim(), id])?;
        Ok(())
    }

    /// Unified diff from version `a` to version `b`.
    pub fn diff(&self, id: &str, a: i64, b: i64) -> Result<String> {
        let (x, y) = (self.read(id, a)?, self.read(id, b)?);
        Ok(similar::TextDiff::from_lines(&x, &y).unified_diff().context_radius(3).header(&format!("v{a}"), &format!("v{b}")).to_string())
    }
}

/// A standalone copy for "Open in browser": the same no-network policy as the preview, as a meta tag.
pub fn standalone_html(content: &str) -> String {
    let meta = format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">", protocol::CSP);
    match content.find("<head>").or_else(|| content.find("<HEAD>")) {
        Some(i) => format!("{}{meta}{}", &content[..i + 6], &content[i + 6..]),
        None => format!("<!doctype html><head>{meta}</head>{content}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new<'a>(title: &'a str, kind: &'a str) -> NewArtifact<'a> {
        NewArtifact { project_id: None, title, kind, lang: None, source_kind: "user", source_id: None, chat_id: None, author_backend: Some("user"), author_label: "You" }
    }

    #[test]
    fn reply_artifacts_stay_private_when_the_chat_moves() {
        let t = tempfile::tempdir().unwrap();
        let store = Store::in_memory().unwrap();
        let arts = Artifacts { store: &store, data: t.path() };
        store.conn().execute("INSERT INTO projects(id,name,created_at) VALUES ('A','First',1),('B','Second',1)", []).unwrap();
        let chat = store.create_chat("group", "Context").unwrap();
        store.set_chat_project(&chat.id, "A").unwrap();
        let m = store.add_message(crate::store::NewMessage {
            chat_id: &chat.id, seat_id: None, speaker: "seat", label: "Seat", text: "private", status: "done", exchange: 0,
        }).unwrap();
        let save = |owner| arts.create(NewArtifact {
            source_kind: "message", project_id: owner, chat_id: Some(&chat.id), source_id: Some(&m.id),
            ..new("Reply", "md")
        }, "private");
        assert!(save(None).is_err());
        let a = save(Some("A")).unwrap();
        store.set_chat_project(&chat.id, "B").unwrap();
        assert!(save(Some("A")).is_err());
        assert!(arts.list(None).unwrap().is_empty());
        assert!(arts.list(Some("B")).unwrap().is_empty());
        assert!(arts.list(Some("A")).unwrap()[0].chat_id.is_none());
        assert_eq!(arts.read(&a.id, 1).unwrap(), "private");
    }

    #[test]
    fn versioning() {
        let t = tempfile::tempdir().unwrap();
        let store = Store::in_memory().unwrap();
        let arts = Artifacts { store: &store, data: t.path() };
        let a = arts.create(new("Page", "html"), "<p>one</p>").unwrap();
        assert_eq!(a.latest, 1);
        assert_eq!(arts.add_version(&a.id, "<p>two</p>\n", Some("edit"), Some("You")).unwrap(), 2);
        assert_eq!(arts.read(&a.id, 1).unwrap(), "<p>one</p>");
        assert_eq!(arts.read(&a.id, 2).unwrap(), "<p>two</p>\n");
        assert!(arts.read(&a.id, 3).is_err());
        let vs = arts.versions(&a.id).unwrap();
        assert_eq!(vs.iter().map(|v| v.n).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(vs[1].note.as_deref(), Some("edit"));
        let p1 = arts.version_path(&a.id, 1).unwrap();
        assert!(p1.ends_with(format!("artifacts/{}/v1.html", a.id)));
        let d = arts.diff(&a.id, 1, 2).unwrap();
        assert!(d.contains("-<p>one</p>") && d.contains("+<p>two</p>"), "{d}");
        assert_eq!(arts.list(None).unwrap().len(), 1);
        arts.rename(&a.id, "New").unwrap();
        assert_eq!(arts.get(&a.id).unwrap().title, "New");
    }

    #[test]
    fn validation_and_limits() {
        let t = tempfile::tempdir().unwrap();
        let store = Store::in_memory().unwrap();
        let arts = Artifacts { store: &store, data: t.path() };
        assert!(arts.create(new("", "html"), "x").is_err());
        assert!(arts.create(new("x", "exe"), "x").is_err());
        let mut n = new("x", "code");
        n.lang = Some("rust; rm -rf");
        assert!(arts.create(n, "x").is_err());
        assert!(arts.create(new("x", "md"), &"x".repeat(MAX_CONTENT_BYTES + 1)).is_err());
        assert!(arts.get("missing").is_err());
        assert!(arts.versions("missing").is_err());
    }

    #[test]
    fn tampered_paths_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let store = Store::in_memory().unwrap();
        let arts = Artifacts { store: &store, data: t.path() };
        let a = arts.create(new("x", "md"), "hi").unwrap();
        std::fs::write(t.path().join("secret.txt"), "s").unwrap();
        store.conn().execute("UPDATE artifact_versions SET path = ?1", params![t.path().join("secret.txt").to_string_lossy()]).unwrap();
        assert!(arts.read(&a.id, 1).is_err());
    }

    #[test]
    fn kinds_and_extensions() {
        assert_eq!(kind_for_fence("HTML"), ("html", None));
        assert_eq!(kind_for_fence("rust"), ("code", Some("rust".into())));
        assert_eq!(kind_for_fence("mermaid"), ("mermaid", None));
        assert_eq!(extension("code", Some("rust")), "rs");
        assert_eq!(extension("code", Some("weird")), "txt");
        assert_eq!(extension("mermaid", None), "mmd");
    }

    #[test]
    fn standalone_html_gets_the_policy() {
        let h = standalone_html("<html><head><title>x</title></head><body></body></html>");
        assert!(h.starts_with("<html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'"));
        assert!(standalone_html("<p>bare</p>").contains("Content-Security-Policy"));
    }
}
