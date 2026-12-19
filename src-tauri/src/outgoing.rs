//! A send ID survives transport errors. Bind it to the conversation and
//! payload so it cannot alias another request. The history rows are receipts.
use crate::{chats::Sink, projects::worker::{emit, emit_item}, store::Store};
use anyhow::{ensure, Result};
use serde::Serialize;
use crate::store::{Item, Thread};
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

    pub fn bind_chat(&self, store: &Store, chat: &str, recipients: impl Serialize) -> Result<()> {
        store.bind_route(&self.id, None, None, Some(chat), &serde_json::to_string(&recipients)?)
    }

    pub fn bind_worker(&self, store: &Store, thread: &Thread) -> Result<()> {
        let route = (&thread.account_id, &thread.model, thread.cloud, &thread.cloud_env);
        store.bind_route(&self.id, None, Some(&thread.id), None, &serde_json::to_string(&route)?)?;
        authorize(store, &thread.id, thread.account_id.as_deref().unwrap_or_default())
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
        let status = if result.is_ok() { "sent" } else { "failed" };
        let updated = store.record_delivery(&item, status)?;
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

/// Combine mirror rows without discarding the second seat's outcome.
/// A planned seat with no receipt never reached the dispatch step.
pub fn merge_project(rows: Vec<(&str, Item)>) -> Vec<Item> {
    let mut merged: Vec<Item> = Vec::new();
    let mut positions = std::collections::HashMap::<String, usize>::new();
    for (role, mut row) in rows {
        let Some(key) = row.data.as_ref().and_then(|d| d["chat"].as_str()).map(str::to_owned) else {
            merged.push(row);
            continue;
        };
        let index = *positions.entry(key).or_insert(merged.len());
        let status = row.status.clone();
        if index == merged.len() {
            if let Some(data) = row.data.as_mut() {
                let mut delivery = data["delivery"].as_object().cloned().unwrap_or_default();
                if let Some(roles) = data["recipients"].as_array() {
                    for name in roles.iter().filter_map(Value::as_str) {
                        delivery.entry(name).or_insert(json!("not_attempted"));
                    }
                }
                data["delivery"] = Value::Object(delivery);
            }
            merged.push(row);
        }
        if let Some(status) = status {
            if let Some(data) = merged[index].data.as_mut() {
                data["delivery"][role] = json!(status);
            }
        }
    }
    for row in &mut merged {
        if let Some(states) = row.data.as_ref().and_then(|d| d["delivery"].as_object()) {
            // Never let a successful first receipt mask a second failure.
            if let Some(status) = ["failed", "sending", "not_attempted", "sent"].into_iter()
                .find(|status| states.values().any(|s| s.as_str() == Some(*status))) {
                row.status = Some(status.to_string());
            }
        }
    }
    merged.sort_by_key(|i| i.created_at);
    merged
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
