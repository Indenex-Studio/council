//! Chats, seats, messages and raw events.

use super::{now_ms, Store};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Chat {
    pub id: String,
    pub project_id: Option<String>,
    pub association_generation: i64,
    pub kind: String, // ask | group | project
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Seat {
    pub id: String,
    pub chat_id: String,
    pub account_id: String,
    pub backend: String,
    pub label: String,
    pub session_id: Option<String>,
    pub role: String, // ask | group
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Message {
    pub id: String,
    pub chat_id: String,
    pub seat_id: Option<String>,
    /// user | seat | system | summary
    pub speaker: String,
    pub label: String,
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// running | done | failed | stopped | usage_limit | not_signed_in | timed_out
    pub status: String,
    pub elapsed_ms: Option<i64>,
    pub error: Option<String>,
    /// Ask: which prompt this belongs to. Group: round number.
    pub exchange: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewMessage<'a> {
    pub chat_id: &'a str,
    pub seat_id: Option<&'a str>,
    pub speaker: &'a str,
    pub label: &'a str,
    pub text: &'a str,
    pub status: &'a str,
    pub exchange: i64,
}

fn chat_row(r: &Row) -> rusqlite::Result<Chat> {
    Ok(Chat { id: r.get(0)?, project_id: r.get(1)?, kind: r.get(2)?, title: r.get(3)?, created_at: r.get(4)?, updated_at: r.get(5)?, association_generation: r.get(6)? })
}
fn seat_row(r: &Row) -> rusqlite::Result<Seat> {
    Ok(Seat { id: r.get(0)?, chat_id: r.get(1)?, account_id: r.get::<_, Option<String>>(2)?.unwrap_or_default(), backend: r.get(3)?, label: r.get(4)?, session_id: r.get(5)?, role: r.get(6)? })
}
fn msg_row(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        chat_id: r.get(1)?,
        seat_id: r.get(2)?,
        speaker: r.get(3)?,
        label: r.get(4)?,
        text: r.get(5)?,
        status: r.get(6)?,
        elapsed_ms: r.get(7)?,
        error: r.get(8)?,
        exchange: r.get(9)?,
        created_at: r.get(10)?,
        images: serde_json::from_str(&r.get::<_, String>(11)?).map_err(|e|
            rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(e)))?,
    })
}
const CHAT_COLS: &str = "id, project_id, kind, title, created_at, updated_at, association_generation";
const SEAT_COLS: &str = "id, chat_id, account_id, backend, label, session_id, role";
const MSG_COLS: &str = "id, chat_id, seat_id, speaker, label, text, status, elapsed_ms, error, exchange, created_at, images";

impl Store {
    pub fn create_chat(&self, kind: &str, title: &str) -> Result<Chat> {
        let id = uuid::Uuid::new_v4().to_string();
        let t = now_ms();
        self.conn().execute("INSERT INTO chats(id, kind, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)", params![id, kind, title, t])?;
        self.chat(&id)
    }

    pub fn chat(&self, id: &str) -> Result<Chat> {
        self.conn()
            .query_row(&format!("SELECT {CHAT_COLS} FROM chats WHERE id = ?1"), params![id], chat_row)
            .optional()?
            .with_context(|| format!("no chat with id {id}"))
    }

    /// Ask and group chats (not project chats), newest first.
    pub fn recent_chats(&self, limit: usize) -> Result<Vec<Chat>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {CHAT_COLS} FROM chats WHERE project_id IS NULL ORDER BY updated_at DESC LIMIT ?1"))?;
        let rows = st.query_map(params![limit as i64], chat_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // GROUP_LINK is held through dispatch on desktop and Remote. A project
    // ID alone cannot distinguish a delayed action after an A-B-A relink.
    pub fn check_chat_project(&self, id: &str, expected: Option<&str>, generation: i64) -> Result<Chat> {
        let chat = self.chat(id)?;
        if chat.project_id.as_deref() != expected || chat.association_generation != generation {
            bail!("The chat changed projects. Reopen it before continuing.");
        }
        Ok(chat)
    }

    pub fn check_chat_source(&self, kind: Option<&str>, id: Option<&str>, project: &str, generation: Option<i64>) -> Result<()> {
        if kind == Some("chat") {
            self.check_group_dispatch(id.context("Missing source chat")?, Some(project), generation.context("Missing chat generation")?)?;
        }
        Ok(())
    }

    pub fn check_group_dispatch(&self, id: &str, project: Option<&str>, generation: i64) -> Result<()> {
        if self.check_chat_project(id, project, generation)?.kind != "group" {
            bail!("Not a group chat");
        }
        Ok(())
    }

    pub fn has_running_message(&self, id: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE chat_id = ?1 AND status = 'running')", [id], |r| r.get(0))?)
    }

