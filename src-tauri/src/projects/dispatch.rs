//! Per-process receipts. The outbox stays pending until the exact turn succeeds.
use serde_json::Value;

/// Only the active turn may drive status transitions or clear interrupt state.
pub(super) fn active_completion(active: Option<&str>, event: &Value) -> bool {
    event["method"] != "turn/completed"
        || active
            .is_some_and(|id| !id.is_empty() && event["params"]["turn"]["id"].as_str() == Some(id))
}

pub(super) fn note_text(batch: &[crate::store::Item]) -> String {
    batch
        .iter()
        .map(|i| format!("[Note {}] {}", i.id, i.text))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Default)]
pub(super) enum Dispatch {
    #[default]
    Idle,
    Claude(Vec<String>),
    Starting(u64, Vec<String>),
    Running(String, Vec<String>),
}

impl Dispatch {
    pub fn idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    pub fn bind(&mut self, request: u64, turn: &str) {
        if let Self::Starting(expected, ids) = self {
            if *expected == request {
                *self = Self::Running(turn.to_owned(), std::mem::take(ids));
            }
        }
    }

    /// Returns true on rejection, including a response with no usable turn ID.
    pub fn rejected(&mut self, response: &Value) -> bool {
        let Self::Starting(request, ids) = self else {
            return false;
        };
        if response["id"].as_u64() != Some(*request) {
            return false;
        }
        if let Some(turn) = response["result"]["turn"]["id"]
            .as_str()
            .filter(|id| !id.trim().is_empty() && response.get("error").is_none())
        {
            *self = Self::Running(turn.to_owned(), std::mem::take(ids));
            false
        } else {
            *self = Self::Idle;
            true
        }
    }

    // Claude stream-json is serial and emits a result for the submitted message.
    pub fn claude_done(&mut self, success: bool) -> Option<Vec<String>> {
        if !matches!(self, Self::Claude(_)) {
            return None;
        }
        let Self::Claude(ids) = std::mem::take(self) else {
            unreachable!()
        };
        success.then_some(ids)
    }

