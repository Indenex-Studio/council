//! Chats, seats, messages and raw events.

use super::{now_ms, Store};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Chat {
    pub id: String,
    pub project_id: Option<String>,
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
    pub reply_source: Option<crate::replies::Quote>,
    pub reply: Option<crate::replies::Quote>,
    pub id: String,
    pub chat_id: String,
    pub seat_id: Option<String>,
    /// user | seat | system | summary
    pub speaker: String,
    pub label: String,
    pub text: String,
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
    Ok(Chat { id: r.get(0)?, project_id: r.get(1)?, kind: r.get(2)?, title: r.get(3)?, created_at: r.get(4)?, updated_at: r.get(5)? })
}
fn seat_row(r: &Row) -> rusqlite::Result<Seat> {
    Ok(Seat { id: r.get(0)?, chat_id: r.get(1)?, account_id: r.get::<_, Option<String>>(2)?.unwrap_or_default(), backend: r.get(3)?, label: r.get(4)?, session_id: r.get(5)?, role: r.get(6)? })
}
fn msg_row(r: &Row) -> rusqlite::Result<Message> {
    let mut row = Message {
        reply_source: None,
        reply: r.get::<_, Option<String>>(11)?.and_then(|s| serde_json::from_str(&s).ok()),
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
    };
    if matches!(row.speaker.as_str(), "user" | "seat" | "summary") && row.status != "running" && !row.text.trim().is_empty() {
        row.reply_source = Some(crate::replies::snapshot(&row.id, &row.label, &row.text));
    }
    Ok(row)
}
const CHAT_COLS: &str = "id, project_id, kind, title, created_at, updated_at";
const SEAT_COLS: &str = "id, chat_id, account_id, backend, label, session_id, role";
const MSG_COLS: &str = "id, chat_id, seat_id, speaker, label, text, status, elapsed_ms, error, exchange, created_at, reply";

impl Store {
    pub fn create_chat(&self, kind: &str, title: &str) -> Result<Chat> {
        let id = uuid::Uuid::new_v4().to_string();
        let t = now_ms();
        self.conn().execute("INSERT INTO chats(id, kind, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)", params![id, kind, title, t])?;
        self.chat(&id)
    }

    // The route is a recovery record even if seat or prompt insertion fails.
    // Never commit an empty first chat without a way to find it on retry.
    pub(crate) fn first_ask(&self, attempt: &str, title: &str, recipients: &[String]) -> Result<Chat> {
        let route = serde_json::to_string(recipients)?;
        let mut db = self.conn();
        let tx = db.transaction()?;
        let bound: Option<String> = tx.query_row(
            "SELECT chat_id FROM send_routes WHERE id = ?1", [attempt], |r| r.get(0),
        ).optional()?;
        let id = match bound {
            Some(id) => id,
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute("INSERT INTO chats(id, kind, title, created_at, updated_at) VALUES (?1, 'ask', ?2, ?3, ?3)",
                    params![id, title, now_ms()])?;
                id
            }
        };
        Self::bind_route_on(&tx, attempt, None, None, Some(&id), &route)?;
        let chat = tx.query_row(&format!("SELECT {CHAT_COLS} FROM chats WHERE id = ?1"), [&id], chat_row)?;
        tx.commit()?;
        Ok(chat)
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