    pub fn set_chat_project_opt(&self, id: &str, project_id: Option<&str>, expected: Option<&str>, generation: i64) -> Result<()> {
        if self.conn().execute(
            "UPDATE chats SET project_id=?1 WHERE id=?2 AND kind='group' AND project_id IS ?3 AND association_generation=?4",
            params![project_id, id, expected, generation],
        )? != 1 {
            bail!("The group chat changed projects. Reopen it before continuing.");
        }
        Ok(())
    }

    pub fn set_chat_project(&self, id: &str, project_id: &str) -> Result<()> {
        self.conn().execute("UPDATE chats SET project_id = ?1 WHERE id = ?2", params![project_id, id])?;
        Ok(())
    }

    /// A project's group chats, newest first.
    pub fn project_group_chats(&self, project_id: &str) -> Result<Vec<Chat>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {CHAT_COLS} FROM chats WHERE project_id = ?1 AND kind = 'group' ORDER BY updated_at DESC"))?;
        let rows = st.query_map(params![project_id], chat_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_chat_kind(&self, id: &str, kind: &str) -> Result<()> {
        self.conn().execute("UPDATE chats SET kind = ?1, updated_at = ?2 WHERE id = ?3", params![kind, now_ms(), id])?;
        Ok(())
    }

    pub fn rename_chat(&self, id: &str, title: &str) -> Result<()> {
        let t = title.trim();
        if t.is_empty() || t.chars().count() > 120 {
            bail!("Title must be 1 to 120 characters");
        }
        if self.conn().execute("UPDATE chats SET title = ?1 WHERE id = ?2", params![t, id])? == 0 {
            bail!("no chat with id {id}");
        }
        Ok(())
    }

    pub fn touch_chat(&self, id: &str) -> Result<()> {
        self.conn().execute("UPDATE chats SET updated_at = ?1 WHERE id = ?2", params![now_ms(), id])?;
        Ok(())
    }

    pub fn delete_chat(&self, id: &str, expected: Option<&str>, generation: i64) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM events WHERE owner_kind = 'seat' AND owner_id IN (SELECT id FROM seats WHERE chat_id = ?1)", params![id])?;
        if tx.execute("DELETE FROM chats WHERE id=?1 AND project_id IS ?2 AND association_generation=?3", params![id, expected, generation])? != 1 {
            bail!("The chat changed projects or was deleted. Reopen it before continuing.");
        }
        tx.commit()?;
        Ok(())
    }

    pub fn add_seat(&self, chat_id: &str, account_id: &str, backend: &str, label: &str, role: &str) -> Result<Seat> {
        let id = uuid::Uuid::new_v4().to_string();
        let c = self.conn();
        let sort: i64 = c.query_row("SELECT COUNT(*) FROM seats WHERE chat_id = ?1", params![chat_id], |r| r.get(0))?;
        c.execute(
            "INSERT INTO seats(id, chat_id, account_id, backend, label, role, sort) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, chat_id, account_id, backend, label, role, sort],
        )?;
        drop(c);
        self.seat(&id)
    }

    pub fn seat(&self, id: &str) -> Result<Seat> {
        self.conn()
            .query_row(&format!("SELECT {SEAT_COLS} FROM seats WHERE id = ?1"), params![id], seat_row)
            .optional()?
            .with_context(|| format!("no seat with id {id}"))
    }