    pub fn codex_done(&mut self, event: &Value, interrupted: bool) -> Option<Vec<String>> {
        let Self::Running(id, _) = self else {
            return None;
        };
        let turn = &event["params"]["turn"];
        if event["method"] != "turn/completed" || turn["id"].as_str() != Some(id.as_str()) {
            return None;
        }
        let Self::Running(_, ids) = std::mem::take(self) else {
            unreachable!()
        };
        (!interrupted && turn["status"] == "completed").then_some(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn done(id: &str, status: &str) -> Value {
        json!({"method":"turn/completed","params":{"turn":{"id":id,"status":status}}})
    }
    #[test]
    fn retry_after_restart_sends_both_answers_in_one_matching_turn() {
        use crate::store::{ProjectInput, Store};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch.db");
        let store = Store::open(&path).unwrap();
        let p = store
            .create_project(&ProjectInput {
                name: "Demo".into(),
                short: "dm".into(),
                ..Default::default()
            })
            .unwrap();
        let t = store
            .create_thread(
                &p.id,
                "Worker",
                "Work",
                "codex",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap();
        let questions = ["One?", "Two?"].map(|q| {
            store
                .add_decision(&p.id, &t.id, "Worker", q, &[], None)
                .unwrap()
        });
        for (q, answer) in questions.iter().zip(["first", "second"]) {
            store.answer_decision(&q.id, answer).unwrap();
            store.route_answer(&t.id, &q.id, false).unwrap();
        }
        let notes = store.answer_batch(&t.id).unwrap();
        let mut d = Dispatch::Starting(4, notes.iter().map(|n| n.id.clone()).collect());
        assert!(d.rejected(&json!({"id":4,"error":{}})));
        drop(store);
        let store = Store::open(&path).unwrap();
        store.mark_threads_interrupted().unwrap();
        let batch = store.answer_batch(&t.id).unwrap();
        assert_eq!(batch, notes);
        let text = note_text(&batch);
        for (q, answer) in questions.iter().zip(["first", "second"]) {
            assert_eq!(text.matches(&q.id).count(), 1);
            assert_eq!(text.matches(answer).count(), 1);
        }
        let mut retry = Dispatch::Starting(5, batch.iter().map(|n| n.id.clone()).collect());
        assert!(!retry.rejected(&json!({"id":5,"result":{"turn":{"id":"mine"}}})));
        assert!(retry
            .codex_done(&done("other", "completed"), false)
            .is_none());
        assert_eq!(store.answer_batch(&t.id).unwrap(), notes);
        let ids = retry.codex_done(&done("mine", "completed"), false).unwrap();
        store.acknowledge_heartbeat(&t.id, &ids).unwrap();
        assert!(store.answer_batch(&t.id).unwrap().is_empty());
    }

    #[test]
    fn interrupted_answers_stay_parked_through_idle_and_restart_until_resume() {
        use crate::store::{ProjectInput, Store};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paused.db");
        for backend in ["claude", "codex"] {
            let s = Store::open(&path).unwrap();
            let p = s
                .create_project(&ProjectInput {
                    name: backend.into(),
                    short: backend.into(),
                    ..Default::default()
                })
                .unwrap();
            let t = s
                .create_thread(
                    &p.id,
                    "Task",
                    "Task",
                    backend,
                    "a",
                    None,
                    "read_only",
                    "user",
                )
                .unwrap();
            let d = s
                .add_decision(&p.id, &t.id, "Worker", "Color?", &[], None)
                .unwrap();
            s.answer_decision(&d.id, "Red").unwrap();
            s.route_answer(&t.id, &d.id, false).unwrap();
            let notes = s.answer_batch(&t.id).unwrap();
            assert_eq!(notes.len(), 1);
            let ids = notes.iter().map(|i| i.id.clone()).collect();
            s.set_thread_status(&t.id, "working", None).unwrap();
            s.set_delivery_paused(&t.id, true).unwrap();
            let receipt = if backend == "codex" {
                Dispatch::Running("mine".into(), ids).codex_done(&done("mine", "interrupted"), true)
            } else {
                Dispatch::Claude(ids).claude_done(false)
            };
            assert!(receipt.is_none());
            s.set_thread_status(&t.id, "idle", None).unwrap();
            assert!(s.answer_batch(&t.id).unwrap().is_empty());
            assert!(!super::super::unattended::may_prompt(&s, &t.id));
            drop(s);
            let s = Store::open(&path).unwrap();
            s.mark_threads_interrupted().unwrap();
            assert!(s.answer_batch(&t.id).unwrap().is_empty());
            assert!(s.require_dispatch_clear(&t.id).is_err());
            s.set_delivery_paused(&t.id, false).unwrap();
            assert_eq!(s.answer_batch(&t.id).unwrap(), notes);
        }
    }

    #[test]
    fn unrelated_completion_preserves_turn_and_interrupt() {
        let active = Some("active");
        let mut d = Dispatch::Running("active".into(), vec!["note".into()]);
        for event in [
            done("other", "completed"),
            done("other", "failed"),
            json!({"method":"turn/completed"}),
        ] {
            assert!(!active_completion(active, &event));
        }
        let event = done("active", "completed");
        assert!(active_completion(active, &event));
        assert!(d.codex_done(&event, true).is_none());
        assert!(d.idle());
        assert!(!active_completion(None, &event));
    }

    #[test]
    fn rejected_dispatch_then_unrelated_success_keeps_note_for_retry() {
        let notes = vec!["note".to_string()];
        for response in [
            json!({"id":7,"error":{"message":"busy"}}),
            json!({"id":7,"result":{}}),
        ] {
            let mut d = Dispatch::Starting(7, notes.clone());
            assert!(d.rejected(&response));
            assert!(d.idle());
            assert!(d.codex_done(&done("other", "completed"), false).is_none());
            d = Dispatch::Starting(9, notes.clone());
            assert!(!d.rejected(&json!({"id":7,"result":{"turn":{"id":"old"}}})));
            assert!(d.codex_done(&done("old", "completed"), false).is_none());
            assert!(!d.rejected(&json!({"id":9,"result":{"turn":{"id":"retry"}}})));
            assert!(d.codex_done(&done("other", "completed"), false).is_none());
            assert!(d.claude_done(true).is_none());
            assert_eq!(
                d.codex_done(&done("retry", "completed"), false),
                Some(notes.clone())
            );
            assert!(d.codex_done(&done("retry", "completed"), false).is_none());
        }
    }

    #[test]
    fn failed_or_interrupted_turn_releases_without_receipt() {
        for (status, interrupted) in [
            ("failed", false),
            ("completed", true),
            ("interrupted", false),
        ] {
            let mut d = Dispatch::Running("mine".into(), vec!["note".into()]);
            assert!(d.codex_done(&done("mine", status), interrupted).is_none());
            assert!(d.idle());
            assert!(d.codex_done(&done("other", "completed"), false).is_none());
        }
    }
}
