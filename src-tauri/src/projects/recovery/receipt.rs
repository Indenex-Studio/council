//! Keep the exec receipt of an unfinished Codex cloud turn when its monitor is replaced.
//!
//! Council has no read-only way to look at a cloud turn it stopped watching:
//! `codex exec resume --cloud` always sends a message, and a promptless resume
//! reads stdin. So nothing here contacts Codex, and nothing here settles a turn.
//!
//! What Council does have is its own evidence. The saved monitor binds one
//! receipt (`receipt_turn`, `receipt_item`, `receipt_binding`) to the worker's
//! generation, account, task and environment. Only a matching `thread.started`
//! on that stream sets it, and a busy rejection or a recorded result clears it.
//! A claim replaces the monitor, so [`keep_in`] writes the receipt to the
//! worker's timeline in the claim's own transaction: if either write fails,
//! both do. [`preserve`] does the same earlier at startup, for workers whose
//! claim comes later or not at all.
use crate::store::{now_ms, Item, Store, Thread};
use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::json;

/// The key of the preserved receipt in the timeline item's data.
pub(super) const KEY: &str = "codex_receipt";

/// A receipt read from one saved snapshot. Never built from a task ID alone.
#[derive(Debug, Clone, PartialEq)]
struct Receipt {
    turn: String,
    /// None for the task's first turn, which has no outbox row.
    item: Option<String>,
    excerpt: Option<String>,
    owner: Owner,
}

/// Whether the turn's own records name this worker's task, account and environment.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Owner {
    Confirmed,
    /// Saved before receipts carried their identity, for a turn without an outbox row.
    Unrecorded,
    /// They name another one, or not the message in flight.
    Conflicting,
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

/// The receipt of a turn whose outcome was never recorded.
fn read(tx: &Transaction<'_>, t: &Thread) -> Result<Option<Receipt>> {
    if !t.cloud || t.backend != "codex" || t.kind != "worker" || t.codex_history_only() { return Ok(None); }
    let Some(m) = &t.cloud_monitor else { return Ok(None) };
    let Some(turn) = m.receipt_turn.as_deref().filter(|turn| valid_turn(turn)) else { return Ok(None) };
    if matches!(m.state.as_str(), "completed" | "failed") { return Ok(None); }
    let mut found = Receipt { turn: turn.to_owned(), item: m.receipt_item.clone(), excerpt: None, owner: Owner::Conflicting };
    let named = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
    let bound = m.receipt_binding.as_ref().map(|b| b.matches(t));
    if !named(&t.session_id) || !named(&t.account_id) || bound == Some(false) { return Ok(Some(found)); }
    let Some(id) = &m.receipt_item else {
        found.owner = if bound.is_some() { Owner::Confirmed } else { Owner::Unrecorded };
        return Ok(Some(found));
    };
    // Only the oldest unresolved message can be the one in flight.
    let row = match Store::cloud_head_in(tx, &t.id)? {
        Some(row) if row.id == *id => row,
        _ => {
            // Settled by its result or by the user: nothing is unresolved.
            let settled: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM thread_items WHERE id=?1 AND thread_id=?2
                AND status IN ('cloud_sent','cloud_failed','cloud_acknowledged'))", params![id, t.id], |r| r.get(0))?;
            return Ok((!settled).then_some(found));
        }
    };
    let Some(data) = &row.data else { return Ok(Some(found)) };
    let env = data.get("env").filter(|env| env.is_null() || env.is_string());
    if row.kind == "user" && matches!(row.status.as_deref(), Some("cloud_uncertain" | "cloud_sending"))
        && data["session"].as_str() == t.session_id.as_deref() && data["account"].as_str() == t.account_id.as_deref()
        && env.is_some_and(|env| env.as_str() == t.cloud_env.as_deref()) {
        found.excerpt = Some(excerpt(&row.text));
        found.owner = Owner::Confirmed;
    }
    Ok(Some(found))
}

