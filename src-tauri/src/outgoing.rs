//! A send ID survives transport errors. Bind it to the conversation and
//! payload so it cannot alias another request. The history rows are receipts.
use crate::{chats::Sink, projects::worker::{emit, emit_item}, store::Store};
use anyhow::{ensure, Result};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, future::Future, sync::{LazyLock, Mutex}};
use uuid::Uuid;

// One Council process owns the worker queues. Don't hold a lock over await.
static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

#[derive(Debug)]
pub struct UnconfirmedCloudSend;

impl std::fmt::Display for UnconfirmedCloudSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Follow-up unconfirmed. Check the Claude session before retrying")
    }
}

/// What a send is bound to: its conversation, content and recipients.
pub(crate) fn binding(payload: impl Serialize) -> Result<Vec<u8>> {
    Ok(Sha256::digest(serde_json::to_vec(&payload)?).to_vec())
}

pub struct Attempt {
    pub id: String,
}

impl Attempt {
    pub fn begin(token: Option<&str>) -> Result<Self> {
        let token = token.map(Uuid::parse_str).transpose()?.unwrap_or_else(Uuid::new_v4);
        let id = format!("send-{token}");
        ensure!(ACTIVE.lock().unwrap().insert(id.clone()), "This message is already being sent");
        Ok(Self { id })
    }

    // Bind once, including the ordered attachment IDs and actual recipients.
    // A stale client must not turn a replay into a different delivery.
    pub fn bind(&self, c: &rusqlite::Connection, payload: impl Serialize) -> Result<bool> {
        let hash = binding(payload)?;
        let args = rusqlite::params![self.id, hash];
        if c.execute("INSERT INTO send_routes VALUES (?1, ?2) ON CONFLICT DO NOTHING", args)? == 1 {
            return Ok(true);
        }
        ensure!(c.query_row("SELECT binding=?2 FROM send_routes WHERE id=?1", args, |r| r.get::<_, bool>(0))?,
            "Message, attachments or recipients changed. Check delivery history before sending again.");
        Ok(false)
    }

    // A successful enqueue is the delivery boundary. An interrupted process
    // may leave an ambiguous 'sending' row. Never replay that automatically.
    pub async fn deliver(
        &self, store: &Store, sink: &Sink, thread: &str, label: &str,
        text: &str, data: Option<&Value>, dispatch: impl Future<Output = Result<()>>,
    ) -> Result<bool> {
        let item = match store.item_by_ref(thread, "user", &self.id)? {
            Some(row) if row.status.as_deref() == Some("sent") => return Ok(false),
            Some(row) => {
                ensure!(row.status.as_deref() == Some("failed"), "Delivery uncertain. Check this conversation before sending again.");
                row
            }
            None => {
                let row = store.add_item(thread, "user", label, text, data, Some("sending"), Some(&self.id))?;
                emit_item(sink, &row);
                row
            }
        };
        let item = store.record_delivery(&item, "sending")?;
        emit(sink, thread, "item_updated", json!({"item": item}));
        let result = dispatch.await;
        // A web follow-up can fail after the provider accepted it. Retain
        // the unconfirmed receipt instead of allowing a duplicate dispatch.
        if result.as_ref().is_err_and(|e| e.is::<UnconfirmedCloudSend>()) {
            return result.map(|_| true);
        }
        let status = if result.is_ok() { "sent" } else { "failed" };
        let updated = store.record_delivery(&item, status)
            .map_err(|_| anyhow::anyhow!("Delivery uncertain. Check this conversation before sending again."))?;
        emit(sink, thread, "item_updated", json!({"item": updated}));
        result.map(|_| true)
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.id);
    }
}

/// Recheck the stored owner and the actual process identity at queue handoff.
/// A removed account or a stale process cannot receive a new message.
pub fn authorize(store: &Store, thread: &str, account: &str) -> Result<()> {
    let t = store.thread(thread)?;
    let project = store.project(&t.project_id)?;
    let current = match t.kind.as_str() {
        "coordinator" => project.coordinator_account_id,
        "reviewer" => project.reviewer_account_id,
        "worker" => t.account_id.clone(),
        _ => None,
    };
    ensure!(t.account_id.as_deref() == Some(account) && current.as_deref() == Some(account),
        "Recipient changed. Check the selected account and stop any previous session.");
    store.account(account)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_remote_cannot_overlap_the_same_send() {
        let token = Uuid::new_v4();
        let active = Attempt::begin(Some(&token.simple().to_string())).unwrap();
        assert!(Attempt::begin(Some(&token.to_string())).is_err());
        drop(active);
        assert!(Attempt::begin(Some(&token.to_string())).is_ok());
    }
}
