// Offline regression: ambiguous or missing delivery identity on remote
// completion. Test only; nothing here is registered with Council.
//
// Drives the real src-tauri/src/optimization/cloud_review.rs through its
// public ReviewHost surface with an in-memory journal. It checks that a
// remote completion whose identity (run, session, nonce or live snapshot) is
// missing, empty, duplicated, aliased or unrecognised falls back to the
// conservative outcome: no handoff, no proposal, no consumption of someone
// else's challenge. No GitHub, provider, worker or production store is used.
//
// Run from a scratch crate that has this file as its lib path and
// rusqlite 0.37 (bundled), sha2 0.10, uuid 1 (v4) as dependencies, as in
// scripts/verification/eligibility-review/Cargo.toml, then:
//   cargo test --locked --offline -j1 -- --test-threads=1
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/cloud_review.rs"]
mod cloud_review;

use cloud_review::{
    Artifact, Assignment, Event, Handoff, Provider, Reject, ReviewHost, Run, Scope, JOURNAL_V1,
};
use rusqlite::Connection;
use std::time::{Duration, Instant};
use uuid::Uuid;

const DIGEST: &str = "sha256:3b09aeb6f5f5336beb205d7f720371bc927cd46c21922e334d47ba264acb5ba4";

fn run(id: u128, provider: Provider) -> Run {
    Run {
        project_id: Uuid::from_u128(1),
        thread_id: Uuid::from_u128(id),
        account_id: format!("account-{id}"),
        principal: format!("principal-{id}"),
        provider,
        generation: 7,
        session_id: format!("session-{id}"),
    }
}

fn assignment() -> Assignment {
    let worker = run(2, Provider::Codex);
    Assignment {
        review_of: worker.thread_id,
        worker,
        reviewer: run(3, Provider::Claude),
        reviewer_profile: "read_only".into(),
        require_cross_provider: true,
        repository: "example/message".into(),
        trust_domain: "fixture".into(),
        head_generation: 4,
        plan_binding: format!("sha256:{}", "2".repeat(64)),
        branch: "codex/topic".into(),
        base_branch: "main".into(),
        source_revision: "a".repeat(40),
        base_revision: "b".repeat(40),
        integration_candidate: "c".repeat(40),
        policy_revision: format!("sha256:{}", "1".repeat(64)),
        artifacts: vec![
            Artifact::verify("message.build", "message.upper", DIGEST, 6, b"HELLO\n").unwrap(),
        ],
    }
}

fn scope(a: &Assignment) -> Scope {
    Scope {
        project: a.worker.project_id,
        trust_domain: a.trust_domain.clone(),
        repository: a.repository.clone(),
        worker: a.worker.thread_id,
    }
}

fn journal() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(JOURNAL_V1).unwrap();
    db
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn offer(host: &mut ReviewHost<'_>, live: &Assignment) -> Handoff {
    let request = host.reserve(&live.worker, &live.reviewer, deadline()).unwrap();
    match host.issue(request, Some(live.clone())) {
        Ok(handoff) => handoff,
        Err(_) => panic!("fixture handoff must issue"),
    }
}

#[test]
fn missing_or_ambiguous_identity_never_reserves_a_review() {
    let long = "x".repeat(257);
    let breaks: Vec<(&str, Box<dyn Fn(&mut Assignment)>)> = vec![
        ("empty reviewer session", Box::new(|a| a.reviewer.session_id.clear())),
        ("blank reviewer session", Box::new(|a| a.reviewer.session_id = "  ".into())),
        ("empty reviewer principal", Box::new(|a| a.reviewer.principal.clear())),
        ("empty reviewer account", Box::new(|a| a.reviewer.account_id.clear())),
        ("nil reviewer thread", Box::new(|a| a.reviewer.thread_id = Uuid::nil())),
        ("zero reviewer generation", Box::new(|a| a.reviewer.generation = 0)),
        ("control char in session", Box::new(|a| a.reviewer.session_id = "s\u{0}1".into())),
        ("non-ascii principal", Box::new(|a| a.reviewer.principal = "pr\u{e9}".into())),
        ("oversized session", Box::new(move |a| a.reviewer.session_id = long.clone())),
        ("empty worker session", Box::new(|a| a.worker.session_id.clear())),
        ("empty worker principal", Box::new(|a| a.worker.principal.clear())),
        ("reviewer reuses worker session", Box::new(|a| a.reviewer.session_id = a.worker.session_id.clone())),
        ("reviewer reuses worker principal", Box::new(|a| a.reviewer.principal = a.worker.principal.clone())),
        ("reviewer reuses worker account", Box::new(|a| a.reviewer.account_id = a.worker.account_id.clone())),
        ("reviewer is worker thread", Box::new(|a| a.reviewer.thread_id = a.worker.thread_id)),
    ];
    for (label, change) in breaks {
        let mut a = assignment();
        change(&mut a);
        let mut db = journal();
        let mut host = ReviewHost::recover(&mut db, scope(&assignment())).unwrap();
        assert_eq!(
            host.reserve(&a.worker, &a.reviewer, deadline()).err(),
            Some(Reject::Ineligible),
            "{label}"
        );
        // Nothing was reserved, so a stale request id cannot mint a handoff.
        assert_eq!(
            host.issue(Uuid::from_u128(99), Some(a.clone())).err(),
            Some(Reject::Revoked),
            "{label}"
        );
        // The host is not wedged: a clean pair still works afterwards.
        offer(&mut host, &assignment());
    }
}