    pub fn set_chat_project_opt(&self, id: &str, project_id: Option<&str>) -> Result<()> {
        self.conn().execute("UPDATE chats SET project_id = ?1 WHERE id = ?2", params![project_id, id])?;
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

    pub fn delete_chat(&self, id: &str) -> Result<()> {
        let c = self.conn();
        c.execute("DELETE FROM events WHERE owner_kind = 'seat' AND owner_id IN (SELECT id FROM seats WHERE chat_id = ?1)", params![id])?;
        if c.execute("DELETE FROM chats WHERE id = ?1", params![id])? == 0 {
            bail!("no chat with id {id}");
        }
        Ok(())
    }

    pub fn add_seat(&self, chat_id: &str, account_id: &str, backend: &str, label: &str, role: &str) -> Result<Seat> {
        let id = uuid::Uuid::new_v4().to_string();
        let c = self.conn();
        // Two first prompts can both have observed an empty seat list.
        // Recheck under the same connection lock used for insertion.
        if role == "ask" {
            if let Some(seat) = c.query_row(
                &format!("SELECT {SEAT_COLS} FROM seats WHERE chat_id=?1 AND account_id=?2 AND role='ask' ORDER BY sort LIMIT 1"),
                params![chat_id, account_id], seat_row,
            ).optional()? {
                return Ok(seat);
            }
        }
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

    pub(crate) fn has_newer_ask_turn(&self, seat: &Seat, exchange: i64) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE chat_id=?1 AND seat_id=?2
             AND speaker='seat' AND exchange>?3)",
            params![seat.chat_id, seat.id, exchange], |r| r.get(0),
        )?)
    }

    pub(crate) fn begin_ask_run(&self, seat: &Seat) -> Result<(i64, Option<String>)> {
        Ok(self.conn().query_row(
            "UPDATE seats SET generation=generation+1 WHERE id=?1 AND account_id=?2 AND role='ask'
             AND EXISTS (SELECT 1 FROM chats WHERE id=seats.chat_id AND kind='ask')
             RETURNING generation, session_id",
            params![seat.id, seat.account_id], |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    pub(crate) fn save_ask_session(&self, seat: &Seat, generation: i64, session: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE seats SET session_id=?4 WHERE id=?1 AND account_id=?2 AND generation=?3 AND role='ask'
             AND session_id IS NULL AND EXISTS (SELECT 1 FROM accounts WHERE id=?2)
             AND EXISTS (SELECT 1 FROM chats WHERE id=seats.chat_id AND kind='ask')",
            params![seat.id, seat.account_id, generation, session],
        )? == 1)
    }

    #[cfg(test)]
    pub fn set_seat_session(&self, seat_id: &str, session_id: Option<&str>) -> Result<()> {
        self.conn().execute("UPDATE seats SET session_id = ?1 WHERE id = ?2", params![session_id, seat_id])?;
        Ok(())
    }

    pub fn add_message(&self, m: NewMessage) -> Result<Message> {
        self.add_quoted_message(m, None)
    }

    pub fn add_quoted_message(&self, m: NewMessage, reply: Option<&crate::replies::Quote>) -> Result<Message> {
        self.insert_message(&uuid::Uuid::new_v4().to_string(), m, reply)
    }

    // A committed exchange always includes every seat receipt. Only the
    // transaction creating the prompt may dispatch it. After a crash,
    // mark_interrupted stops running receipts, even if launch was uncertain.
    pub(crate) fn reserve_ask_exchange(
        &self, id: &str, chat: &str, label: &str, prompt: &str, reply: Option<&crate::replies::Quote>,
        seats: &[Seat],
    ) -> Result<(i64, bool)> {
        let reply = reply.map(serde_json::to_string).transpose()?;
        let mut db = self.conn();
        let tx = db.transaction()?;
        let now = now_ms();
        let previous: Option<i64> = tx.query_row(
            "SELECT exchange FROM messages WHERE id=?1 AND chat_id=?2 AND speaker='user'",
            params![id, chat], |r| r.get(0),
        ).optional()?;
        let exchange = match previous {
            Some(exchange) => exchange,
            None => {
                if tx.execute("UPDATE chats SET updated_at=?2 WHERE id=?1 AND kind='ask'", params![chat, now])? != 1 {
                    bail!("This conversation is no longer an Ask chat");
                }
                tx.query_row(
                    "INSERT INTO messages(id, chat_id, speaker, label, text, status, exchange, created_at, reply)
                     SELECT ?1, ?2, 'user', ?3, ?4, 'done', COALESCE(MAX(exchange)+1, 0), ?5, ?6
                     FROM messages WHERE chat_id=?2 RETURNING exchange",
                    params![id, chat, label, prompt, now, reply], |r| r.get(0),
                )?
            }
        };
        for seat in seats {
            let receipt = format!("{id}-{}", seat.id);
            // Older builds could persist a prompt with only some receipts.
            // Surface any gap without injecting an old turn into a newer session.
            if previous.is_some() && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE id=?1)", [&receipt], |r| r.get::<_, bool>(0),
            )? {
                continue;
            }
            let (status, error) = if previous.is_some() {
                ("stopped", Some("Submission interrupted. Check the conversation before sending again."))
            } else {
                ("running", None)
            };
            let count = tx.execute(
                "INSERT INTO messages(id, chat_id, seat_id, speaker, label, text, status, exchange, created_at, error)
                 SELECT ?1, ?2, s.id, 'seat', s.label, '', ?3, ?4, ?5, ?6
                 FROM seats s JOIN accounts a ON a.id=s.account_id
                 WHERE s.id=?7 AND s.chat_id=?2 AND s.role='ask' AND s.account_id=?8",
                params![receipt, chat, status, exchange, now, error, seat.id, seat.account_id],
            )?;
            if count != 1 {
                bail!("An Ask seat changed. Check the recipients before sending.");
            }
        }
        tx.commit()?;
        Ok((exchange, previous.is_none()))
    }

    pub(crate) fn insert_message(&self, id: &str, m: NewMessage, reply: Option<&crate::replies::Quote>) -> Result<Message> {
        let reply = reply.map(serde_json::to_string).transpose()?;
        self.conn().execute(
            "INSERT INTO messages(id, chat_id, seat_id, speaker, label, text, status, exchange, created_at, reply) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![id, m.chat_id, m.seat_id, m.speaker, m.label, m.text, m.status, m.exchange, now_ms(), reply],
        )?;
        self.touch_chat(m.chat_id)?;
        self.message(id)
    }

    pub fn message(&self, id: &str) -> Result<Message> {
        self.find_message(id)?.with_context(|| format!("no message with id {id}"))
    }

    pub(crate) fn find_message(&self, id: &str) -> Result<Option<Message>> {
        Ok(self.conn()
            .query_row(&format!("SELECT {MSG_COLS} FROM messages WHERE id = ?1"), params![id], msg_row)
            .optional()?)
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
        // Also protect the interval between initial insertion and registration.
        let changed = self.conn().execute(
            "UPDATE messages SET text='', status='running', elapsed_ms=NULL, error=NULL
             WHERE id=?1 AND status!='running'", [id],
        )?;
        if changed != 1 {
            bail!("That reply is still running or no longer exists");
        }
        Ok(())
    }

    pub fn messages(&self, chat_id: &str) -> Result<Vec<Message>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {MSG_COLS} FROM messages WHERE chat_id = ?1 ORDER BY rowid"))?;
        let rows = st.query_map(params![chat_id], msg_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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
    fn ask_session_rejects_superseded_runs_and_wrong_accounts() {
        let s = Store::in_memory().unwrap();
        let a = s.add_account(crate::backends::BackendKind::Claude, "First", None).unwrap();
        let chat = s.create_chat("ask", "Test").unwrap();
        let mut seat = s.add_seat(&chat.id, &a.id, "claude", "First", "ask").unwrap();
        let (old, _) = s.begin_ask_run(&seat).unwrap();
        let (current, _) = s.begin_ask_run(&seat).unwrap();
        assert!(!s.save_ask_session(&seat, old, "late").unwrap());
        seat.account_id = "other".into();
        assert!(!s.save_ask_session(&seat, current, "wrong").unwrap());
        seat.account_id = a.id;
        assert!(s.save_ask_session(&seat, current, "current").unwrap());
        assert_eq!(s.begin_ask_run(&seat).unwrap().1.as_deref(), Some("current"));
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

        s.restart_message(&r.id).unwrap();
        assert_eq!(s.message(&r.id).unwrap().status, "running");
        assert_eq!(s.mark_interrupted().unwrap(), 1);

        s.add_events("seat", &seat.id, &["a".into(), "b".into()]).unwrap();
        s.add_events("seat", &seat.id, &["c".into()]).unwrap();
        assert_eq!(s.event_count(&seat.id), 3);

        assert_eq!(s.recent_chats(10).unwrap().len(), 1);
        s.set_chat_kind(&c.id, "group").unwrap();
        assert_eq!(s.chat(&c.id).unwrap().kind, "group");
        s.delete_chat(&c.id).unwrap();
        assert!(s.chat(&c.id).is_err());
        assert!(s.messages(&c.id).unwrap().is_empty(), "messages cascade");
        assert_eq!(s.event_count(&seat.id), 0);
    }
}