fn text(receipt: &Receipt, started: bool) -> String {
    let what = match (&receipt.excerpt, receipt.owner, started) {
        (_, Owner::Conflicting, _) => "Council stopped watching during a Codex turn, and its receipt doesn't match this worker's task, account or waiting message. Council doesn't attribute it to any of them.".to_owned(),
        (Some(quote), _, true) => format!("Council stopped watching during a turn that Codex had started for this message: \"{quote}\"."),
        (Some(quote), _, false) => format!("Council stopped watching just after Codex answered for this task while this message was being sent: \"{quote}\". Whether Codex accepted it or rejected it as busy was not observed."),
        (None, _, true) => "Council stopped watching during the task's first turn, which Codex had started.".to_owned(),
        (None, _, false) => "Council stopped watching just after Codex answered for this task's first turn.".to_owned(),
    };
    let next = if receipt.excerpt.is_some() {
        "Check chatgpt.com/codex, then acknowledge the message without resending."
    } else {
        "Check chatgpt.com/codex. Resume restores only the local monitor."
    };
    format!("{what} The result was not observed, and Council cannot read it back. Council did not contact Codex and will not send the message again. {next}")
}

/// Write the worker's unresolved receipt to its timeline unless it is already there. Called before
/// a claim changes the saved row.
pub(crate) fn keep_in(tx: &Transaction<'_>, id: &str) -> Result<Option<Item>> {
    let t = Store::thread_with_history_in(tx, id)?;
    match read(tx, &t)? {
        Some(receipt) => record(tx, &t, &receipt),
        None => Ok(None),
    }
}

fn record(tx: &Transaction<'_>, t: &Thread, receipt: &Receipt) -> Result<Option<Item>> {
    // Read whether the turn had started from the saved row itself: loading a
    // stopped worker already hides its old stream binding.
    let saved: Option<(bool, Option<i64>)> = tx.query_row(
        "SELECT coalesce(json_extract(cloud_monitor,'$.stream_generation')=generation
                AND json_extract(cloud_monitor,'$.disconnected')=0
                AND json_extract(cloud_monitor,'$.state') IN ('live','stale'),0),
            CASE WHEN json_type(cloud_monitor,'$.last_event')='integer' THEN json_extract(cloud_monitor,'$.last_event') END
         FROM threads WHERE id=?1 AND CASE WHEN json_valid(cloud_monitor) THEN json_extract(cloud_monitor,'$.receipt_turn')=?2 END
           AND NOT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='system'
               AND CASE WHEN json_valid(data) THEN json_extract(data,'$.codex_receipt.turn')=?2 END)",
        params![t.id, receipt.turn],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    let Some((started, observed)) = saved else { return Ok(None) };
    let mut data = json!({"turn": receipt.turn, "item": receipt.item, "started": started,
        "observed": observed, "generation": t.generation, "session": null, "account": null, "env": null});
    if receipt.owner == Owner::Confirmed {
        data["session"] = json!(t.session_id);
        data["account"] = json!(t.account_id);
        data["env"] = json!(t.cloud_env);
    }
    let item = Item {
        id: uuid::Uuid::new_v4().to_string(),
        thread_id: t.id.clone(),
        kind: "system".into(),
        label: "Council".into(),
        text: text(receipt, started),
        data: Some(json!({KEY: data})),
        status: None,
        ref_: Some(receipt.turn.clone()),
        created_at: now_ms(),
    };
    tx.execute(
        "INSERT INTO thread_items(id,thread_id,kind,label,text,data,created_at,ref) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![item.id, item.thread_id, item.kind, item.label, item.text,
            item.data.as_ref().map(|d| d.to_string()), item.created_at, item.ref_],
    )?;
    Ok(Some(item))
}

/// Keep the receipt of every worker that startup is about to restore. Call
/// it before the first restart claim. It reads and writes the local database
/// only, and one unreadable worker never costs the others their evidence.
/// A receipt that conflicts with its worker is left for the claim to report.
pub(super) fn preserve(store: &Store) -> Vec<Item> {
    let one = |id: &str| -> Result<Option<Item>> {
        let mut c = store.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let t = Store::thread_with_history_in(&tx, id)?;
        let receipt = read(&tx, &t)?.filter(|r| t.codex_interrupted() && r.owner != Owner::Conflicting);
        let Some(receipt) = receipt else { return Ok(None) };
        let item = record(&tx, &t, &receipt)?;
        tx.commit()?;
        Ok(item)
    };
    store.pending_codex_restores().unwrap_or_default().iter().filter_map(|id| one(id).ok().flatten()).collect()
}

#[cfg(test)]
mod tests;
