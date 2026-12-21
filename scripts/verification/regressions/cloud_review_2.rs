//! Hearthwood #5813. Use a scratch copy of eligibility-review's Cargo.toml and
//! Cargo.lock with [lib].path set to this file's absolute path. In that directory
//! run `cargo test --locked --offline -j1 --lib terminal_advisory_without_a_matching_push`.
#![cfg(test)]

#[allow(dead_code)]
#[path = "../../../src-tauri/src/optimization/cloud_review.rs"]
mod cloud_review;

use cloud_review::{Assignment, Event, Provider, Reject, ReviewHost, Run, Scope, JOURNAL_V1};
use rusqlite::Connection;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn assignment() -> Assignment {
    let run = |id, provider| Run {
        project_id: Uuid::from_u128(1),
        thread_id: Uuid::from_u128(id),
        account_id: format!("account-{id}"),
        principal: format!("principal-{id}"),
        provider,
        generation: 1,
        session_id: format!("session-{id}"),
    };
    let worker = run(2, Provider::Codex);
    Assignment {
        review_of: worker.thread_id,
        worker,
        reviewer: run(3, Provider::Claude),
        reviewer_profile: "read_only".into(),
        require_cross_provider: true,
        repository: "example/project".into(),
        trust_domain: "offline".into(),
        head_generation: 1,
        plan_binding: format!("sha256:{}", "1".repeat(64)),
        branch: "codex/topic".into(),
        base_branch: "main".into(),
        source_revision: "a".repeat(40),
        base_revision: "b".repeat(40),
        integration_candidate: "c".repeat(40),
        policy_revision: format!("sha256:{}", "2".repeat(64)),
        artifacts: vec![],
    }
}

#[test]
fn terminal_advisory_without_a_matching_push_revokes_the_handoff() {
    let pinned = assignment();
    let mut different_head = pinned.clone();
    different_head.source_revision = "d".repeat(40);

    for (case, live) in [
        ("missing push", None),
        ("different SHA", Some(&different_head)),
    ] {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(JOURNAL_V1).unwrap();
        let scope = Scope {
            project: pinned.worker.project_id,
            trust_domain: pinned.trust_domain.clone(),
            repository: pinned.repository.clone(),
            worker: pinned.worker.thread_id,
        };
        let mut host = ReviewHost::recover(&mut db, scope).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let request = host
            .reserve(&pinned.worker, &pinned.reviewer, deadline)
            .unwrap();
        let handoff = host.issue(request, Some(pinned.clone())).unwrap();
        host.observe(Some(&pinned)).unwrap();

        // TurnDone is advisory. The independent ref lookup is incomplete (None)
        // or reports a different SHA for the same branch and run.
        assert_eq!(
            host.receive(live, Event::Advisory),
            Err(Reject::Revoked),
            "{case}"
        );

        // Even if the pinned SHA reappears, the old handoff must stay retired.
        assert_eq!(
            host.receive(Some(&pinned), Event::Advisory),
            Err(Reject::FormalReviewRequired),
            "{case}"
        );
        assert_eq!(
            host.with_eligibility(Some(&pinned), &handoff, |_| {
                panic!("{case} yielded a proposal")
            }),
            Err(Reject::Revoked),
            "{case}"
        );
    }
}
