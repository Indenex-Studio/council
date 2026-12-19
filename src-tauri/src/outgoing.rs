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

pub struct Attempt {
    pub id: String,
}

impl Attempt {
    pub fn begin(token: Option<&str>, payload: impl Serialize) -> Result<Self> {
        let token = token.map(Uuid::parse_str).transpose()?.unwrap_or_else(Uuid::new_v4);
        let id = format!("send-{:x}", Sha256::digest(serde_json::to_vec(&(token.to_string(), payload))?));
        ensure!(ACTIVE.lock().unwrap().insert(id.clone()), "This message is already being sent");
        Ok(Self { id })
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
                store.update_item(&row.id, None, None, Some("sending"))?
            }
            None => {
                let row = store.add_item(thread, "user", label, text, data, Some("sending"), Some(&self.id))?;
                emit_item(sink, &row);
                row
            }
        };
        let result = dispatch.await;
        let status = if result.is_ok() { "sent" } else { "failed" };
        let updated = store.update_item(&item.id, None, None, Some(status))?;
        emit(sink, thread, "item_updated", json!({"item": updated}));
        result.map(|_| true)
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_requests_are_rejected_and_changed_payloads_are_distinct() {
        let token = Uuid::new_v4().to_string();
        let first = Attempt::begin(Some(&token), ("a", "hi")).unwrap();
        assert!(Attempt::begin(Some(&token), ("a", "hi")).is_err());
        assert_ne!(first.id, Attempt::begin(Some(&token), ("b", "hi")).unwrap().id);
        assert_ne!(first.id, Attempt::begin(Some(&token), ("a", "edited")).unwrap().id);
    }
}
