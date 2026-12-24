//! Keep the exec receipt of an interrupted Codex cloud turn across a restart.
//!
//! Council has no read-only way to look at a cloud turn it stopped watching:
//! `codex exec resume --cloud` always sends a message, and a promptless resume
//! reads stdin. So nothing here contacts Codex, and nothing here settles a turn.
//!
//! What Council does have is its own evidence. The saved monitor binds one
//! receipt (`receipt_turn`, `receipt_item`) to the worker's generation, account,
//! task and environment. Only a matching `thread.started` on that stream sets
//! it, a busy rejection or a recorded result clears it, and the restart claim
//! erases it with the old generation. [`preserve`] copies it into the worker's
//! timeline first, once per receipt, so the unresolved message stays told apart
//! from one that was merely being sent.
use crate::store::{now_ms, Item, Store, Thread};
use anyhow::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::json;

/// The key of the preserved receipt in the timeline item's data.
pub(super) const KEY: &str = "codex_receipt";

/// A receipt read from one saved snapshot. Never built from a task ID alone.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Receipt {
    turn: String,
    /// None for the task's first turn, which has no outbox row.
    item: Option<String>,
    excerpt: Option<String>,
}

// Council's own turn label. It is written to the timeline, so accept only
// the shape Council generates.
fn valid_turn(turn: &str) -> bool {
    !turn.is_empty() && turn.len() <= 64 && turn.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn excerpt(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 80 { return line; }
    format!("{}…", line.chars().take(80).collect::<String>())
}

/// The receipt of the turn that was running when Council closed, if the
/// saved worker, monitor and outbox row all name the same account, task and
/// environment. Anything else is no evidence.
pub(super) fn read(t: &Thread, head: Option<&Item>) -> Option<Receipt> {
    if !t.codex_interrupted() { return None; }
    let m = t.cloud_monitor.as_ref()?;
    let turn = m.receipt_turn.as_deref().filter(|turn| valid_turn(turn))?;
    let session = t.session_id.as_deref().filter(|s| !s.trim().is_empty())?;
    let account = t.account_id.as_deref().filter(|a| !a.trim().is_empty())?;
    // A passive observer never held a receipt, and a recorded outcome or a
    // timed-out hold leaves nothing unresolved to keep.
    if m.passive || matches!(m.state.as_str(), "completed" | "failed")
        || m.recovery.as_ref().is_some_and(|r| r.timed_out) {
        return None;
    }
    let excerpt = match (m.receipt_item.as_deref(), head) {
        (None, _) => None,
        // Only the oldest unresolved message can be the one in flight.
        (Some(id), Some(row)) if row.id == id => {
            let data = row.data.as_ref()?;
            let env = data.get("env")?;
            if row.thread_id != t.id || row.kind != "user"
                || !matches!(row.status.as_deref(), Some("cloud_uncertain" | "cloud_sending"))
                || data["session"].as_str() != Some(session) || data["account"].as_str() != Some(account)
                || !(env.is_null() || env.is_string()) || env.as_str() != t.cloud_env.as_deref() {
                return None;
            }
            Some(excerpt(&row.text))
        }
        _ => return None,
    };
    Some(Receipt { turn: turn.to_owned(), item: m.receipt_item.clone(), excerpt })
}

fn text(receipt: &Receipt, started: bool) -> String {
    let what = match (&receipt.excerpt, started) {
        (Some(quote), true) => format!("Council closed during a turn that Codex had started for this message: \"{quote}\"."),
        (Some(quote), false) => format!("Council closed just after Codex answered for this task while this message was being sent: \"{quote}\". Whether Codex accepted it or rejected it as busy was not observed."),
        (None, true) => "Council closed during the task's first turn, which Codex had started.".to_owned(),
        (None, false) => "Council closed just after Codex answered for this task's first turn.".to_owned(),
    };
    let next = if receipt.item.is_some() {
        "Check chatgpt.com/codex, then acknowledge the message without resending."
    } else {
        "Check chatgpt.com/codex. Resume restores only the local monitor."
    };
    format!("{what} The result was not observed, and Council cannot read it back. Council did not contact Codex and will not send the message again. {next}")
}

/// Write the receipt to the worker's timeline unless it is already there.
/// The saved row is checked again under the writer lock, so a claim or a
/// manual acknowledgement that got there first wins.
pub(super) fn record(store: &Store, t: &Thread, receipt: &Receipt) -> Result<Option<Item>> {
    let mut c = store.conn();
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Read whether the turn had started from the saved row itself: loading a
    // stopped worker already hides its old stream binding.
    let saved: Option<(bool, Option<i64>)> = tx.query_row(
        "SELECT coalesce(json_extract(cloud_monitor,'$.stream_generation')=generation
                AND json_extract(cloud_monitor,'$.disconnected')=0
                AND json_extract(cloud_monitor,'$.state') IN ('live','stale'),0),
            CASE WHEN json_type(cloud_monitor,'$.last_event')='integer' THEN json_extract(cloud_monitor,'$.last_event') END
         FROM threads WHERE id=?1 AND generation=?2 AND account_id=?3 AND session_id=?4 AND cloud_env IS ?5
           AND status='stopped' AND kind='worker' AND cloud=1 AND backend='codex' AND cloud_phase='sent'
           AND CASE WHEN json_valid(cloud_monitor) THEN json_extract(cloud_monitor,'$.receipt_turn')=?6
               AND json_extract(cloud_monitor,'$.receipt_item') IS ?7 END
           AND (?7 IS NULL OR EXISTS(SELECT 1 FROM thread_items WHERE id=?7 AND thread_id=?1 AND kind='user'
               AND status IN ('cloud_uncertain','cloud_sending')))
           AND NOT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='system'
               AND CASE WHEN json_valid(data) THEN json_extract(data,'$.codex_receipt.turn')=?6 END)",
        params![t.id, t.generation, t.account_id, t.session_id, t.cloud_env, receipt.turn, receipt.item],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    let Some((started, observed)) = saved else { return Ok(None) };
    let item = Item {
        id: uuid::Uuid::new_v4().to_string(),
        thread_id: t.id.clone(),
        kind: "system".into(),
        label: "Council".into(),
        text: text(receipt, started),
        data: Some(json!({KEY: {"turn": receipt.turn, "item": receipt.item, "started": started,
            "observed": observed, "generation": t.generation, "session": t.session_id,
            "account": t.account_id, "env": t.cloud_env}})),
        status: None,
        ref_: None,
        created_at: now_ms(),
    };
    tx.execute(
        "INSERT INTO thread_items(id,thread_id,kind,label,text,data,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![item.id, item.thread_id, item.kind, item.label, item.text,
            item.data.as_ref().map(|d| d.to_string()), item.created_at],
    )?;
    tx.commit()?;
    Ok(Some(item))
}

/// Keep the receipt of every worker that startup is about to restore. Call
/// it before the first restart claim. It reads and writes the local database
/// only, and one unreadable worker never costs the others their evidence.
pub(super) fn preserve(store: &Store) -> Vec<Item> {
    let mut kept = Vec::new();
    for id in store.pending_codex_restores().unwrap_or_default() {
        let Ok(t) = store.thread(&id) else { continue };
        let Ok(head) = store.cloud_head(&id) else { continue };
        let Some(receipt) = read(&t, head.as_ref()) else { continue };
        if let Ok(Some(item)) = record(store, &t, &receipt) { kept.push(item); }
    }
    kept
}

#[cfg(test)]
mod tests;
