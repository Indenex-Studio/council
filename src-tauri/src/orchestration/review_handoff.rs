//! Pure proposal for one independent review slot of a completed implementation.
//! Only a trusted host snapshot may supply these facts. The host must resolve
//! policy (including inherited pins and current coverage) for this candidate,
//! recheck eligibility and capacity, and atomically insert the returned key
//! before consuming a proposal. A proposal never authorizes a launch or verdict.

use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    project_id: String,
    task_id: String,
    stage: String,
    author_account: String,
    author_provider: String,
    current_head: String,
    head_verified: bool,
    completed_head: String,
    reviewer: Reviewer,
    policy: Policy,
    available_slots: u32,
    // Latest slot verdict plus task-wide invalidations. Unknown state must hold.
    review_state: String,
    // Durable keys include pending and consumed proposals, even after revocation.
    proposed: Vec<[String; 3]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewer {
    account_id: String,
    provider: String,
    eligible: bool,
    approved: bool,
    local: bool,
    read_only: bool,
    independent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    enabled: bool,
    cross_provider_review: String,
    // Effective decision for the exact local, read-only reviewer at this head.
    account_id: String,
    provider: String,
    head: String,
    allowed: bool,
}

pub(super) fn valid_head(s: &str) -> bool {
    s.len() == 40
        && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|c| c != b'0')
}

fn decide(s: Snapshot) -> Result<Value, &'static str> {
    let r = s.reviewer;
    let p = s.policy;
    for id in [&s.project_id, &s.task_id, &s.author_account, &r.account_id] {
        if id.is_empty() || id.len() > 256 || id.trim() != id || id.chars().any(char::is_control) {
            return Err("invalid_identity");
        }
    }
    if s.stage != "implementation_complete" {
        return Err("wrong_stage");
    }
    if !s.head_verified || !valid_head(&s.current_head) || s.completed_head != s.current_head {
        return Err("unverified_or_stale_completion");
    }
    let key = [s.project_id, s.task_id, s.current_head];
    if s.proposed.iter().any(|[project, task, head]| {
        project.trim().is_empty() || task.trim().is_empty() || !valid_head(head)
    }) {
        return Err("invalid_proposal_history");
    }
    if s.proposed.contains(&key) {
        return Err("duplicate_completion");
    }
    match s.review_state.as_str() {
        "none" => {}
        "revoked" | "invalidated" => return Err("review_revoked"),
        "stale" => return Err("stale_review"),
        "pending" | "passed" | "failed" => return Err("review_exists"),
        _ => return Err("unknown_review_state"),
    }
    if !r.approved
        || !r.eligible
        || !r.local
        || !r.read_only
        || !r.independent
        || r.account_id == s.author_account
        || !matches!(r.provider.as_str(), "claude" | "codex")
        || !matches!(s.author_provider.as_str(), "claude" | "codex")
    {
        return Err("ineligible_reviewer");
    }
    if !p.enabled
        || !p.allowed
        || p.head != key[2]
        || p.account_id != r.account_id
        || p.provider != r.provider
        || !matches!(
            p.cross_provider_review.as_str(),
            "off" | "prefer" | "require"
        )
        || (p.cross_provider_review == "require" && s.author_provider == r.provider)
    {
        return Err("policy_hold");
    }
    if s.available_slots == 0 {
        return Err("capacity");
    }
    Ok(json!({"status":"proposal","key":key,"project_id":key[0],
        "review_of":key[1],"expected_sha":key[2],"account_id":r.account_id,
        "provider":r.provider,"task_kind":"review","permission_profile":"read_only","cloud":false}))
}

pub fn propose(input: &Value) -> Value {
    serde_json::from_value(input.clone())
        .map_err(|_| "incomplete_snapshot")
        .and_then(decide)
        .unwrap_or_else(|reason| json!({"status":"hold","reason":reason}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        let sha = "a".repeat(40);
        json!({
            "project_id":"p","task_id":"t","stage":"implementation_complete",
            "author_account":"author","author_provider":"codex",
            "current_head":sha,"completed_head":sha,"head_verified":true,
            "reviewer":{"account_id":"reviewer","provider":"claude","approved":true,
                "eligible":true,"independent":true,"local":true,"read_only":true},
            "policy":{"enabled":true,"allowed":true,"head":sha,"account_id":"reviewer",
                "provider":"claude","cross_provider_review":"require"},
            "available_slots":1,"review_state":"none","proposed":[]
        })
    }

    #[test]
    fn duplicate_completion_cannot_rotate_reviewers() {
        let mut s = fixture();
        let first = propose(&s);
        assert_eq!(first["status"], "proposal");
        assert_eq!(first["expected_sha"], s["current_head"]);
        assert_eq!(first["review_of"], "t");
        assert_eq!(first["permission_profile"], "read_only");
        assert_eq!(first["cloud"], false);
        s["proposed"] = json!([first["key"]]);
        s["reviewer"]["account_id"] = json!("another");
        s["policy"]["account_id"] = json!("another");
        assert_eq!(propose(&s)["reason"], "duplicate_completion");
        s["current_head"] = json!("b".repeat(40));
        assert_eq!(propose(&s)["reason"], "unverified_or_stale_completion");
        s["completed_head"] = s["current_head"].clone();
        assert_eq!(propose(&s)["reason"], "policy_hold");
        s["policy"]["head"] = s["current_head"].clone();
        assert_eq!(propose(&s)["status"], "proposal");
    }

    #[test]
    fn stale_or_revoked_review_is_never_reused_or_automatically_retried() {
        for state in [
            "revoked",
            "invalidated",
            "stale",
            "pending",
            "passed",
            "failed",
            "unknown",
        ] {
            let mut s = fixture();
            s["review_state"] = json!(state);
            assert_eq!(propose(&s)["status"], "hold", "{state}");
        }
    }

    #[test]
    fn missing_evidence_capacity_and_restrictions_hold() {
        let mut conflicting = fixture();
        conflicting["reviewer"]["revoked"] = json!(true);
        assert_eq!(propose(&conflicting)["status"], "hold");
        for (path, value) in [
            ("/proposed", json!([["p", "t", "bad"]])),
            ("/head_verified", json!(false)),
            ("/stage", json!("implementation")),
            ("/current_head", json!("abcd")),
            ("/available_slots", json!(0)),
            ("/reviewer/account_id", json!("author")),
            ("/reviewer/approved", json!(false)),
            ("/reviewer/independent", json!(false)),
            ("/reviewer/local", json!(false)),
            ("/reviewer/read_only", json!(false)),
            ("/reviewer/eligible", json!(false)),
            ("/policy/enabled", json!(false)),
            ("/policy/allowed", json!(false)),
            ("/policy/account_id", json!("other")),
            ("/policy/provider", json!("codex")),
            ("/author_provider", json!("claude")),
            ("/proposed", Value::Null),
        ] {
            let mut s = fixture();
            *s.pointer_mut(path).unwrap() = value;
            let result = propose(&s);
            assert_eq!(result["status"], "hold", "{path}");
            assert!(result["reason"].is_string() && result.get("key").is_none());
        }
    }
}
