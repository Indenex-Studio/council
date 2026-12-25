//! Worker status, worked out only from the CLI's event stream (never from reply text).
//!
//! queued → starting → working ⇄ waiting_for_you → idle (turn finished) … done (user marks it)
//! any → failed | stopped | usage_limit

use crate::backends::{BackendError, BackendEvent};

pub const RUNNING: &[&str] = &["starting", "working", "waiting_for_you"];

/// The status after `e`, or None to keep the current one.
pub fn after_event(cur: &str, e: &BackendEvent, interrupting: bool) -> Option<&'static str> {
    use BackendEvent::*;
    match e {
        ApprovalNeeded { .. } => Some("waiting_for_you"),
        RateLimit { limited: true, .. } => Some("usage_limit"),
        Error { error: BackendError::UsageLimit, .. } => Some("usage_limit"),
        TurnDone { ok: true, .. } => Some("idle"),
        TurnDone { error: Some(BackendError::UsageLimit), .. } => Some("usage_limit"),
        // A turn we interrupted on purpose ends "failed" in the CLI's eyes; for us it's just idle.
        TurnDone { ok: false, .. } if interrupting => Some("idle"),
        TurnDone { ok: false, .. } => Some("failed"),
        Started { .. } | TextDelta { .. } | AssistantText { .. } | ToolCall { .. } | ToolResult { .. } | Plan { .. } => {
            matches!(cur, "starting" | "idle" | "queued").then_some("working")
        }
        _ => None,
    }
}

/// Status when the process exits. `stopping` = the user or coordinator asked for it.
/// `finished_turn` = it ended a turn before: its work stands, whatever ended the idle process, and
/// "stopped" would keep that work from its review.
pub fn after_exit(cur: &str, stopping: bool, finished_turn: bool) -> &'static str {
    if stopping {
        return "stopped";
    }
    match cur {
        "idle" if finished_turn => "idle",
        "idle" => "stopped",
        "usage_limit" => "usage_limit",
        "done" => "done",
        _ => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn done(ok: bool, error: Option<BackendError>) -> BackendEvent {
        BackendEvent::TurnDone { ok, text: None, error, message: None }
    }

    #[test]
    fn transitions() {
        let started = BackendEvent::Started { session_id: "s".into(), model: None };
        assert_eq!(after_event("starting", &started, false), Some("working"));
        assert_eq!(after_event("waiting_for_you", &BackendEvent::TextDelta { text: "x".into() }, false), None, "still waiting until answered");
        let appr = BackendEvent::ApprovalNeeded { id: "1".into(), tool: "Bash".into(), summary: "x".into(), input: json!({}) };
        assert_eq!(after_event("working", &appr, false), Some("waiting_for_you"));
        assert_eq!(after_event("working", &done(true, None), false), Some("idle"));
        assert_eq!(after_event("working", &done(false, Some(BackendError::UsageLimit)), false), Some("usage_limit"));
        assert_eq!(after_event("working", &done(false, Some(BackendError::Other)), false), Some("failed"));
        assert_eq!(after_event("working", &done(false, Some(BackendError::Other)), true), Some("idle"));
        assert_eq!(after_event("working", &BackendEvent::RateLimit { limited: true, used_pct: None, resets_at: None }, false), Some("usage_limit"));
        assert_eq!(after_event("working", &BackendEvent::RateLimit { limited: false, used_pct: Some(3.0), resets_at: None }, false), None);
        assert_eq!(after_event("idle", &BackendEvent::ToolCall { id: "t".into(), kind: crate::backends::ToolKind::Read, title: "x".into(), input: json!({}) }, false), Some("working"));
    }

    #[test]
    fn exits() {
        assert_eq!(after_exit("working", true, true), "stopped");
        assert_eq!(after_exit("working", false, true), "failed");
        assert_eq!(after_exit("idle", false, true), "idle", "finished work still gets its review");
        assert_eq!(after_exit("idle", true, true), "stopped");
        assert_eq!(after_exit("idle", false, false), "stopped", "it never did anything");
        assert_eq!(after_exit("usage_limit", false, false), "usage_limit");
    }
}
