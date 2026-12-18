//! Knowledge: what a project has learned and decided, in small searchable entries.
//!
//! Kinds: `decision`, `design`, `work` (a worker's finished work), `review`, `signoff`, `note`,
//! `summary` (a saved chat summary) and `doc` (a section of the repo's own docs, which stay the
//! source of truth; Council only indexes them). Entries with a `dedupe` key are upserted, so automatic
//! capture never duplicates.

use super::{now_ms, Store};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

pub const KINDS: &[&str] = &["decision", "design", "work", "review", "signoff", "note", "summary", "doc"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    /// Where it came from: "thread", "decision", "chat", "message", "file", "user", "coordinator".
    pub source_kind: Option<String>,
    pub source_id: Option<String>,
    pub source_url: Option<String>,
    pub by_label: String,
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

const COLS: &str = "id, project_id, kind, title, body, tags, source_kind, source_id, source_url, by_label, pinned, created_at, updated_at";

fn row(r: &Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        project_id: r.get(1)?,
        kind: r.get(2)?,
        title: r.get(3)?,
        body: r.get(4)?,
        tags: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
        source_kind: r.get(6)?,
        source_id: r.get(7)?,
        source_url: r.get(8)?,
        by_label: r.get(9)?,
        pinned: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

#[derive(Debug, Clone, Default)]
pub struct NewEntry<'a> {
    pub project_id: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub tags: Vec<String>,
    pub source_kind: Option<&'a str>,
    pub source_id: Option<&'a str>,
    pub source_url: Option<&'a str>,
    pub by_label: &'a str,
    /// Same key = same entry (updated in place).
    pub dedupe: Option<String>,
}

/// One search result: a knowledge entry, or a message in a chat or worker thread.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    /// "entry", "message" (Ask/group chat) or "item" (project chat or worker).
    pub source: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    /// With the matched words wrapped in ⟦ ⟧.
    pub snippet: String,
    /// The chat or thread to open for messages and items.
    pub parent_id: Option<String>,
    pub at: i64,
}

/// A user's words → an FTS5 query: every word must match, as a prefix. Quotes and operators are
/// dropped, so nothing the user types can break the query.
pub fn fts_query(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .take(12)
        .map(|w| format!("\"{}\"*", w.to_lowercase()))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

const STOP: &[&str] = &["the", "and", "for", "are", "was", "what", "how", "why", "when", "where", "who", "which", "does", "did", "do", "is", "it", "its", "we", "our", "us", "you", "a", "an", "of", "to", "in", "on", "at", "by", "with", "about", "should", "would", "could", "can", "be", "this", "that", "there", "have", "has", "any", "or", "not", "from", "as", "use", "i", "my"];

/// A question → an FTS5 query where any meaningful word may match (ranked by how well).
pub fn fts_query_any(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(|w| w.to_lowercase())
        .filter(|w| w.len() > 1 && !STOP.contains(&w.as_str()))
        .take(16)
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" OR "))
}

