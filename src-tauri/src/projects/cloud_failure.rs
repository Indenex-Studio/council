//! Safe metadata for a Codex cloud turn that the stream has already identified as failed.
//! Receipt, delivery and retry decisions belong to the worker.

use crate::backends::codex::{rejected_busy, stream_error};
use crate::backends::{classify_error_text, BackendError};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    UsageLimit,
    AuthFailure,
    Interrupted,
    #[default]
    Unknown,
}

/// Only Council labels and an optional provider hint may reach the timeline.
/// Missing or malformed retryability is unknown. No hint authorizes a resend.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CloudFailure {
    pub category: Category,
    pub retryable: Option<bool>,
}

impl CloudFailure {
    pub fn message(&self) -> &'static str {
        match self.category {
            Category::UsageLimit => "Codex reached a usage limit. Check the account's limits and reset time.",
            Category::AuthFailure => "Codex authentication failed. Check the account's sign-in status.",
            Category::Interrupted => "The Codex cloud turn was interrupted. Check the task in Codex.",
            Category::Unknown => "Codex reported a failed cloud turn. Check the task view for details.",
        }
    }
}

fn category_from_code(code: &str) -> Option<Category> {
    match code {
        "usageLimitExceeded" | "rateLimitExceeded" | "sessionBudgetExceeded"
        | "usage_limit_exceeded" | "rate_limit_exceeded" | "session_budget_exceeded"
        | "usage_limit" | "usage_limit_reached" | "insufficient_quota" => Some(Category::UsageLimit),
        "unauthorized" | "authentication_error" | "auth_failure" | "auth_failed" | "invalid_api_key"
        | "not_signed_in" | "token_expired" => Some(Category::AuthFailure),
        "interrupted" | "turn_interrupted" | "turnInterrupted" | "cancelled" | "canceled" => {
            Some(Category::Interrupted)
        }
        _ => None,
    }
}

fn category_from_message(message: &str) -> Category {
    match classify_error_text(message) {
        BackendError::UsageLimit => Category::UsageLimit,
        BackendError::NotSignedIn => Category::AuthFailure,
        BackendError::Other => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("sign in again") || lower.contains("not authenticated") {
                Category::AuthFailure
            } else if lower.split(|c: char| !c.is_alphanumeric())
                .any(|word| matches!(word, "interrupted" | "cancelled" | "canceled"))
            {
                Category::Interrupted
            } else {
                Category::Unknown
            }
        }
    }
}

/// Prefer recognized codes over the exec CLI's message-only fallback. An
/// unclassified terminal event must still take the worker's failed path.
pub fn classify(event: &Value) -> Option<CloudFailure> {
    if event["type"] != "turn.failed" {
        return None;
    }
    let error = &event["error"];
    let message = error["message"].as_str().or_else(|| event["message"].as_str()).unwrap_or_default();
    if rejected_busy(message) || stream_error(message) {
        return None;
    }

    let codes = ["codexErrorInfo", "codex_error_info", "code", "type"]
        .map(|key| error[key].as_str().filter(|s| !s.trim().is_empty()));
    if message.trim().is_empty() && codes.iter().all(Option::is_none) {
        return None;
    }
    let category = codes.into_iter().flatten().find_map(category_from_code)
        .unwrap_or_else(|| category_from_message(message));
    let retryable = error.get("retryable").or_else(|| event.get("retryable")).and_then(Value::as_bool);
    Some(CloudFailure { category, retryable })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structured_causes_take_precedence_and_never_copy_provider_fields() {
        let secret = "fixture-secret";
        for (code, category) in [
            ("usageLimitExceeded", "usage_limit"),
            ("rateLimitExceeded", "usage_limit"),
            ("sessionBudgetExceeded", "usage_limit"),
            ("unauthorized", "auth_failure"),
            ("interrupted", "interrupted"),
        ] {
            let event = json!({
                "type": "turn.failed", "thread_id": secret, "retryable": true,
                "error": {
                    "codexErrorInfo": code, "code": secret, "retryable": false,
                    "message": "Unauthorized. Usage limit reached.\nAuthorization: Bearer fixture-secret",
                    "details": {"token": secret}
                }
            });
            let failure = classify(&event).unwrap();
            assert_eq!(json!(failure), json!({"category": category, "retryable": false}));
            assert!(!failure.message().contains(secret));
            assert!(!format!("{failure:?}").contains(secret));
        }
    }

    #[test]
    fn exec_messages_and_codes_produce_only_safe_labels() {
        for (error, expected) in [
            (json!({"message": "You've hit your usage limit. Try again later."}), Category::UsageLimit),
            (json!({"message": "Please run codex login. token=fixture-secret"}), Category::AuthFailure),
            (json!({"message": "Turn INTERRUPTED by user"}), Category::Interrupted),
            (json!({"code": "usage_limit_reached"}), Category::UsageLimit),
            (json!({"type": "authentication_error"}), Category::AuthFailure),
            (json!({"codex_error_info": "turn_interrupted"}), Category::Interrupted),
            (json!({"message": "An uninterrupted connection is required"}), Category::Unknown),
            (json!({"message": "private provider details: fixture-secret"}), Category::Unknown),
        ] {
            let failure = classify(&json!({"type": "turn.failed", "error": error})).unwrap();
            assert_eq!(failure, CloudFailure { category: expected, retryable: None });
            assert!(!failure.message().contains("fixture-secret"));
        }
    }

    #[test]
    fn retryable_is_only_an_explicit_boolean_even_for_unknown_codes() {
        let unknown = json!({"type": "turn.failed", "error": {"code": "fixture-secret", "retryable": true}});
        assert_eq!(json!(classify(&unknown)), json!({"category": "unknown", "retryable": true}));
        let top = json!({"type": "turn.failed", "message": "Canceled", "retryable": false});
        assert_eq!(classify(&top), Some(CloudFailure { category: Category::Interrupted, retryable: Some(false) }));
        for bad in [json!("true"), json!(1), json!(null), json!({"token": "fixture-secret"})] {
            let event = json!({"type": "turn.failed", "error": {"message": "Try again", "retryable": bad}});
            assert_eq!(classify(&event), Some(CloudFailure::default()));
        }
    }

    #[test]
    fn malformed_or_nonterminal_events_cannot_supply_a_cause() {
        for event in [
            json!(null), json!([]), json!({}),
            json!({"type": "error", "message": "usage limit"}),
            json!({"type": "turn.completed", "error": {"code": "unauthorized"}}),
            json!({"type": "turn.failed", "retryable": true}),
            json!({"type": "turn.failed", "error": "fixture-secret"}),
            json!({"type": "turn.failed", "error": {"message": [], "code": {}, "retryable": true}}),
            json!({"type": "turn.failed", "error": {"message": "  "}}),
            json!({"type": "turn.failed", "message": "Cloud stream ended"}),
            json!({"type": "turn.failed", "error": {"message": "remote thread already has an active turn"}}),
        ] {
            assert_eq!(classify(&event), None);
        }
    }
}
