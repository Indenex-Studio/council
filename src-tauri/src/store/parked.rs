//! The parking lot: side ideas, tangents and loose ends from conversations, on a small board
//! (parked → next → doing → done). Each card can point back at the message it came from.
//! What the categories mean and what may create a card: docs/parking-lot.md.

use super::{now_ms, Store};
use crate::parking::evidence;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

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
    let table = |name: &str| tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [name], |r| r.get::<_, bool>(0));
    let knew_projects = table("message_projects")?;
    tx.execute_batch("
        CREATE TABLE IF NOT EXISTS human_sends(
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS park_deleted(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            title TEXT NOT NULL, origin_title TEXT, source_item TEXT, send TEXT, evidence TEXT, category TEXT, at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS park_deleted_project ON park_deleted(project_id);
        -- The project a group chat belonged to when each message was written. The chat can move on.
        CREATE TABLE IF NOT EXISTS message_projects(
            id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            project_id TEXT
        );
        CREATE TRIGGER IF NOT EXISTS message_project AFTER INSERT ON messages BEGIN
            INSERT OR IGNORE INTO message_projects SELECT NEW.id, project_id FROM chats WHERE id = NEW.chat_id;
        END;
        -- A message that is sent after all, or again, keeps its old time. Scans go back to it.
        CREATE TRIGGER IF NOT EXISTS park_scan_again AFTER UPDATE OF status ON thread_items
        WHEN NEW.kind = 'user' AND OLD.status IN ('sending', 'failed') AND NEW.status NOT IN ('sending', 'failed') BEGIN
            UPDATE park_scans SET scanned_to = NEW.created_at - 1 WHERE scanned_to >= NEW.created_at AND source_id IN (
                NEW.thread_id,
                (SELECT 'ideas:' || project_id || ':' || id FROM threads WHERE id = NEW.thread_id),
                (SELECT 'index:' || project_id || ':' || id FROM threads WHERE id = NEW.thread_id));
        END;
        -- When a message got through that didn't go out in one go. Nobody can have overlooked it before.
        CREATE TABLE IF NOT EXISTS park_delivered(
            item_id TEXT PRIMARY KEY REFERENCES thread_items(id) ON DELETE CASCADE,
            at INTEGER NOT NULL
        );
        CREATE TRIGGER IF NOT EXISTS park_got_through AFTER UPDATE OF status ON thread_items
        WHEN NEW.kind = 'user' AND OLD.status IS NOT NEW.status AND NEW.status IN ('sent', 'cloud_acknowledged') BEGIN
            INSERT OR REPLACE INTO park_delivered VALUES (NEW.id, CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER));
        END;")?;
    if !knew_projects {
        place_older_messages(&tx, table("send_routes")?)?;
    }
    let has = |column: &str| tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('parked') WHERE name=?1)", [column], |r| r.get::<_, bool>(0));
    if !has("evidence")? {
        tx.execute_batch("ALTER TABLE parked ADD COLUMN evidence TEXT;")?;
    }
    if !has("origin_title")? {
        tx.execute_batch("ALTER TABLE parked ADD COLUMN origin_title TEXT;")?;
    }
    if !has("send")? {
        tx.execute_batch("ALTER TABLE parked ADD COLUMN send TEXT;
            UPDATE parked SET send = (SELECT ref FROM thread_items WHERE id = source_item AND kind = 'user') WHERE source_kind = 'thread';")?;
    }
    if !has("category")? {
        // Ideas and the index shared one cursor until now. Each goes on from there on its own.
        tx.execute_batch("ALTER TABLE parked ADD COLUMN category TEXT;
            INSERT OR IGNORE INTO park_scans SELECT 'ideas:' || t.project_id || ':' || s.source_id, scanned_to, scanned_at FROM park_scans s JOIN threads t ON t.id = s.source_id;
            INSERT OR IGNORE INTO park_scans SELECT 'ideas:' || c.project_id || ':' || s.source_id, scanned_to, scanned_at FROM park_scans s JOIN chats c ON c.id = s.source_id WHERE c.project_id IS NOT NULL;")?;
    }
    tx.execute("UPDATE parked SET category = CASE
            WHEN trim(by_label) IN ('', 'Caught automatically', 'Coordinator', 'Reviewer', 'Worker', 'Council')
              OR by_label GLOB 'Thread [0-9]*:*' THEN 'legacy' ELSE 'mine' END
        WHERE category IS NULL", [])?;
    tx.commit()?;
    Ok(())
}

/// Which project older messages were written for. An Ask chat never has one. A group chat may have been
/// linked, moved or unlinked at any time, and where it is now says nothing about what was said before.
/// But each send is bound to the project and the link it was made under: from the first one made under
/// the link the chat still has, everything is the current project's. What came before stays unplaced.
fn place_older_messages(c: &Connection, routes: bool) -> Result<()> {
    c.execute("INSERT OR IGNORE INTO message_projects SELECT m.id, NULL FROM messages m JOIN chats c ON c.id = m.chat_id WHERE c.kind = 'ask' AND c.project_id IS NULL", [])?;
    if !routes {
        return Ok(());
    }
    let groups: Vec<(String, Option<String>, i64)> = c.prepare("SELECT id, project_id, association_generation FROM chats WHERE kind = 'group'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut q = c.prepare("SELECT m.rowid, m.text, m.images, s.binding FROM messages m JOIN send_routes s ON s.id = m.id WHERE m.chat_id = ?1 AND m.speaker = 'user' ORDER BY m.rowid")?;
    for (chat, project, generation) in groups {
        let mut rows = q.query([&chat])?;
        while let Some(r) = rows.next()? {
            let (text, images): (String, Option<String>) = (r.get(1)?, r.get(2)?);
            let images: Vec<String> = images.and_then(|i| serde_json::from_str(&i).ok()).unwrap_or_default();
            if crate::outgoing::binding(("group", &chat, &project, generation, text, images))? == r.get::<_, Vec<u8>>(3)? {
                c.execute("INSERT OR IGNORE INTO message_projects SELECT id, ?2 FROM messages WHERE chat_id = ?1 AND rowid >= ?3", params![chat, project, r.get::<_, i64>(0)?])?;
                break;
            }
        }
    }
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

/// The conversations a claim was read from, and what they held then.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub kind: String,
    pub sources: Vec<String>,
    /// Stands for every finished message. A reply that was running, failed or half sent changes it
    /// once it is finished, wherever it is in the conversation, and so does one that is retried.
    pub mark: i64,
}

/// What [Seen::mark] is now. A generated summary is no part of the talk.
fn mark(c: &Connection, kind: &str, sources: &[String]) -> Result<i64> {
    let sql = if kind == "thread" {
        "SELECT id, length(text) FROM thread_items WHERE thread_id = ?1 AND (kind = 'assistant' OR (kind = 'user' AND coalesce(status, '') NOT IN ('sending', 'failed'))) ORDER BY rowid"
    } else {
        "SELECT id, length(text) FROM messages WHERE chat_id = ?1 AND speaker IN ('user', 'seat') AND status = 'done' ORDER BY rowid"
    };
    // FNV-1a: it is stored, so it has to stay the same between versions.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut q = c.prepare(sql)?;
    for s in sources {
        let mut rows = q.query([s])?;
        while let Some(r) = rows.next()? {
            for b in r.get::<_, String>(0)?.bytes().chain(r.get::<_, i64>(1)?.to_le_bytes()) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    Ok(h as i64)
}

/// A card on the board, or one the user deleted, as far as telling a repeat needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub title: String,
    /// The title it was made with. The user or a model may have changed it since.
    pub origin: Option<String>,
    pub item: Option<String>,
    /// The user's one send. A message to both seats is stored in each seat's thread.
    pub send: Option<String>,
    pub evidence: Option<String>,
    pub category: Option<String>,
}

const KNOWN: &str = "title, origin_title, source_item, send, evidence, category";

fn known(c: &Connection, table: &str, project: &str) -> Result<Vec<Known>> {
    let mut q = c.prepare(&format!("SELECT {KNOWN} FROM {table} WHERE project_id = ?1 ORDER BY rowid DESC"))?;
    let v = q.query_map([project], |r| Ok(Known { title: r.get(0)?, origin: r.get(1)?, item: r.get(2)?, send: r.get(3)?, evidence: r.get(4)?, category: r.get(5)? }))?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

impl Known {
    /// It came from the same message, in whichever seat's thread.
    pub fn is_from(&self, item: &str, send: Option<&str>) -> bool {
        self.item.as_deref() == Some(item) || (send.is_some() && self.send.as_deref() == send)
    }

    /// It stands for the idea that `title` and `quote` name in `text`, the message `item`.
    fn repeats(&self, title: &str, quote: &str, text: &str, item: &str, send: Option<&str>) -> bool {
        let first = self.origin.as_deref().unwrap_or(&self.title);
        if [first, &self.title].iter().any(|t| dedupe_key(t) == dedupe_key(title) || evidence::same_title(t, title)) {
            return true;
        }
        if self.is_from(item, send) {
            return evidence::same_idea(text, (first, self.evidence.as_deref()), (title, Some(quote)));
        }
        self.evidence.as_deref().is_some_and(|e| evidence::same_title(e, quote) || evidence::same_title(e, title)) || evidence::same_title(first, quote)
    }
}

/// The send a stored message belongs to.
fn send_of(c: &Connection, kind: Option<&str>, item: Option<&str>) -> Result<Option<String>> {
    let (Some("thread"), Some(item)) = (kind, item) else { return Ok(None) };
    Ok(c.query_row("SELECT ref FROM thread_items WHERE id = ?1 AND kind = 'user'", [item], |r| r.get(0)).optional()?.flatten())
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

/// The key of a scan's place: what it looks for, in which project, in which conversation. A group
/// chat can move, and each project has only read its own part.
pub fn scan_key(what: &str, project: &str, source: &str) -> String {
    format!("{what}:{project}:{source}")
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

    /// The messages of a chat that were written for this project, or for none.
    pub fn messages_of(&self, project: Option<&str>, chat: &str) -> Result<HashSet<String>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT m.id FROM messages m JOIN message_projects w ON w.id = m.id WHERE m.chat_id = ?1 AND w.project_id IS ?2")?;
        let v = q.query_map(params![chat, project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// When the user's messages in a thread got through, where that wasn't in one go.
    pub fn deliveries(&self, thread: &str) -> Result<HashMap<String, i64>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT d.item_id, d.at FROM park_delivered d JOIN thread_items i ON i.id = d.item_id WHERE i.thread_id = ?1")?;
        let v = q.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// What assistants wrote anywhere in the project up to `at`, where it holds `word`, and whether that was
    /// in the project chat, at either seat, or in this `chat`.
    pub fn assistants_said(&self, project: &str, chat: &str, word: &str, at: i64) -> Result<Vec<(String, bool)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT i.text, t.kind != 'worker' OR t.id = ?4 FROM thread_items i JOIN threads t ON t.id = i.thread_id
                WHERE t.project_id = ?1 AND i.kind = 'assistant' AND i.created_at <= ?3 AND instr(lower(i.text), ?2) > 0
            UNION ALL SELECT m.text, m.chat_id = ?4 FROM messages m JOIN message_projects w ON w.id = m.id
                WHERE w.project_id = ?1 AND m.speaker IN ('seat', 'summary') AND m.created_at <= ?3 AND instr(lower(m.text), ?2) > 0")?;
        let v = q.query_map(params![project, word, at, chat], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// What the user typed anywhere in the project from `at` on, except the message `item` and its copy
    /// in the other seat's thread.
    pub fn user_said_since(&self, project: &str, at: i64, item: &str, send: Option<&str>) -> Result<Vec<String>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT i.text FROM thread_items i JOIN threads t ON t.id = i.thread_id JOIN human_sends h ON h.id = i.ref AND h.project_id = t.project_id
                WHERE t.project_id = ?1 AND i.kind = 'user' AND i.created_at >= ?2 AND i.id != ?3 AND i.ref IS NOT ?4
            UNION ALL SELECT m.text FROM messages m JOIN human_sends h ON h.id = m.id
                WHERE h.project_id = ?1 AND m.speaker = 'user' AND m.created_at >= ?2 AND m.id != ?3")?;
        let v = q.query_map(params![project, at, item, send], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// When the first message was written that isn't finished yet: a reply that is running, or a message
    /// that is still being sent. A scan stops before it. After a day it has been abandoned.
    pub fn first_unfinished(&self, kind: &str, source: &str) -> Result<Option<i64>> {
        let sql = if kind == "thread" {
            "SELECT min(created_at) FROM thread_items WHERE thread_id = ?1 AND kind = 'user' AND status = 'sending' AND created_at > ?2"
        } else {
            "SELECT min(created_at) FROM messages WHERE chat_id = ?1 AND speaker = 'seat' AND status = 'running' AND created_at > ?2"
        };
        Ok(self.conn().query_row(sql, params![source, now_ms() - 24 * 3_600_000], |r| r.get(0))?)
    }

    /// Where the index of a project's conversation goes on. The plain key is from before each project had
    /// its own place, and is still kept for the list of conversations that were never read.
    pub fn index_scan(&self, project: Option<&str>, source: &str) -> Result<Option<(i64, i64)>> {
        let Some(p) = project else { return self.park_scan(source) };
        if let Some(at) = self.park_scan(&scan_key("index", p, source))? {
            return Ok(Some(at));
        }
        let moved: bool = self.conn().query_row("SELECT EXISTS(SELECT 1 FROM park_scans WHERE source_id LIKE 'index:%:' || ?1)", [source], |r| r.get(0))?;
        if moved { Ok(None) } else { self.park_scan(source) }
    }

    pub fn set_index_scan(&self, project: Option<&str>, source: &str, to: i64) -> Result<()> {
        if let Some(p) = project {
            self.set_park_scan(&scan_key("index", p, source), to)?;
        }
        self.set_park_scan(source, to)
    }

    /// Keep a scan's place under `keys`: `to`, or before a message that came in below it meanwhile, as when
    /// a failed one is sent again during the scan. `read` are the messages the scan has read from `since`
    /// on. One from before that has already moved the place back (`park_scan_again`), and it stays there.
    pub fn finish_scan(&self, keys: &[String], kind: &str, source: &str, read: &HashSet<String>, since: i64, to: i64) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sql = if kind == "thread" {
            "SELECT id, created_at FROM thread_items WHERE thread_id = ?1 AND created_at > ?2 AND created_at <= ?3 AND kind = 'user' AND coalesce(status, '') NOT IN ('sending', 'failed') ORDER BY created_at"
        } else {
            "SELECT id, created_at FROM messages WHERE chat_id = ?1 AND created_at > ?2 AND created_at <= ?3 AND speaker = 'user' AND status = 'done' ORDER BY created_at"
        };
        let new: Option<i64> = {
            let mut q = tx.prepare(sql)?;
            let rows = q.query_map(params![source, since, to], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<(String, i64)>>>()?;
            rows.into_iter().find(|(id, _)| !read.contains(id)).map(|r| r.1)
        };
        let to = new.map_or(to, |at| at - 1);
        for k in keys {
            tx.execute("INSERT INTO park_scans(source_id, scanned_to, scanned_at) VALUES (?1, ?2, ?3) ON CONFLICT(source_id)
                DO UPDATE SET scanned_to = CASE WHEN scanned_to < ?4 THEN scanned_to ELSE ?2 END, scanned_at = ?3", params![k, to, now_ms(), since])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn seen(&self, kind: &str, sources: Vec<String>) -> Result<Seen> {
        let mark = mark(&self.conn(), kind, &sources)?;
        Ok(Seen { kind: kind.into(), sources, mark })
    }

    /// Add a card Council found by itself. Its source must be a message of this project, by who it
    /// claims, holding the quoted words, and the title must be about them. None when it repeats a
    /// card or one the user deleted, whatever its title, or when the talk has gone on since `seen`.
    pub fn add_proposed(&self, p: &Proposal) -> Result<Option<Parked>> {
        let title: String = p.title.trim().chars().take(200).collect();
        if dedupe_key(&title).is_empty() {
            bail!("Give the idea a title");
        }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let text = match p.said {
            Said::ByUser => human_text(&tx, p.project_id, p.kind, p.source_id, p.item)?.filter(|t| if p.category == MISSED { evidence::requests(t, &title, p.quote) } else { evidence::proposes(t, &title, p.quote) }),
            Said::ToUser => promise_text(&tx, p.project_id, p.kind, p.source_id, p.item)?.filter(|t| evidence::holds(t, p.quote) && evidence::promises(p.quote)),
        }
        .context("The user doesn't say that in a message of this project, in words of their own that ask for it or set it aside for later")?;
        if !evidence::relates(&title, &text, p.quote) {
            bail!("The title isn't about the quoted words. Use the words of the message in it");
        }
        if p.seen.map(|s| Ok::<_, anyhow::Error>(mark(&tx, &s.kind, &s.sources)? != s.mark)).transpose()?.unwrap_or(false) {
            return Ok(None);
        }
        let send = send_of(&tx, Some(p.kind), Some(p.item))?;
        let mut all = known(&tx, "parked", p.project_id)?;
        all.extend(known(&tx, "park_deleted", p.project_id)?);
        if all.iter().any(|k| k.repeats(&title, p.quote, &text, p.item, send.as_deref())) {
            return Ok(None);
        }
        let detail: String = p.detail.trim().chars().take(4000).collect();
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, category, evidence, created_at, updated_at, origin_title, send) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?3, ?13)",
            params![id, p.project_id, title, detail, p.kind, p.source_id, p.item, p.by_label, free_key(&tx, p.project_id, &title, &id)?, p.category, p.quote.trim(), now_ms(), send],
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
        if mark(&tx, &seen.kind, &seen.sources)? != seen.mark {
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
    pub fn park_deleted(&self, project_id: &str) -> Result<Vec<Known>> {
        known(&self.conn(), "park_deleted", project_id)
    }

    /// Every card of the project, dropped, done and deleted ones too.
    pub fn park_known(&self, project_id: &str) -> Result<Vec<Known>> {
        let c = self.conn();
        let mut v = known(&c, "parked", project_id)?;
        v.extend(known(&c, "park_deleted", project_id)?);
        Ok(v)
    }

    /// The words an automatic card rests on.
    pub fn park_evidence(&self, id: &str) -> Result<Option<String>> {
        Ok(self.conn().query_row("SELECT evidence FROM parked WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten())
    }

    /// Add a card the user saves by hand, from any message of the project, an assistant's too. None
    /// when that very card is on the board: it then counts as the user's, and keeps its status, text
    /// and link. One they had dropped comes back. A message's card is the same one after it got another
    /// title, and in either seat's thread. A card without a message only repeats another one without.
    /// Any other card that has the same title is no reason to lose this one.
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
        let send = send_of(&tx, p.source_kind, p.source_item)?;
        let same: Option<(String, String)> = {
            let mut q = tx.prepare(&format!("SELECT {KNOWN}, id, status, detail, source_id FROM parked WHERE project_id = ?1 ORDER BY created_at, rowid"))?;
            let rows = q.query_map([p.project_id], |r| {
                let k = Known { title: r.get(0)?, origin: r.get(1)?, item: r.get(2)?, send: r.get(3)?, evidence: r.get(4)?, category: r.get(5)? };
                Ok((k, r.get::<_, String>(6)?, r.get::<_, String>(7)?, r.get::<_, String>(8)?, r.get::<_, Option<String>>(9)?))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            let titled = |t: &str| if key.is_empty() { t == title } else { dedupe_key(t) == key };
            let is = |(k, _, _, d, source): &&(Known, String, String, String, Option<String>), first: bool| match p.source_item {
                Some(item) => k.is_from(item, send.as_deref()) && if first { k.origin.as_deref().is_some_and(titled) } else { titled(&k.title) },
                None => !first && k.item.is_none() && source.as_deref() == p.source_id && titled(&k.title) && (detail.is_empty() || *d == detail),
            };
            rows.iter().find(|r| is(r, false)).or_else(|| rows.iter().find(|r| is(r, true))).map(|r| (r.1.clone(), r.2.clone()))
        };
        let (id, shown) = match same {
            Some((id, status)) => {
                tx.execute("UPDATE parked SET category = 'mine' WHERE id = ?1", [&id])?;
                if status == "dropped" {
                    tx.execute("UPDATE parked SET status = 'parked', updated_at = max(?2, created_at + 1) WHERE id = ?1", params![id, now])?;
                }
                (id, status == "dropped")
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO parked(id, project_id, title, detail, status, source_kind, source_id, source_item, by_label, dedupe, category, created_at, updated_at, origin_title, send) VALUES (?1, ?2, ?3, ?4, 'parked', ?5, ?6, ?7, ?8, ?9, 'mine', ?10, ?10, ?3, ?11)",
                    params![id, p.project_id, title, detail, p.source_kind, p.source_id, p.source_item, p.by_label, free_key(&tx, p.project_id, &title, &id)?, now, send],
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

    /// Give a new card the title a model found for it. Not when the user has changed its words since:
    /// theirs stay. Where they moved it meanwhile stays too.
    pub fn title_parked(&self, was: &Parked, title: &str, detail: &str) -> Result<bool> {
        let title: String = title.trim().chars().take(200).collect();
        if title.is_empty() {
            return Ok(false);
        }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = free_key(&tx, &was.project_id, &title, &was.id)?;
        let n = tx.execute("UPDATE parked SET title = ?2, detail = ?3, dedupe = ?4, updated_at = max(?5, created_at + 1) WHERE id = ?1 AND title = ?6 AND detail = ?7",
            params![was.id, title, detail.trim(), key, now_ms(), was.title, was.detail])?;
        tx.commit()?;
        Ok(n == 1)
    }

    /// Delete a card, and remember it so that no scan brings it back.
    pub fn delete_parked(&self, id: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        tx.execute("INSERT INTO park_deleted(project_id, title, origin_title, source_item, send, evidence, category, at)
            SELECT project_id, title, origin_title, source_item, send, evidence, category, ?2 FROM parked WHERE id = ?1", params![id, now_ms()])?;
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
