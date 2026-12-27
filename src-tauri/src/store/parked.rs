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
        CREATE TABLE IF NOT EXISTS park_dismissed(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            dedupe TEXT NOT NULL, title TEXT NOT NULL, source_item TEXT, at INTEGER NOT NULL,
            PRIMARY KEY(project_id, dedupe)
        );")?;
    let has: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('parked') WHERE name='category')", [], |r| r.get(0))?;
    if !has {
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
    /// Other cards from the same message that don't make this one a repeat. None: any number.
    pub siblings: Option<&'a [String]>,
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
fn promise_text(c: &Connection, project: &str, kind: &str, source: &str, item: &str) -> Result<Option<String>> {
    let sql = match kind {
        "thread" => "SELECT i.text FROM thread_items i JOIN threads t ON t.id = i.thread_id
            WHERE i.id = ?1 AND i.thread_id = ?2 AND t.project_id = ?3 AND i.kind = 'assistant' AND t.kind = 'coordinator'",
        "chat" => "SELECT m.text FROM messages m JOIN chats c ON c.id = m.chat_id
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

    /// A card saved by hand may come from any message, an assistant's too, but only one of its project.
    pub fn check_park_source(&self, project: &str, kind: Option<&str>, source: Option<&str>, item: Option<&str>) -> Result<()> {
        let Some(source) = source else { return Ok(()) };
        let c = self.conn();
        let (owner, table, column) = match kind {
            Some("thread") => ("SELECT project_id FROM threads WHERE id = ?1", "thread_items", "thread_id"),
            Some("chat") => ("SELECT project_id FROM chats WHERE id = ?1", "messages", "chat_id"),
            _ => bail!("Unknown kind of conversation"),
        };
        let found: Option<Option<String>> = c.query_row(owner, [source], |r| r.get(0)).optional()?;
        if found.flatten().as_deref() != Some(project) {
            bail!("That conversation isn't in this project");
        }
        if let Some(item) = item {
            let of: Option<String> = c.query_row(&format!("SELECT {column} FROM {table} WHERE id = ?1"), [item], |r| r.get(0)).optional()?;
            if of.is_some_and(|of| of != source) {
                bail!("That message is from another conversation");
            }
        }
        Ok(())
    }

    /// Add a card Council found by itself. Its source must be a message of this project, by who it
    /// claims, holding the quoted words. None when it repeats a card or one the user deleted.
    pub fn add_proposed(&self, p: &Proposal) -> Result<Option<Parked>> {
        let title: String = p.title.trim().chars().take(200).collect();
        let key = dedupe_key(&title);
        if key.is_empty() {
            bail!("Give the idea a title");
        }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let text = match p.said {
            Said::ByUser => human_text(&tx, p.project_id, p.kind, p.source_id, p.item)?,
            Said::ToUser => promise_text(&tx, p.project_id, p.kind, p.source_id, p.item)?,
        }
        .context("No such message in this project")?;
        if !evidence::holds(&text, p.quote) {
            bail!("Those words aren't in the message");
        }
        let dismissed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM park_dismissed WHERE project_id = ?1 AND (dedupe = ?2 OR source_item = ?3))",
            params![p.project_id, key, p.item], |r| r.get(0))?;
        if dismissed {
            return Ok(None);
        }
        if let Some(siblings) = p.siblings {
            let mut q = tx.prepare("SELECT id FROM parked WHERE project_id = ?1 AND source_item = ?2")?;
            let on = q.query_map([p.project_id, p.item], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            if on.iter().any(|id| !siblings.contains(id)) {
                return Ok(None);
            }
        }
        let detail: String = p.detail.trim().chars().take(4000).collect();
        let id = uuid::Uuid::new_v4().to_string();
        let n = tx.execute(
            "INSERT OR IGNORE INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, category, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![id, p.project_id, title, detail, p.kind, p.source_id, p.item, p.by_label, key, p.category, now_ms()],
        )?;
        tx.commit()?;
        drop(c);
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(self.parked_one(&id)?))
    }

    /// A later reply settled an overlooked request: its card is done. Never one the user has touched.
    pub fn settle_missed(&self, project_id: &str, id: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE parked SET status = 'done', updated_at = max(?3, created_at + 1) WHERE id = ?1 AND project_id = ?2
             AND category = 'missed' AND status = 'parked' AND updated_at = created_at",
            params![id, project_id, now_ms()])? == 1)
    }

    /// Messages whose cards the user deleted, and the titles of those cards.
    pub fn park_dismissed(&self, project_id: &str) -> Result<Vec<(String, Option<String>)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT title, source_item FROM park_dismissed WHERE project_id = ?1 ORDER BY at DESC")?;
        let v = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Add a card the user saves by hand. Returns None when the same title is already on the board.
    /// That card then counts as the user's too, and keeps its status, text and link.
    pub fn add_parked(&self, p: NewParked) -> Result<Option<Parked>> {
        let title: String = p.title.trim().chars().take(200).collect();
        if title.is_empty() {
            bail!("Give the idea a title");
        }
        let detail: String = p.detail.trim().chars().take(4000).collect();
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let n = self.conn().execute(
            "INSERT OR IGNORE INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, category, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, 'mine', ?10, ?10)",
            params![id, p.project_id, title, detail, p.source_kind, p.source_id, p.source_item, p.by_label, dedupe_key(&title), now],
        )?;
        if n == 0 {
            self.conn().execute("UPDATE parked SET category = 'mine' WHERE project_id = ?1 AND dedupe = ?2", params![p.project_id, dedupe_key(&title)])?;
            return Ok(None);
        }
        Ok(Some(self.parked_one(&id)?))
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
        self.conn().execute("UPDATE parked SET title = ?2, detail = ?3, status = ?4, dedupe = ?5, updated_at = ?6 WHERE id = ?1", params![id, title, detail.trim(), status, dedupe_key(&title), now_ms()])?;
        self.parked_one(id)
    }

    /// Delete a card, and remember it so that no scan brings it back.
    pub fn delete_parked(&self, id: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        tx.execute("INSERT OR REPLACE INTO park_dismissed(project_id, dedupe, title, source_item, at)
            SELECT project_id, dedupe, title, source_item, ?2 FROM parked WHERE id = ?1 AND dedupe IS NOT NULL", params![id, now_ms()])?;
        tx.execute("DELETE FROM parked WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Where the last automatic scan of a conversation stopped (ms), and when it ran.
    pub fn park_scan(&self, source_id: &str) -> Result<Option<(i64, i64)>> {
        Ok(self.conn().query_row("SELECT scanned_to, scanned_at FROM park_scans WHERE source_id = ?1", [source_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    pub fn set_park_scan(&self, source_id: &str, scanned_to: i64) -> Result<()> {
        self.conn().execute("INSERT INTO park_scans(source_id, scanned_to, scanned_at) VALUES (?1, ?2, ?3) ON CONFLICT(source_id) DO UPDATE SET scanned_to = ?2, scanned_at = ?3", params![source_id, scanned_to, now_ms()])?;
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
