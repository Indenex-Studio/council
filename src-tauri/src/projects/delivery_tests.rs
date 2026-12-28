use super::*;

fn known(number: i64, sha: &str, reviewer: &str) -> Finding {
    Finding { number, origin: "review".into(), sha: sha.into(), reviewer: reviewer.into(), problem: format!("problem {number}"), steps: "s".into(), acceptance: "a".into(), evidence: String::new(), status: "open".into() }
}

fn worker() -> (tempfile::TempDir, std::path::PathBuf, Store, Thread) {
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("council.db");
    let store = Store::open(&db).unwrap();
    let a = store.add_account(crate::backends::BackendKind::Claude, "a", Some(&d.path().join("a"))).unwrap();
    let p = store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
    let t = store.create_thread(&p.id, "W", "x", "claude", &a.id, None, "edit_in_worktree", "coordinator").unwrap();
    enrol(&store, &t, &json!({"enrol": true})).unwrap();
    (d, db, store, t)
}

#[test]
fn a_cloud_verdict_is_read_whole_and_never_lost_over_its_form() {
    let r = Report::from_text("Looks bad.\n- `COUNCIL_FINDING: {\"problem\":\"Panics\",\"steps\":\"run\",\"acceptance\":\"test\"}`\nCOUNCIL_FINDING: not JSON at all\nCOUNCIL_RESOLVED: F1, F3\nCOUNCIL_STILL_OPEN: F2\nCOUNCIL_UNRELATED: {\"title\":\"Typo\"}\nCOUNCIL_VERDICT: FAIL abc");
    assert_eq!(r.findings.iter().map(|f| f.problem.as_str()).collect::<Vec<_>>(), ["Panics", "not JSON at all"]);
    assert_eq!((r.resolved, r.still_open, r.unrelated), (vec![1, 3], vec![2], vec![("Typo".into(), String::new())]));
    // A bare failure is still a finding.
    let c = judge(&[], false, "r", "s", false, "It panics", &Report::default()).unwrap();
    assert_eq!(c.add[0].problem, "It panics");
}

#[test]
fn a_pass_answers_every_finding_it_may_answer() {
    let known = [known(1, "old", "other"), known(2, "now", "other"), known(3, "now", "me")];
    let pass = |resolved: &[i64]| judge(&known, true, "me", "now", true, "ok", &Report { resolved: resolved.to_vec(), strict: true, ..Default::default() });
    assert!(pass(&[]).is_err());
    assert!(pass(&[1]).unwrap_err().0.contains("problem 3"));
    // F2 was found by somebody else at this very commit, so this reviewer can't settle it.
    assert_eq!(pass(&[1, 2, 3]).unwrap().close, [1, 3]);
    // A failure keeps what it says nothing about.
    let fail = judge(&known, true, "me", "now", false, "no", &Report { resolved: vec![1], strict: true, ..Default::default() }).unwrap();
    assert_eq!((fail.close, fail.add.len()), (vec![1], 0));
}

#[test]
fn a_recheck_fails_only_for_what_belongs_to_it() {
    let known = [known(1, "old", "other")];
    let fail = |kind: &str, why: &str| {
        let f = New { problem: "p".into(), steps: "s".into(), acceptance: "a".into(), kind: kind.into(), why: why.into(), ..Default::default() };
        judge(&known, true, "me", "now", false, "no", &Report { findings: vec![f], resolved: vec![1], strict: true, ..Default::default() })
    };
    assert!(fail("review", "").is_err() && fail("", "").is_err() && fail("gate", "").is_err());
    assert_eq!(fail("regression", "").unwrap().add.len(), 1);
    assert_eq!(fail("gate", "Anybody can read the token").unwrap().add[0].evidence, "Anybody can read the token");
}

#[test]
fn evidence_names_its_commit_and_stays_apart_from_packaging() {
    let (_d, db, store, t) = worker();
    let sha = "a".repeat(40);
    let base = json!({"kind": "test", "command": "cargo test", "outcome": "passed", "commit": sha});
    let with = |k: &str, v: Value| { let mut x = base.clone(); x[k] = v; record_evidence(&store, &t, &x) };
    assert!(with("commit", json!("abc")).is_err() && with("outcome", json!("fine")).is_err());
    assert!(with("failures", json!(["one"])).is_err(), "a pass with failures");
    assert!(with("kind", json!("proof")).is_err(), "a proof without its tree");
    with("kind", json!("packaging")).unwrap();
    let m = metrics(&store, &t, now_ms()).unwrap();
    assert!(m["to_first_build_ms"].is_null(), "a package is no proof that the application works");
    with("skipped", json!(["e2e: no display"])).unwrap();
    with("skipped", json!(["e2e: no display"])).unwrap();
    // It is there after a restart, once.
    drop(store);
    let again = Store::open(&db).unwrap();
    let kept: Vec<Value> = events(&again, &t.id).unwrap().into_iter().filter(|e| e.kind == "evidence").map(|e| e.body).collect();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1]["skipped"][0], "e2e: no display");
}

#[test]
fn an_interrupted_request_is_free_again_only_after_a_restart() {
    let (_d, db, store, t) = worker();
    assert_eq!(request(&store, &t.project_id, "k", true).unwrap(), Request::Mine);
    assert!(request(&store, &t.project_id, "k", true).is_err(), "the first one may still be starting it");
    drop(store);
    let store = Store::open(&db).unwrap();
    restarted(&store);
    assert_eq!(request(&store, &t.project_id, "k", true).unwrap(), Request::Mine);
    enrol(&store, &t, &json!({"request": "k"})).unwrap();
    forget_request(&store, &t.project_id, "k");
    assert_eq!(request(&store, &t.project_id, "k", true).unwrap(), Request::Existing(t.id.clone()), "a request that has its worker is kept");
}

#[test]
fn ready_means_this_commit_and_no_other() {
    let (_d, _db, store, t) = worker();
    let (one, two) = ("a".repeat(40), "b".repeat(40));
    store.add_item(&t.id, "assistant", "Claude", &format!("Done.\nCOUNCIL_READY: {one}"), None, None, None).unwrap();
    let items = store.items(&t.id, None).unwrap();
    assert!(is_ready(&store, &t, &items, &one).unwrap());
    assert!(!is_ready(&store, &t, &items, &two).unwrap());
    assert_eq!(ready_sha(&store, &t.id).unwrap(), Some(one));
}