impl Store {
    /// The entries that best match a question (any of its words), best first.
    pub fn relevant_entries(&self, project_id: &str, question: &str, limit: i64) -> Result<Vec<Entry>> {
        let Some(fq) = fts_query_any(question) else { return Ok(vec![]) };
        let c = self.conn();
        let cols = COLS.split(", ").map(|c| format!("k.{c}")).collect::<Vec<_>>().join(", ");
        let mut st = c.prepare(&format!("SELECT {cols} FROM knowledge_fts JOIN knowledge k ON k.rowid = knowledge_fts.rowid WHERE knowledge_fts MATCH ?1 AND k.project_id = ?2 ORDER BY bm25(knowledge_fts, 8.0, 1.0, 4.0) LIMIT ?3"))?;
        let v = st.query_map(params![fq, project_id, limit], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Add an entry, or update the one with the same dedupe key (keeping its id, pin and creation time).
    pub fn upsert_entry(&self, e: NewEntry) -> Result<Entry> {
        anyhow::ensure!(KINDS.contains(&e.kind), "kind must be one of {}", KINDS.join(", "));
        let title: String = e.title.trim().chars().take(200).collect();
        anyhow::ensure!(!title.is_empty(), "An entry needs a title");
        let body: String = e.body.trim().chars().take(20_000).collect();
        let tags: Vec<String> = e.tags.iter().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty() && t.len() <= 40).take(12).collect();
        let now = now_ms();
        let c = self.conn();
        let existing: Option<String> = match &e.dedupe {
            Some(k) => c.query_row("SELECT id FROM knowledge WHERE dedupe = ?1", [k], |r| r.get(0)).optional()?,
            None => None,
        };
        let id = match existing {
            Some(id) => {
                c.execute(
                    "UPDATE knowledge SET kind=?2, title=?3, body=?4, tags=?5, source_kind=?6, source_id=?7, source_url=?8, by_label=?9, updated_at=?10 WHERE id=?1",
                    params![id, e.kind, title, body, serde_json::to_string(&tags)?, e.source_kind, e.source_id, e.source_url, e.by_label, now],
                )?;
                id
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                c.execute(
                    &format!("INSERT INTO knowledge({COLS}, dedupe) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?11, ?12)"),
                    params![id, e.project_id, e.kind, title, body, serde_json::to_string(&tags)?, e.source_kind, e.source_id, e.source_url, e.by_label, now, e.dedupe],
                )?;
                id
            }
        };
        drop(c);
        self.entry(&id)
    }

    pub fn entry(&self, id: &str) -> Result<Entry> {
        self.conn().query_row(&format!("SELECT {COLS} FROM knowledge WHERE id = ?1"), [id], row).optional()?.with_context(|| format!("no knowledge entry {id}"))
    }

    /// A project's entries, pinned first then newest; optionally one kind.
    pub fn entries(&self, project_id: &str, kind: Option<&str>, limit: i64) -> Result<Vec<Entry>> {
        let c = self.conn();
        let mut q = c.prepare(&format!("SELECT {COLS} FROM knowledge WHERE project_id = ?1 AND (?2 IS NULL OR kind = ?2) ORDER BY pinned DESC, updated_at DESC LIMIT ?3"))?;
        let v = q.query_map(params![project_id, kind, limit], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Everything but repo docs (decisions, work, notes …), pinned first, then newest.
    pub fn recent_entries(&self, project_id: &str, limit: i64) -> Result<Vec<Entry>> {
        let c = self.conn();
        let mut q = c.prepare(&format!("SELECT {COLS} FROM knowledge WHERE project_id = ?1 AND kind != 'doc' ORDER BY pinned DESC, updated_at DESC LIMIT ?2"))?;
        let v = q.query_map(params![project_id, limit], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Indexed repo files with their number of sections.
    pub fn doc_file_counts(&self, project_id: &str) -> Result<Vec<(String, i64)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT COALESCE(source_id, ''), COUNT(*) FROM knowledge WHERE project_id = ?1 AND kind = 'doc' GROUP BY source_id ORDER BY source_id")?;
        let v = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// One repo file's sections, in document order.
    pub fn file_entries(&self, project_id: &str, path: &str) -> Result<Vec<Entry>> {
        let c = self.conn();
        let mut q = c.prepare(&format!("SELECT {COLS} FROM knowledge WHERE project_id = ?1 AND kind = 'doc' AND source_id = ?2 ORDER BY rowid"))?;
        let v = q.query_map(params![project_id, path], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// How many entries of each kind a project has.
    pub fn entry_counts(&self, project_id: &str) -> Result<Vec<(String, i64)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT kind, COUNT(*) FROM knowledge WHERE project_id = ?1 GROUP BY kind")?;
        let v = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn update_entry(&self, id: &str, title: &str, body: &str, tags: &[String], pinned: bool) -> Result<Entry> {
        let title: String = title.trim().chars().take(200).collect();
        anyhow::ensure!(!title.is_empty(), "An entry needs a title");
        let tags: Vec<String> = tags.iter().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).take(12).collect();
        self.conn().execute("UPDATE knowledge SET title=?2, body=?3, tags=?4, pinned=?5, updated_at=?6 WHERE id=?1", params![id, title, body.trim(), serde_json::to_string(&tags)?, pinned, now_ms()])?;
        self.entry(id)
    }

    pub fn delete_entry(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM knowledge WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Delete a project's entries whose dedupe key starts with `prefix` and isn't in `keep`
    /// (repo docs that were removed or renamed).
    pub fn prune_entries(&self, project_id: &str, prefix: &str, keep: &[String]) -> Result<usize> {
        let c = self.conn();
        let keys: Vec<String> = c
            .prepare("SELECT dedupe FROM knowledge WHERE project_id = ?1 AND dedupe LIKE ?2 || '%'")?
            .query_map(params![project_id, prefix], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut n = 0;
        for k in keys.iter().filter(|k| !keep.contains(k)) {
            n += c.execute("DELETE FROM knowledge WHERE dedupe = ?1", [k])?;
        }
        Ok(n)
    }

    /// Indexed repo files and their modification times.
    pub fn indexed_files(&self, project_id: &str) -> Result<std::collections::HashMap<String, i64>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT path, mtime FROM knowledge_files WHERE project_id = ?1")?;
        let v = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Replace one repo file's sections (dedupe keys `doc:<path>#…`) and record its mtime, atomically.
    pub fn replace_file_entries(&self, project_id: &str, path: &str, mtime: i64, sections: &[(String, String)]) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM knowledge WHERE project_id = ?1 AND dedupe LIKE ?2", params![project_id, format!("doc:{path}#%")])?;
        let now = now_ms();
        for (i, (title, body)) in sections.iter().enumerate() {
            let top = path.split('/').next().unwrap_or("").to_string();
            let tags = serde_json::to_string(&[if path.contains('/') { top } else { "root".to_string() }])?;
            tx.execute(
                &format!("INSERT INTO knowledge({COLS}, dedupe) VALUES (?1, ?2, 'doc', ?3, ?4, ?5, 'file', ?6, NULL, 'Repo', 0, ?7, ?7, ?8)"),
                params![uuid::Uuid::new_v4().to_string(), project_id, title, body, tags, path, now, format!("doc:{path}#{i}")],
            )?;
        }
        tx.execute("INSERT INTO knowledge_files(project_id, path, mtime) VALUES (?1, ?2, ?3) ON CONFLICT(project_id, path) DO UPDATE SET mtime = ?3", params![project_id, path, mtime])?;
        tx.commit()?;
        Ok(())
    }

    /// Forget a repo file that's gone.
    pub fn forget_file(&self, project_id: &str, path: &str) -> Result<()> {
        let c = self.conn();
        c.execute("DELETE FROM knowledge WHERE project_id = ?1 AND dedupe LIKE ?2", params![project_id, format!("doc:{path}#%")])?;
        c.execute("DELETE FROM knowledge_files WHERE project_id = ?1 AND path = ?2", params![project_id, path])?;
        Ok(())
    }

    /// Search a project's knowledge entries (ranked) and its chats and worker threads (newest first).
    pub fn search(&self, project_id: &str, q: &str, limit: i64) -> Result<Vec<Hit>> {
        let mut hits = vec![];
        let Some(fq) = fts_query(q) else { return Ok(hits) };
        let c = self.conn();
        let mut st = c.prepare(
            "SELECT k.id, k.kind, k.title, snippet(knowledge_fts, -1, '⟦', '⟧', '…', 24), k.updated_at
             FROM knowledge_fts JOIN knowledge k ON k.rowid = knowledge_fts.rowid
             WHERE knowledge_fts MATCH ?1 AND k.project_id = ?2
             ORDER BY bm25(knowledge_fts, 8.0, 1.0, 4.0) - k.pinned * 2 LIMIT ?3",
        )?;
        hits.extend(
            st.query_map(params![fq, project_id, limit], |r| Ok(Hit { source: "entry".into(), id: r.get(0)?, kind: r.get(1)?, title: r.get(2)?, snippet: r.get(3)?, parent_id: None, at: r.get(4)? }))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
        // Chats and worker threads: plain matching on the longest word, newest first.
        let word = q.split_whitespace().max_by_key(|w| w.len()).unwrap_or("").to_lowercase();
        if word.len() >= 3 {
            let like = format!("%{}%", word.replace(['%', '_'], ""));
            let mut st = c.prepare(
                "SELECT i.id, t.kind, t.title, i.text, i.created_at, t.id FROM thread_items i JOIN threads t ON t.id = i.thread_id
                 WHERE t.project_id = ?1 AND i.kind IN ('user', 'assistant', 'note') AND lower(i.text) LIKE ?2 ORDER BY i.created_at DESC LIMIT ?3",
            )?;
            hits.extend(
                st.query_map(params![project_id, like, limit / 2], |r| {
                    let kind: String = r.get(1)?;
                    Ok(Hit { source: "item".into(), id: r.get(0)?, kind: if kind == "worker" { "worker".into() } else { "project chat".into() }, title: r.get(2)?, snippet: around(&r.get::<_, String>(3)?, &word), parent_id: Some(r.get(5)?), at: r.get(4)? })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            );
            let mut st = c.prepare(
                "SELECT m.id, c.title, m.text, m.created_at, c.id FROM messages m JOIN chats c ON c.id = m.chat_id
                 WHERE c.project_id = ?1 AND lower(m.text) LIKE ?2 ORDER BY m.created_at DESC LIMIT ?3",
            )?;
            hits.extend(
                st.query_map(params![project_id, like, limit / 2], |r| Ok(Hit { source: "message".into(), id: r.get(0)?, kind: "group chat".into(), title: r.get(1)?, snippet: around(&r.get::<_, String>(2)?, &word), parent_id: Some(r.get(4)?), at: r.get(3)? }))?
                    .collect::<rusqlite::Result<Vec<_>>>()?,
            );
        }
        Ok(hits)
    }
}

/// ~160 characters of `text` around the first match of `word`, with the match marked.
fn around(text: &str, word: &str) -> String {
    let lower = text.to_lowercase();
    let Some(pos) = lower.find(word) else { return text.chars().take(160).collect() };
    let chars: Vec<char> = text.chars().collect();
    let start_c = lower[..pos].chars().count();
    let wlen = word.chars().count();
    let from = start_c.saturating_sub(70);
    let to = (start_c + wlen + 90).min(chars.len());
    let pre: String = chars[from..start_c].iter().collect();
    let hit: String = chars[start_c..start_c + wlen].iter().collect();
    let post: String = chars[start_c + wlen..to].iter().collect();
    format!("{}{pre}⟦{hit}⟧{post}{}", if from > 0 { "…" } else { "" }, if to < chars.len() { "…" } else { "" }).replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (Store, String) {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        (s, p.id)
    }

    #[test]
    fn upsert_search_and_prune() {
        let (s, p) = store();
        let e = s.upsert_entry(NewEntry { project_id: &p, kind: "decision", title: "Use Godot 4 networking", body: "We chose ENet over WebSockets for the MMO server.", tags: vec!["Networking".into()], by_label: "You", dedupe: Some("decision:1".into()), ..Default::default() }).unwrap();
        assert_eq!(e.tags, ["networking"]);
        let again = s.upsert_entry(NewEntry { project_id: &p, kind: "decision", title: "Use Godot 4 networking", body: "ENet, final.", by_label: "You", dedupe: Some("decision:1".into()), ..Default::default() }).unwrap();
        assert_eq!(again.id, e.id, "same key, same entry");
        s.upsert_entry(NewEntry { project_id: &p, kind: "note", title: "Combat feel", body: "Hit-stop of 60 ms feels right.", by_label: "You", ..Default::default() }).unwrap();
        let hits = s.search(&p, "enet", 20).unwrap();
        assert_eq!(hits.len(), 1, "the old body was replaced in the index too: {hits:?}");
        assert!(hits[0].snippet.contains("⟦ENet⟧"));
        assert_eq!(s.search(&p, "netw", 20).unwrap().len(), 1, "prefix match");
        assert_eq!(s.search(&p, "\" OR * (", 20).unwrap().len(), 0, "operators can't break the query");
        assert!(s.search(&p, "combat hit", 20).unwrap().iter().any(|h| h.title == "Combat feel"));
        assert_eq!(s.entries(&p, None, 50).unwrap().len(), 2);
        s.upsert_entry(NewEntry { project_id: &p, kind: "doc", title: "README › Build", body: "cargo build", by_label: "Repo", dedupe: Some("doc:README.md#0".into()), ..Default::default() }).unwrap();
        s.upsert_entry(NewEntry { project_id: &p, kind: "doc", title: "OLD › Gone", body: "x", by_label: "Repo", dedupe: Some("doc:OLD.md#0".into()), ..Default::default() }).unwrap();
        assert_eq!(s.prune_entries(&p, "doc:", &["doc:README.md#0".into()]).unwrap(), 1);
        assert_eq!(s.entries(&p, Some("doc"), 50).unwrap().len(), 1);
        let pinned = s.update_entry(&e.id, "Networking: ENet", "ENet.", &["net".into()], true).unwrap();
        assert_eq!(s.entries(&p, None, 50).unwrap()[0].id, pinned.id, "pinned first");
        assert!(s.upsert_entry(NewEntry { project_id: &p, kind: "bogus", title: "x", by_label: "x", ..Default::default() }).is_err());
        // Many newer doc sections must not push notes out of Recent.
        for i in 0..50 {
            s.upsert_entry(NewEntry { project_id: &p, kind: "doc", title: &format!("D › {i}"), body: "x", by_label: "Repo", source_kind: Some("file"), source_id: Some("D.md"), dedupe: Some(format!("doc:D.md#{i}")), ..Default::default() }).unwrap();
        }
        let recent = s.recent_entries(&p, 3).unwrap();
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().all(|e| e.kind != "doc"));
        assert_eq!(s.doc_file_counts(&p).unwrap(), vec![("".to_string(), 1), ("D.md".to_string(), 50)]);
    }

    #[test]
    fn snippets_around_matches() {
        assert_eq!(around("short text here", "text"), "short ⟦text⟧ here");
        let long = format!("{} needle {}", "a ".repeat(100), "b ".repeat(100));
        let s = around(&long, "needle");
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("⟦needle⟧"));
        assert_eq!(fts_query("hello, world!").unwrap(), "\"hello\"* \"world\"*");
        assert_eq!(fts_query("  ** "), None);
        assert_eq!(fts_query_any("How do we handle the server tick?").unwrap(), "\"handle\"* OR \"server\"* OR \"tick\"*");
    }
}
