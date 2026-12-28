//! The parking lot: side ideas, tangents and loose ends from conversations, on a small board
//! (parked → next → doing → done). Each card can point back at the message it came from.
//! What the categories mean and what may create a card: docs/parking-lot.md.

use super::{now_ms, Store};
use crate::parking::evidence;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::Serialize;
use std::collections::HashSet;

pub const PARK_STATUSES: &[&str] = &["parked", "next", "doing", "done", "dropped"];
/// The user proposed it in their own words, or saved it by hand.
pub const MINE: &str = "mine";
/// A request of the user's, or a promise made to them, that seems to have been overlooked.
pub const MISSED: &str = "missed";
/// From before categories, and not certain to be the user's.
pub const LEGACY: &str = "legacy";

/// Additive and outside the numbered migrations, so an older Council still opens the file. Every
/// start also files cards that have no category yet, which such an older Council may have added.
/// Only a hand-saved card carries the user's name. The rest had one of these labels.
pub(super) fn init(c: &Connection) -> Result<()> {
    let tx = c.unchecked_transaction()?;
    tx.execute_batch("
        CREATE TABLE IF NOT EXISTS human_sends(
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS park_deleted(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            title TEXT NOT NULL, source_item TEXT, evidence TEXT, category TEXT, at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS park_deleted_project ON park_deleted(project_id);
        -- The project a group chat belonged to when each message was written. The chat can move on.
        CREATE TABLE IF NOT EXISTS message_projects(
            id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            project_id TEXT
        );
        CREATE TRIGGER IF NOT EXISTS message_project AFTER INSERT ON messages BEGIN
            INSERT OR IGNORE INTO message_projects SELECT NEW.id, project_id FROM chats WHERE id = NEW.chat_id;
        END;")?;
    let has = |column: &str| tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('parked') WHERE name=?1)", [column], |r| r.get::<_, bool>(0));
    if !has("evidence")? {
        tx.execute_batch("ALTER TABLE parked ADD COLUMN evidence TEXT;")?;
    }
    if !has("category")? {
        // Ideas and the index shared one cursor until now. Each goes on from there on its own.
        tx.execute_batch("ALTER TABLE parked ADD COLUMN category TEXT;
            INSERT OR IGNORE INTO park_scans SELECT 'ideas:' || source_id, scanned_to, scanned_at FROM park_scans;")?;
    }
    tx.execute("UPDATE parked SET category = CASE
            WHEN trim(by_label) IN ('', 'Caught automatically', 'Coordinator', 'Reviewer', 'Worker', 'Council')
              OR by_label GLOB 'Thread [0-9]*:*' THEN 'legacy' ELSE 'mine' END
        WHERE category IS NULL", [])?;
    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Parked {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub detail: String,
    pub status: String,
    /// "thread" (a worker or the coordinator) or "chat" (a group chat).
    pub source_kind: Option<String>,
    pub source_id: Option<String>,
    /// The item or message it came from, when known.
    pub source_item: Option<String>,
    pub by_label: String,
    /// "mine", "missed" or "legacy".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Default)]
pub struct NewParked<'a> {
    pub project_id: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub source_kind: Option<&'a str>,
    pub source_id: Option<&'a str>,
    pub source_item: Option<&'a str>,
    pub by_label: &'a str,
}

/// Who has to have said the words an automatic card rests on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Said {
    /// The user, in a message they typed and sent themselves.
    ByUser,
    /// An assistant, promising the user something in a conversation the user takes part in.
    ToUser,
}

/// A card Council wants to add by itself. The store checks where it comes from.
#[derive(Debug)]
pub struct Proposal<'a> {
    pub project_id: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub category: &'a str,
    pub kind: &'a str,
    pub source_id: &'a str,
    pub item: &'a str,
    pub said: Said,
    pub quote: &'a str,
    pub by_label: &'a str,
    /// The point in the conversation the claim was made at. Anything said since voids it.
    pub seen: Option<&'a Seen>,
}

/// The conversations a claim was read from, and their newest message then.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub kind: String,
    pub sources: Vec<String>,
    pub row: i64,
}

/// The newest message, by insertion. A generated summary is no part of the talk.
fn newest(c: &Connection, kind: &str, sources: &[String]) -> Result<i64> {
    let sql = if kind == "thread" {
        "SELECT coalesce(max(rowid), 0) FROM thread_items WHERE thread_id = ?1 AND kind IN ('user', 'assistant')"
    } else {
        "SELECT coalesce(max(rowid), 0) FROM messages WHERE chat_id = ?1 AND speaker IN ('user', 'seat')"
    };
    let mut row = 0;
    for s in sources {
        row = row.max(c.query_row(sql, [s], |r| r.get(0))?);
    }
    Ok(row)
}

/// A card the user deleted.
#[derive(Debug, Clone, PartialEq)]
pub struct Deleted {
    pub title: String,
    pub source_item: Option<String>,
    pub evidence: Option<String>,
    pub category: Option<String>,
}

fn deleted(c: &Connection, project: &str) -> Result<Vec<Deleted>> {
    let mut q = c.prepare("SELECT title, source_item, evidence, category FROM park_deleted WHERE project_id = ?1 ORDER BY at DESC")?;
    let v = q.query_map([project], |r| Ok(Deleted { title: r.get(0)?, source_item: r.get(1)?, evidence: r.get(2)?, category: r.get(3)? }))?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

/// The board lets one card have a title's plain key. Another card with that title gets a longer one.
fn free_key(c: &Connection, project: &str, title: &str, id: &str) -> Result<String> {
    let key = dedupe_key(title);
    let taken: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM parked WHERE project_id = ?1 AND dedupe = ?2 AND id != ?3)", params![project, key, id], |r| r.get(0))?;
    Ok(if taken { format!("{key}:{id}") } else { key })
}

const COLS: &str = "id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, created_at, updated_at, category";

fn row(r: &Row) -> rusqlite::Result<Parked> {
    Ok(Parked { id: r.get(0)?, project_id: r.get(1)?, title: r.get(2)?, detail: r.get(3)?, status: r.get(4)?, source_kind: r.get(5)?, source_id: r.get(6)?, source_item: r.get(7)?, by_label: r.get(8)?, created_at: r.get(9)?, updated_at: r.get(10)?, category: r.get(11)? })
}

/// The text of a message in this project that the user typed and sent themselves. A row's kind and
/// label don't show that: worker briefs, summaries and Council's own prompts are stored alike. The
/// send Council recorded when the message box handed it over does.
fn human_text(c: &Connection, project: &str, kind: &str, source: &str, item: &str) -> Result<Option<String>> {
    let sql = match kind {
        "thread" => "SELECT i.text FROM thread_items i JOIN threads t ON t.id = i.thread_id
            JOIN human_sends h ON h.id = i.ref AND h.project_id = t.project_id
            WHERE i.id = ?1 AND i.thread_id = ?2 AND t.project_id = ?3 AND i.kind = 'user'
              AND coalesce(i.status, '') NOT IN ('sending', 'failed')",
        "chat" => "SELECT m.text FROM messages m JOIN chats c ON c.id = m.chat_id
            JOIN human_sends h ON h.id = m.id AND h.project_id = c.project_id
            WHERE m.id = ?1 AND m.chat_id = ?2 AND c.project_id = ?3 AND m.speaker = 'user'
              AND m.seat_id IS NULL AND m.status = 'done'",
        _ => return Ok(None),
    };
    Ok(c.query_row(sql, params![item, source, project], |r| r.get(0)).optional()?)
}

/// The text of an assistant's message in the project chat or a group chat of this project. Workers'
/// messages don't count: what they still mean to do is their own work, not a promise to the user.
/// Nor does what was said in a group chat while it belonged to another project.
fn promise_text(c: &Connection, project: &str, kind: &str, source: &str, item: &str) -> Result<Option<String>> {
    let sql = match kind {
        "thread" => "SELECT i.text FROM thread_items i JOIN threads t ON t.id = i.thread_id
            WHERE i.id = ?1 AND i.thread_id = ?2 AND t.project_id = ?3 AND i.kind = 'assistant' AND t.kind = 'coordinator'",
        "chat" => "SELECT m.text FROM messages m JOIN chats c ON c.id = m.chat_id
            JOIN message_projects w ON w.id = m.id AND w.project_id = c.project_id
            WHERE m.id = ?1 AND m.chat_id = ?2 AND c.project_id = ?3 AND c.kind = 'group'
              AND m.speaker = 'seat' AND m.status = 'done'",
        _ => return Ok(None),
    };
    Ok(c.query_row(sql, params![item, source, project], |r| r.get(0)).optional()?)
}

/// Same idea, different wording: lowercase letters and digits only.
pub fn dedupe_key(title: &str) -> String {
    title.to_lowercase().chars().filter(|c| c.is_alphanumeric()).take(80).collect()
}

/// The conversation is in the card's project, and the message in that conversation.
fn check_source(c: &Connection, p: &NewParked) -> Result<()> {
    let Some(source) = p.source_id else {
        if p.source_item.is_some() || p.source_kind.is_some() {
            bail!("Say which conversation the message is from");
        }
        return Ok(());
    };
    let (owner, item) = match p.source_kind {
        Some("thread") => ("SELECT project_id FROM threads WHERE id = ?1", "SELECT EXISTS(SELECT 1 FROM thread_items WHERE id = ?1 AND thread_id = ?2)"),
        Some("chat") => ("SELECT project_id FROM chats WHERE id = ?1", "SELECT EXISTS(SELECT 1 FROM messages WHERE id = ?1 AND chat_id = ?2)"),
        _ => bail!("Unknown kind of conversation"),
    };
    let found: Option<Option<String>> = c.query_row(owner, [source], |r| r.get(0)).optional()?;
    if found.flatten().as_deref() != Some(p.project_id) {
        bail!("That conversation isn't in this project");
    }
    if let Some(id) = p.source_item {
        if !c.query_row(item, [id, source], |r| r.get::<_, bool>(0))? {
            bail!("That message isn't in that conversation");
        }
    }
    Ok(())
}

impl Store {
    /// Remember that a person sent this from a message box in this project. `send_id` is the client's.
    pub fn record_human_send(&self, send_id: &str, project_id: &str) -> Result<()> {
        // The same form as `outgoing::Attempt`, which names the stored message.
        let id = format!("send-{}", uuid::Uuid::parse_str(send_id)?);
        self.conn().execute("INSERT OR IGNORE INTO human_sends(id, project_id) VALUES (?1, ?2)", params![id, project_id])?;
        Ok(())
    }

    /// The messages of a conversation the user typed themselves while it belonged to this project.
    pub fn human_items(&self, project: &str, kind: &str, source: &str) -> Result<HashSet<String>> {
        let c = self.conn();
        let sql = match kind {
            "thread" => "SELECT i.id FROM thread_items i JOIN threads t ON t.id = i.thread_id
                JOIN human_sends h ON h.id = i.ref AND h.project_id = t.project_id
                WHERE i.thread_id = ?1 AND t.project_id = ?2 AND i.kind = 'user' AND coalesce(i.status, '') NOT IN ('sending', 'failed')",
            "chat" => "SELECT m.id FROM messages m JOIN chats c ON c.id = m.chat_id
                JOIN human_sends h ON h.id = m.id AND h.project_id = c.project_id
                WHERE m.chat_id = ?1 AND c.project_id = ?2 AND m.speaker = 'user' AND m.seat_id IS NULL AND m.status = 'done'",
            _ => return Ok(HashSet::new()),
        };
        let mut q = c.prepare(sql)?;
        let v = q.query_map([source, project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// The messages written in a group chat while it belonged to this project.
    pub fn messages_of_project(&self, project: &str, chat: &str) -> Result<HashSet<String>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT m.id FROM messages m JOIN message_projects w ON w.id = m.id WHERE m.chat_id = ?1 AND w.project_id = ?2")?;
        let v = q.query_map([chat, project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    pub fn seen(&self, kind: &str, sources: Vec<String>) -> Result<Seen> {
        let row = newest(&self.conn(), kind, &sources)?;
        Ok(Seen { kind: kind.into(), sources, row })
    }

    /// Add a card Council found by itself. Its source must be a message of this project, by who it
    /// claims, holding the quoted words, and the title must be about them. None when it repeats a
    /// card or one the user deleted, whatever its title, or when the talk has gone on since `seen`.
    pub fn add_proposed(&self, p: &Proposal) -> Result<Option<Parked>> {
        let title: String = p.title.trim().chars().take(200).collect();
        let key = dedupe_key(&title);
        if key.is_empty() {
            bail!("Give the idea a title");
        }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let text = match p.said {
            Said::ByUser => human_text(&tx, p.project_id, p.kind, p.source_id, p.item)?.filter(|t| evidence::proposes(t, p.quote)),
            Said::ToUser => promise_text(&tx, p.project_id, p.kind, p.source_id, p.item)?.filter(|t| evidence::holds(t, p.quote) && evidence::promises(p.quote)),
        }
        .context("No such words in a message of this project")?;
        if !evidence::relates(&title, &text, p.quote) {
            bail!("The title isn't about the quoted words. Use the words of the message in it");
        }
        if p.seen.map(|s| Ok::<_, anyhow::Error>(newest(&tx, &s.kind, &s.sources)? != s.row)).transpose()?.unwrap_or(false) {
            return Ok(None);
        }
        let mut known = deleted(&tx, p.project_id)?;
        {
            let mut q = tx.prepare("SELECT title, source_item, evidence, category FROM parked WHERE project_id = ?1")?;
            known.extend(q.query_map([p.project_id], |r| Ok(Deleted { title: r.get(0)?, source_item: r.get(1)?, evidence: r.get(2)?, category: r.get(3)? }))?.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        let repeats = |k: &Deleted| {
            dedupe_key(&k.title) == key
                || evidence::same_title(&k.title, &title)
                || (k.source_item.as_deref() == Some(p.item) && evidence::same_idea(&text, (&k.title, k.evidence.as_deref()), (&title, Some(p.quote))))
        };
        if known.iter().any(repeats) {
            return Ok(None);
        }
        let detail: String = p.detail.trim().chars().take(4000).collect();
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, category, evidence, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            params![id, p.project_id, title, detail, p.kind, p.source_id, p.item, p.by_label, free_key(&tx, p.project_id, &title, &id)?, p.category, p.quote.trim(), now_ms()],
        )?;
        tx.commit()?;
        drop(c);
        Ok(Some(self.parked_one(&id)?))
    }

    /// A later reply settled an overlooked request: its card is done. Never one the user has touched,
    /// and not when the talk has gone on since `seen`.
    pub fn settle_missed(&self, project_id: &str, id: &str, seen: &Seen) -> Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if newest(&tx, &seen.kind, &seen.sources)? != seen.row {
            return Ok(false);
        }
        let n = tx.execute(
            "UPDATE parked SET status = 'done', updated_at = max(?3, created_at + 1) WHERE id = ?1 AND project_id = ?2
             AND category = 'missed' AND status = 'parked' AND updated_at = created_at",
            params![id, project_id, now_ms()])?;
        tx.commit()?;
        Ok(n == 1)
    }

    /// The cards the user deleted, newest first.
    pub fn park_deleted(&self, project_id: &str) -> Result<Vec<Deleted>> {
        deleted(&self.conn(), project_id)
    }

    /// Add a card the user saves by hand, from any message of the project, an assistant's too. None
    /// when that very card is on the board: it then counts as the user's, and keeps its status, text
    /// and link. One they had dropped comes back. Another card that only has the same title is no
    /// reason to lose this one.
    pub fn add_parked(&self, p: NewParked) -> Result<Option<Parked>> {
        let title: String = p.title.trim().chars().take(200).collect();
        if title.is_empty() {
            bail!("Give the idea a title");
        }
        let detail: String = p.detail.trim().chars().take(4000).collect();
        let now = now_ms();
        let key = dedupe_key(&title);
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_source(&tx, &p)?;
        let same: Option<(String, String)> = {
            let mut q = tx.prepare("SELECT id, status, title, detail, source_item FROM parked WHERE project_id = ?1 ORDER BY created_at, rowid")?;
            let rows = q.query_map([p.project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().find(|(_, _, t, d, item)| {
                dedupe_key(t) == key && (!key.is_empty() || *t == title)
                    && if p.source_item.is_some() { item.as_deref() == p.source_item } else { detail.is_empty() || *d == detail }
            }).map(|r| (r.0, r.1))
        };
        let (id, shown) = match same {
            Some((id, status)) => {
                tx.execute("UPDATE parked SET category = 'mine' WHERE id = ?1", [&id])?;
                if status == "dropped" {
                    tx.execute("UPDATE parked SET status = 'parked', updated_at = ?2 WHERE id = ?1", params![id, now])?;
                }
                (id, status == "dropped")
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, category, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, 'mine', ?10, ?10)",
                    params![id, p.project_id, title, detail, p.source_kind, p.source_id, p.source_item, p.by_label, free_key(&tx, p.project_id, &title, &id)?, now],
                )?;
                (id, true)
            }
        };
        tx.commit()?;
        drop(c);
        shown.then(|| self.parked_one(&id)).transpose()
    }

    pub fn parked_one(&self, id: &str) -> Result<Parked> {
        Ok(self.conn().query_row(&format!("SELECT {COLS} FROM parked WHERE id = ?1"), [id], row)?)
    }

    /// The board, newest first within each column.
    pub fn parked(&self, project_id: &str) -> Result<Vec<Parked>> {
        let c = self.conn();
        let mut q = c.prepare(&format!("SELECT {COLS} FROM parked WHERE project_id = ?1 ORDER BY updated_at DESC"))?;
        let v = q.query_map([project_id], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn update_parked(&self, id: &str, title: &str, detail: &str, status: &str) -> Result<Parked> {
        if !PARK_STATUSES.contains(&status) {
            bail!("status must be one of {}", PARK_STATUSES.join(", "));
        }
        let title: String = title.trim().chars().take(200).collect();
        if title.is_empty() {
            bail!("Give the idea a title");
        }
        let project = self.parked_one(id)?.project_id;
        {
            let c = self.conn();
            let key = free_key(&c, &project, &title, id)?;
            c.execute("UPDATE parked SET title = ?2, detail = ?3, status = ?4, dedupe = ?5, updated_at = ?6 WHERE id = ?1", params![id, title, detail.trim(), status, key, now_ms()])?;
        }
        self.parked_one(id)
    }

    /// Delete a card, and remember it so that no scan brings it back.
    pub fn delete_parked(&self, id: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        tx.execute("INSERT INTO park_deleted(project_id, title, source_item, evidence, category, at)
            SELECT project_id, title, source_item, evidence, category, ?2 FROM parked WHERE id = ?1", params![id, now_ms()])?;
        tx.execute("DELETE FROM parked WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Where the last automatic scan of a conversation stopped (ms), and when it ran.
    pub fn park_scan(&self, source_id: &str) -> Result<Option<(i64, i64)>> {
        Ok(self.conn().query_row("SELECT scanned_to, scanned_at FROM park_scans WHERE source_id = ?1", [source_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    pub fn set_park_scan(&self, source_id: &str, scanned_to: i64) -> Result<()> {
        self.set_park_scan_at(source_id, scanned_to, now_ms())
    }

    pub fn set_park_scan_at(&self, source_id: &str, scanned_to: i64, at: i64) -> Result<()> {
        self.conn().execute("INSERT INTO park_scans(source_id, scanned_to, scanned_at) VALUES (?1, ?2, ?3) ON CONFLICT(source_id) DO UPDATE SET scanned_to = ?2, scanned_at = ?3", params![source_id, scanned_to, at])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_basics() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let a = s.add_parked(NewParked { project_id: &p.id, title: "Try a day/night cycle", detail: "came up while fixing lights", ..Default::default() }).unwrap().unwrap();
        assert!(s.add_parked(NewParked { project_id: &p.id, title: "try a Day-Night cycle!", ..Default::default() }).unwrap().is_none(), "same idea twice");
        let b = s.update_parked(&a.id, &a.title, "", "next").unwrap();
        assert_eq!(b.status, "next");
        assert!(s.update_parked(&a.id, &a.title, "", "nope").is_err());
        assert_eq!(s.parked(&p.id).unwrap().len(), 1);
        s.set_park_scan("t1", 5).unwrap();
        assert_eq!(s.park_scan("t1").unwrap().unwrap().0, 5);
        s.delete_parked(&a.id).unwrap();
        assert!(s.parked(&p.id).unwrap().is_empty());
    }
}