    pub fn seats(&self, chat_id: &str) -> Result<Vec<Seat>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {SEAT_COLS} FROM seats WHERE chat_id = ?1 ORDER BY sort"))?;
        let rows = st.query_map(params![chat_id], seat_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_seat_session(&self, seat_id: &str, session_id: Option<&str>) -> Result<()> {
        self.conn().execute("UPDATE seats SET session_id = ?1 WHERE id = ?2", params![session_id, seat_id])?;
        Ok(())
    }

    // Allocate the exchange, prompt and every seat receipt in one commit.
    // An acknowledgement lost after commit returns the same chat without
    // launching another set of CLI turns, including for a brand new chat.
    pub(crate) fn reserve_ask_exchange(
        &self, attempt: &crate::outgoing::Attempt, existing: Option<&str>, title: &str,
        accounts: &[String], label: &str, text: &str, images: &[String],
    ) -> Result<(String, Vec<(Seat, String)>)> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if !attempt.bind(&tx, ("ask", existing, accounts, text, images))? {
            let chat = tx.query_row("SELECT chat_id FROM messages WHERE id=?1 AND speaker='user'",
                [&attempt.id], |r| r.get(0)).context("The original Ask message is no longer available")?;
            return Ok((chat, vec![]));
        }
        let now = now_ms();
        let chat = match existing {
            Some(id) => {
                if tx.execute("UPDATE chats SET updated_at=?2 WHERE id=?1 AND kind='ask'", params![id, now])? != 1 {
                    bail!("This Ask chat was deleted or switched to a group");
                }
                id.to_owned()
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute("INSERT INTO chats(id,kind,title,created_at,updated_at) VALUES (?1,'ask',?2,?3,?3)", params![id,title,now])?;
                id
            }
        };
        let exchange: i64 = tx.query_row(
            "INSERT INTO messages(id,chat_id,speaker,label,text,exchange,created_at,images)
             SELECT ?1,?2,'user',?3,?4,COALESCE(MAX(exchange)+1,0),?5,?6 FROM messages WHERE chat_id=?2 RETURNING exchange",
            params![attempt.id,chat,label,text,now,serde_json::to_string(images)?], |r| r.get(0))?;
        let mut replies = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for account in accounts {
            if !seen.insert(account) { bail!("Duplicate Ask recipient"); }
            tx.execute(
                "INSERT INTO seats(id,chat_id,account_id,backend,label,role,sort)
                 SELECT ?1,?2,id,kind,name,'ask',(SELECT COUNT(*) FROM seats WHERE chat_id=?2)
                 FROM accounts WHERE id=?3 AND NOT EXISTS
                 (SELECT 1 FROM seats WHERE chat_id=?2 AND account_id=?3 AND role='ask')",
                params![uuid::Uuid::new_v4().to_string(),chat,account])?;
            let seat = tx.query_row(&format!("SELECT {SEAT_COLS} FROM seats WHERE chat_id=?1 AND account_id=?2
                AND role='ask' AND EXISTS (SELECT 1 FROM accounts WHERE id=?2) ORDER BY sort LIMIT 1"),
                params![chat,account], seat_row).context("Ask account no longer available")?;
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute("INSERT INTO messages(id,chat_id,seat_id,speaker,label,text,status,exchange,created_at,prompt_id)
                VALUES (?1,?2,?3,'seat',?4,'','running',?5,?6,?7)",
                params![id,chat,seat.id,seat.label,exchange,now,attempt.id])?;
            replies.push((seat, id));
        }
        tx.commit()?;
        Ok((chat, replies))
    }

    pub(crate) fn ask_prompt(&self, reply: &Message) -> Result<(Message, bool)> {
        let c = self.conn();
        // Older seats have no pointer. Only accept an unambiguous legacy exchange.
        let mut query = c.prepare(&format!("SELECT {MSG_COLS} FROM messages
            WHERE chat_id=?1 AND exchange=?2 AND speaker='user'
            AND id=COALESCE((SELECT prompt_id FROM messages WHERE id=?3),id) LIMIT 2"))?;
        let mut matches = query.query_map(params![reply.chat_id,reply.exchange,reply.id], msg_row)?;
        let prompt = matches.next().context("Original Ask prompt is missing")??;
        if matches.next().is_some() { bail!("Ambiguous legacy Ask exchange. Send a new prompt instead."); }
        let newer = c.query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE chat_id=?1 AND seat_id=?2 AND exchange>?3)",
            params![reply.chat_id,reply.seat_id,reply.exchange], |r| r.get(0))?;
        Ok((prompt, newer))
    }

    pub(crate) fn post_group_once(&self, attempt: &crate::outgoing::Attempt, chat: &Chat, label: &str, text: &str, images: &[String]) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        if attempt.bind(&tx, ("group", &chat.id, &chat.project_id, chat.association_generation, text, images))? {
            let now = now_ms();
            if tx.execute("UPDATE chats SET updated_at=?2 WHERE id=?1 AND kind='group' AND association_generation=?3",
                params![chat.id,now,chat.association_generation])? != 1 { bail!("Group changed. Reopen it before sending."); }
            tx.execute("INSERT INTO messages(id,chat_id,speaker,label,text,created_at,images)
                VALUES (?1,?2,'user',?3,?4,?5,?6)", params![attempt.id,chat.id,label,text,now,serde_json::to_string(images)?])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn add_message(&self, m: NewMessage) -> Result<Message> {
        self.add_message_with_images(m, &[])
    }

    pub fn add_message_with_images(&self, m: NewMessage, images: &[String]) -> Result<Message> {
        let id = uuid::Uuid::new_v4().to_string();
        self.conn().execute(
            "INSERT INTO messages(id, chat_id, seat_id, speaker, label, text, status, exchange, created_at, images) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![id, m.chat_id, m.seat_id, m.speaker, m.label, m.text, m.status, m.exchange, now_ms(), serde_json::to_string(images)?],
        )?;
        self.touch_chat(m.chat_id)?;
        self.message(&id)
    }

    pub fn message(&self, id: &str) -> Result<Message> {
        self.conn()
            .query_row(&format!("SELECT {MSG_COLS} FROM messages WHERE id = ?1"), params![id], msg_row)
            .optional()?
            .with_context(|| format!("no message with id {id}"))
    }

    pub fn finish_message(&self, id: &str, text: &str, status: &str, elapsed_ms: Option<i64>, error: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE messages SET text = ?1, status = ?2, elapsed_ms = ?3, error = ?4 WHERE id = ?5",
            params![text, status, elapsed_ms, error, id],
        )?;
        Ok(())
    }

    /// Put a finished reply back into the running state (Retry).
    pub fn restart_message(&self, id: &str) -> Result<()> {
        self.conn().execute("UPDATE messages SET text = '', status = 'running', elapsed_ms = NULL, error = NULL WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn messages(&self, chat_id: &str) -> Result<Vec<Message>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id = ?1 ORDER BY rowid"))?;
        let rows = st.query_map(params![chat_id], msg_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// An expanded view already has the rows through `after`. Page forward
    /// without rescanning history, and patch earlier retries by primary key.
    pub fn message_changes(&self, chat_id: &str, after: &str, refresh: &[String], limit: u32, running_after: Option<&str>) -> Result<(Vec<Message>, bool, Option<String>)> {
        let c = self.conn();
        let cursor: i64 = c.query_row("SELECT rowid FROM messages WHERE chat_id=?1 AND id=?2",
            params![chat_id, after], |r| r.get(0)).context("Invalid chat cursor")?;
        let n = limit.clamp(1, 120) as usize;
        let mut query = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id=?1 AND rowid>?2 ORDER BY rowid LIMIT ?3"))?;
        let mut added = query.query_map(params![chat_id, cursor, (n + 1) as i64], msg_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = added.len() > n;
        added.truncate(n);

        // A new retry can begin on a previously completed row. The partial
        // running index keeps this independent of the total history size.
        // Use the stable row key even if the previous page's last retry
        // finishes between reads. An offset would skip a still-running row.
        let lower: i64 = match running_after {
            Some(id) => c.query_row("SELECT rowid FROM messages WHERE chat_id=?1 AND id=?2 AND rowid<=?3",
                params![chat_id, id, cursor], |r| r.get(0)).context("Invalid running cursor")?,
            None => 0,
        };
        let mut running = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id=?1 AND status='running' AND rowid<=?2 AND rowid>?3 ORDER BY rowid LIMIT ?4"))?;
        let mut changed = running.query_map(params![chat_id, cursor, lower, (n + 1) as i64], msg_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let next = (changed.len() > n).then(|| changed[n - 1].id.clone());
        changed.truncate(n);
        let mut lookup = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id=?1 AND id=?2 AND rowid<=?3"))?;
        for id in refresh.iter().take(n) {
            if !changed.iter().any(|m| &m.id == id) {
                if let Some(m) = lookup.query_row(params![chat_id, id, cursor], msg_row).optional()? {
                    changed.push(m);
                }
            }
        }
        changed.append(&mut added);
        Ok((changed, more, next))
    }

    /// Walk the chat index backwards, stopping between exchanges for side-by-side Ask.
    pub fn recent_messages(&self, chat_id: &str, limit: u32, ask: bool) -> Result<(Vec<Message>, bool)> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id = ?1 ORDER BY rowid DESC"))?;
        let mut messages: Vec<Message> = Vec::new();
        let mut more = false;
        for row in st.query_map(params![chat_id], msg_row)? {
            let m = row?;
            if messages.len() >= limit.max(1) as usize && (!ask || messages.last().map(|last| last.exchange) != Some(m.exchange)) {
                more = true;
                break;
            }
            messages.push(m);
        }
        messages.reverse();
        if more {
            // A retry may still be running outside the current window.
            let mut pending = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id = ?1 AND status = 'running' ORDER BY rowid"))?;
            let mut earlier = Vec::new();
            for row in pending.query_map(params![chat_id], msg_row)? {
                let m = row?;
                if !messages.iter().any(|other| other.id == m.id) {
                    earlier.push(m);
                }
            }
            earlier.append(&mut messages);
            messages = earlier;
        }
        Ok((messages, more))
    }

    pub fn latest_summary(&self, chat_id: &str) -> Result<Option<String>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT text FROM messages WHERE chat_id = ?1 AND speaker = 'summary' AND status = 'done' ORDER BY rowid DESC")?;
        for row in st.query_map(params![chat_id], |r| r.get::<_, String>(0))? {
            let text = row?;
            if !text.trim().is_empty() {
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    pub fn has_answer(&self, chat_id: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE chat_id = ?1 AND speaker = 'seat' AND status = 'done')", params![chat_id], |r| r.get(0))?)
    }

    /// Replies left "running" by a crash or quit are not running any more.
    pub fn mark_interrupted(&self) -> Result<usize> {
        Ok(self.conn().execute("UPDATE messages SET status = 'stopped', error = 'Council was closed while this reply was running' WHERE status = 'running'", [])?)
    }

    /// Store a turn's raw stdout lines in one transaction.
    pub fn add_events(&self, owner_kind: &str, owner_id: &str, lines: &[String]) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let start: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM events WHERE owner_kind = ?1 AND owner_id = ?2", params![owner_kind, owner_id], |r| r.get(0))?;
        {
            let mut st = tx.prepare("INSERT INTO events(owner_kind, owner_id, seq, ts, raw) VALUES (?1, ?2, ?3, ?4, ?5)")?;
            let t = now_ms();
            for (i, l) in lines.iter().enumerate() {
                st.execute(params![owner_kind, owner_id, start + 1 + i as i64, t, l])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn event_count(&self, owner_id: &str) -> i64 {
        self.conn().query_row("SELECT COUNT(*) FROM events WHERE owner_id = ?1", params![owner_id], |r| r.get(0)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_rejects_a_relinked_post_even_before_notifications_arrive() {
        let s = Store::in_memory().unwrap();
        let id = s.create_chat("group", "Context").unwrap().id;
        s.conn().execute("INSERT INTO projects(id, name, created_at) VALUES ('A', 'First', 1), ('B', 'Second', 1)", []).unwrap();
        s.set_chat_project(&id, "A").unwrap();
        let posted = s.chat(&id).unwrap().association_generation;
        s.check_group_dispatch(&id, Some("A"), posted).unwrap();
        s.set_chat_project_opt(&id, Some("B"), Some("A"), posted).unwrap();
        s.set_chat_project_opt(&id, Some("A"), Some("B"), posted + 1).unwrap();
        assert!(s.check_group_dispatch(&id, Some("A"), posted).is_err());
        s.check_group_dispatch(&id, Some("A"), posted + 2).unwrap();
        assert!(s.delete_chat(&id, Some("A"), posted).is_err());
        assert!(s.set_chat_project_opt(&id, None, Some("A"), posted).is_err());
        assert!(s.check_chat_source(Some("chat"), Some(&id), "A", Some(posted)).is_err());
        assert!(s.check_chat_source(Some("chat"), Some(&id), "A", None).is_err());
        s.set_chat_project_opt(&id, None, Some("A"), posted + 2).unwrap();
        assert!(s.check_group_dispatch(&id, None, 0).is_err());
        s.check_group_dispatch(&id, None, posted + 3).unwrap();
    }

    #[test]
    fn group_actions_require_the_current_association_including_unlinked() {
        let s = Store::in_memory().unwrap();
        let id = s.create_chat("group", "Context").unwrap().id;
        s.check_group_dispatch(&id, None, 0).unwrap();
        assert!(s.check_group_dispatch(&id, Some("A"), 0).is_err());
        s.conn().execute("INSERT INTO projects(id, name, created_at) VALUES ('A', 'Test', 1)", []).unwrap();
        s.set_chat_project_opt(&id, Some("A"), None, 0).unwrap();
        assert!(s.check_group_dispatch(&id, None, 1).is_err());
        assert!(s.check_group_dispatch(&id, Some("B"), 1).is_err());
        s.check_group_dispatch(&id, Some("A"), 1).unwrap();
        s.check_chat_source(Some("chat"), Some(&id), "A", Some(1)).unwrap();
        assert!(s.check_chat_source(Some("chat"), None, "A", Some(1)).is_err());
        assert!(s.check_chat_source(Some("chat"), Some(&id), "B", Some(1)).is_err());
        assert!(s.check_chat_project(&id, None, 1).is_err());
        s.set_chat_project_opt(&id, None, Some("A"), 1).unwrap();
        assert!(s.check_chat_project(&id, Some("A"), 2).is_err());
        assert!(s.check_chat_source(Some("chat"), Some(&id), "A", Some(2)).is_err());
        s.check_chat_project(&s.create_chat("ask", "Ask").unwrap().id, None, 0).unwrap();
        assert!(!s.has_running_message(&id).unwrap());
        s.add_message(NewMessage { chat_id: &id, seat_id: None, speaker: "summary", label: "", text: "", status: "running", exchange: 0 }).unwrap();
        assert!(s.has_running_message(&id).unwrap());
    }

    #[test]
    fn running_pages_survive_completion_at_the_boundary() {
        let s = Store::in_memory().unwrap();
        let a = s.create_chat("ask", "A").unwrap();
        let ids: Vec<_> = (0..81).map(|i| s.add_message(NewMessage {
            chat_id: &a.id, seat_id: None, speaker: "seat", label: "", text: "old", status: "done", exchange: i,
        }).unwrap().id).collect();
        for id in &ids { s.restart_message(id).unwrap(); }
        let mut seen = Vec::new();
        let mut after: Option<String> = None;
        for size in [40, 40, 1] {
            let (page, more, next) = s.message_changes(&a.id, &ids[80], &[], 40, after.as_deref()).unwrap();
            assert_eq!(page.len(), size);
            assert!(!more);
            seen.extend(page.into_iter().map(|m| m.id));
            if let Some(id) = &next { s.finish_message(id, "finished", "done", None, None).unwrap(); }
            after = next;
        }
        assert!(after.is_none());
        assert_eq!(seen, ids);
    }

    #[test]
    fn expanded_changes_page_forward_and_refresh_only_this_chats_retries() {
        let s = Store::in_memory().unwrap();
        let a = s.create_chat("group", "A").unwrap();
        let b = s.create_chat("group", "B").unwrap();
        let add = |id: &str| s.add_message(NewMessage { chat_id: id, seat_id: None, speaker: "seat", label: "", text: "row", status: "done", exchange: 0 }).unwrap().id;
        let old = add(&a.id);
        let cursor = add(&a.id);
        let foreign = add(&b.id);
        let later: Vec<_> = (0..5).map(|_| add(&a.id)).collect();
        s.restart_message(&old).unwrap();
        let (first, more, _) = s.message_changes(&a.id, &cursor, &[], 3, None).unwrap();
        assert!(more);
        assert_eq!(first.len(), 4);
        assert_eq!(first[0].status, "running");
        assert_eq!(first[3].id, later[2]);
        s.finish_message(&old, "final", "done", None, None).unwrap();
        let (last, more, _) = s.message_changes(&a.id, &later[2], &[old, foreign.clone()], 3, None).unwrap();
        assert!(!more);
        assert_eq!(last.len(), 3);
        assert_eq!(last[0].text, "final");
        assert_eq!(last[2].id, later[4]);
        assert!(s.message_changes(&a.id, &foreign, &[], 3, None).is_err());
    }

    #[test]
    fn recent_messages_keep_exchanges_and_older_retries() {
        let s = Store::in_memory().unwrap();
        let c = s.create_chat("ask", "Test").unwrap();
        for exchange in 0..4 {
            for speaker in ["user", "seat"] {
                let status = if exchange == 0 && speaker == "seat" { "running" } else { "done" };
                s.add_message(NewMessage { chat_id: &c.id, seat_id: None, speaker, label: "", text: "test", status, exchange }).unwrap();
            }
        }
        let (ms, more) = s.recent_messages(&c.id, 3, true).unwrap();
        assert!(more && s.has_answer(&c.id).unwrap());
        assert_eq!(ms.iter().map(|m| m.exchange).collect::<Vec<_>>(), [0, 2, 2, 3, 3]);
        assert_eq!(s.recent_messages(&c.id, 3, false).unwrap().0.len(), 4);
        assert_eq!(s.recent_messages(&c.id, 8, true).unwrap(), (s.messages(&c.id).unwrap(), false));
    }

    #[test]
    fn chat_seat_message_lifecycle() {
        let s = Store::in_memory().unwrap();
        let c = s.create_chat("ask", "Hello").unwrap();
        let seat = s.add_seat(&c.id, "acc1", "claude", "Claude", "ask").unwrap();
        let seat2 = s.add_seat(&c.id, "acc2", "codex", "ChatGPT", "ask").unwrap();
        assert_eq!(s.seats(&c.id).unwrap().iter().map(|x| x.id.clone()).collect::<Vec<_>>(), [seat.id.clone(), seat2.id.clone()]);
        s.set_seat_session(&seat.id, Some("sess")).unwrap();
        assert_eq!(s.seat(&seat.id).unwrap().session_id.as_deref(), Some("sess"));

        s.add_message(NewMessage { chat_id: &c.id, seat_id: None, speaker: "user", label: "You", text: "hi", status: "done", exchange: 0 }).unwrap();
        let r = s.add_message(NewMessage { chat_id: &c.id, seat_id: Some(&seat.id), speaker: "seat", label: "Claude", text: "", status: "running", exchange: 0 }).unwrap();
        s.finish_message(&r.id, "hello", "done", Some(1200), None).unwrap();
        let ms = s.messages(&c.id).unwrap();
        assert_eq!(ms.len(), 2);
        assert_eq!((ms[1].text.as_str(), ms[1].status.as_str(), ms[1].elapsed_ms), ("hello", "done", Some(1200)));

        let before = s.chat_revision(&c.id).unwrap();
        s.restart_message(&r.id).unwrap();
        assert_eq!(s.chat_revision(&c.id).unwrap(), before + 1);
        assert_eq!(s.message(&r.id).unwrap().status, "running");
        assert_eq!(s.mark_interrupted().unwrap(), 1);

        s.add_events("seat", &seat.id, &["a".into(), "b".into()]).unwrap();
        s.add_events("seat", &seat.id, &["c".into()]).unwrap();
        assert_eq!(s.event_count(&seat.id), 3);

        assert_eq!(s.recent_chats(10).unwrap().len(), 1);
        s.set_chat_kind(&c.id, "group").unwrap();
        assert_eq!(s.chat(&c.id).unwrap().kind, "group");
        s.delete_chat(&c.id, None, 0).unwrap();
        assert!(s.chat(&c.id).is_err());
        assert!(s.messages(&c.id).unwrap().is_empty(), "messages cascade");
        assert_eq!(s.event_count(&seat.id), 0);
    }
}
