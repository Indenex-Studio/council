//! Scope live approval IDs to one CLI process and its originating turn.
use serde_json::Value;

#[derive(Clone)]
pub(super) struct Request {
    pub rpc: Value,
    pub input: Value,
    pub turn: Option<String>,
}

impl Request {
    pub fn matches(&self, turn: Option<&str>, rpc: Option<&Value>, item: Option<&Value>) -> bool {
        self.turn.as_deref() == turn
            && rpc.map_or(true, |id| !id.is_null() && self.rpc == *id)
            && item.map_or(true, |id| !id.is_null() && self.input["itemId"] == *id)
    }
}

pub(super) fn retire(
    store: &crate::store::Store,
    thread: &str,
    requests: &mut std::collections::HashMap<String, Request>,
    turn: Option<&str>,
    rpc: Option<&Value>,
    item: Option<&Value>,
) -> anyhow::Result<Vec<crate::store::Item>> {
    let keys: Vec<_> = requests
        .iter()
        .filter(|(_, r)| r.matches(turn, rpc, item))
        .map(|(key, _)| key.clone())
        .collect();
    let mut updates = Vec::new();
    for key in keys {
        if let Some(card) = store.expire_request(thread, &key)? {
            updates.push(card);
        }
        requests.remove(&key);
    }
    Ok(updates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interrupt_expires_the_active_turn_only_and_keeps_resume_explicit() {
        let s = crate::store::Store::in_memory().unwrap();
        let p = s
            .create_project(&crate::store::ProjectInput {
                name: "Demo".into(),
                short: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let t = s
            .create_thread(
                &p.id,
                "Task",
                "Task",
                "codex",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        let mut requests = std::collections::HashMap::new();
        let cards = [("first", 1), ("first", 2), ("other", 3)].map(|(turn, rpc)| {
            let id = s
                .add_item(&t.id, "approval", "Bash", "Run?", None, Some("open"), None)
                .unwrap()
                .id;
            requests.insert(
                id.clone(),
                Request {
                    rpc: json!(rpc),
                    input: json!({"itemId":"edit"}),
                    turn: Some(turn.to_owned()),
                },
            );
            id
        });
        let cancel = retire(
            &s,
            &t.id,
            &mut requests,
            Some("first"),
            Some(&json!(1)),
            None,
        )
        .unwrap();
        assert_eq!(cancel.len(), 1);
        assert_eq!(cancel[0].id, cards[0]);
        s.set_delivery_paused(&t.id, true).unwrap();
        let expired = retire(&s, &t.id, &mut requests, Some("first"), None, None).unwrap();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].id, cards[1]);
        assert!(retire(&s, &t.id, &mut requests, Some("first"), None, None)
            .unwrap()
            .is_empty());
        assert_eq!(s.item(&cards[2]).unwrap().status.as_deref(), Some("open"));
        assert!(requests.contains_key(&cards[2]));
        retire(&s, &t.id, &mut requests, Some("other"), None, None).unwrap();
        s.set_thread_status(&t.id, "idle", None).unwrap();
        assert!(s.open_decisions().unwrap().is_empty());
        assert!(s.require_dispatch_clear(&t.id).is_err());
        s.set_delivery_paused(&t.id, false).unwrap();
        s.require_dispatch_clear(&t.id).unwrap();
    }

    #[test]
    fn cancellation_and_completion_match_only_the_originating_requests() {
        let request = Request {
            rpc: json!(7),
            input: json!({"itemId":"edit"}),
            turn: Some("one".into()),
        };
        assert!(!request.matches(Some("two"), None, None));
        assert!(!request.matches(Some("one"), Some(&json!("7")), None));
        assert!(!request.matches(Some("one"), Some(&json!(7)), Some(&json!("other"))));
        assert!(request.matches(Some("one"), Some(&json!(7)), Some(&json!("edit"))));
        assert!(request.matches(Some("one"), None, None));
        let claude = Request {
            rpc: json!("r1"),
            input: Value::Null,
            turn: None,
        };
        assert!(!claude.matches(None, Some(&json!("r2")), None));
        assert!(claude.matches(None, Some(&json!("r1")), None));
    }
}