#[test]
fn issue_without_the_exact_reserved_identity_yields_no_handoff() {
    let a = assignment();
    let variants: Vec<(&str, Option<Assignment>)> = vec![
        ("missing snapshot", None),
        ("reviewer session aliased", {
            let mut b = a.clone();
            b.reviewer.session_id.push('x');
            Some(b)
        }),
        ("reviewer generation changed", {
            let mut b = a.clone();
            b.reviewer.generation += 1;
            Some(b)
        }),
        ("worker principal changed", {
            let mut b = a.clone();
            b.worker.principal.push('x');
            Some(b)
        }),
    ];
    for (label, live) in variants {
        let mut db = journal();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        let request = host.reserve(&a.worker, &a.reviewer, deadline()).unwrap();
        assert_eq!(host.issue(request, live).err(), Some(Reject::Revoked), "{label}");
        // The failed lookup retires the reservation; it cannot be retried.
        assert_eq!(host.issue(request, Some(a.clone())).err(), Some(Reject::Revoked), "{label}");
    }
}

#[test]
fn completion_with_missing_or_changed_live_identity_retires_the_handoff() {
    let a = assignment();
    let mut changed_session = a.clone();
    changed_session.reviewer.session_id.push('x');
    let mut changed_principal = a.clone();
    changed_principal.worker.principal.push('x');
    let lives: Vec<(&str, Option<Assignment>)> = vec![
        ("missing snapshot", None),
        ("reviewer session changed", Some(changed_session)),
        ("worker principal changed", Some(changed_principal)),
    ];
    for (label, live) in lives {
        let mut db = journal();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        let handoff = offer(&mut host, &a);
        assert_eq!(
            host.receive(live.as_ref(), Event::Advisory),
            Err(Reject::Revoked),
            "{label}"
        );
        // Even a later, exact snapshot cannot revive or consume it.
        assert_eq!(
            host.with_proposal(Some(&a), &handoff, |_, _| panic!("{label}")),
            Err(Reject::Revoked),
            "{label}"
        );
        assert_eq!(host.observe(Some(&a)), Err(Reject::Revoked), "{label}");
    }
}

#[test]
fn unrecognised_nonce_neither_consumes_nor_retires_the_real_handoff() {
    let a = assignment();
    let mut db = journal();
    let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
    let real = offer(&mut host, &a);
    let stranger = Handoff {
        assignment: real.assignment.clone(),
        nonce: Uuid::from_u128(0xdead),
    };
    // Even with no snapshot at all, a stranger's nonce is rejected first and
    // must not cancel the registration that belongs to someone else.
    for live in [Some(&a), None] {
        assert_eq!(
            host.with_proposal(live, &stranger, |_, _| panic!()),
            Err(Reject::WrongHandoff)
        );
    }
    host.observe(Some(&a)).unwrap();
    // The genuine handoff is still pending, with nothing to hand out.
    assert_eq!(
        host.with_proposal(Some(&a), &real, |_, _| panic!()),
        Err(Reject::Pending)
    );
}

#[test]
fn advisory_completion_never_produces_a_proposal_without_identity() {
    let a = assignment();
    let mut db = journal();
    let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
    // Idle: no registration to attribute the completion to.
    assert_eq!(
        host.receive(None, Event::Advisory),
        Err(Reject::FormalReviewRequired)
    );
    let handoff = offer(&mut host, &a);
    // Exact snapshot but only an advisory completion: still formal-only.
    assert_eq!(
        host.receive(Some(&a), Event::Advisory),
        Err(Reject::FormalReviewRequired)
    );
    assert_eq!(
        host.with_eligibility(Some(&a), &handoff, |_| panic!()),
        Err(Reject::Pending)
    );
}

#[test]
fn stop_with_unidentifiable_run_does_not_retire_or_fence_anything() {
    let a = assignment();
    let mut db = journal();
    let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
    let handoff = offer(&mut host, &a);
    let mut blank_session = a.worker.clone();
    blank_session.session_id.clear();
    let mut blank_principal = a.worker.clone();
    blank_principal.principal.clear();
    let mut nil_thread = a.worker.clone();
    nil_thread.thread_id = Uuid::nil();
    let mut other_project = a.worker.clone();
    other_project.project_id = Uuid::from_u128(9);
    for bad in [blank_session, blank_principal, nil_thread, other_project] {
        assert_eq!(host.stop(&bad).err(), Some(Reject::Ineligible));
    }
    // Ambiguous Stops were refused outright; the registration is intact.
    host.observe(Some(&a)).unwrap();
    assert_eq!(
        host.with_proposal(Some(&a), &handoff, |_, _| panic!()),
        Err(Reject::Pending)
    );
}
