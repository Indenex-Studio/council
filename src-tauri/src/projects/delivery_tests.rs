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
    // A bare failure is asked about once. After that it is still a finding.
    assert!(judge(&[], false, "r", "s", false, "It panics", &Report::default()).is_err());
    let c = judge(&[], false, "r", "s", false, "It panics", &Report { asked: true, ..Default::default() }).unwrap();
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
    // A failure has to say what it is about, and keeps what it says nothing about.
    let fail = |still: &[i64]| judge(&known, true, "me", "now", false, "no", &Report { resolved: vec![1], still_open: still.to_vec(), strict: true, ..Default::default() });
    assert!(fail(&[]).is_err());
    let left = fail(&[2]).unwrap();
    assert_eq!((left.close, left.add.len(), left.reopen, left.stands), (vec![1], 0, vec![2], vec![3]));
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
    // A defect that the earlier review missed is no regression, and needs the same as any finding.
    assert_eq!(fail("missed", "").unwrap().add[0].kind, "missed");
    let bare = New { problem: "p".into(), kind: "missed".into(), ..Default::default() };
    assert!(judge(&known, true, "me", "now", false, "no", &Report { findings: vec![bare], resolved: vec![1], ..Default::default() }).is_err());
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

fn reviewer(store: &Store, t: &Thread, n: u32) -> Thread {
    store.create_thread(&t.project_id, &format!("R{n}"), "x", "claude", t.account_id.as_deref().unwrap(), None, "read_only", "coordinator").unwrap()
}

fn checked() -> Vec<Checked> {
    vec![Checked { requirement: "It rounds".into(), how: "Read round.rs".into(), evidence: "round.rs:3".into() }]
}

fn say(store: &Store, t: &Thread, r: &Thread, sha: &str, passed: bool, mut rep: Report) -> Result<(String, Vec<String>)> {
    if passed { rep.checked = checked(); }
    record(store, t, r, "R", passed, "summary", json!({"passed": passed, "commit": sha, "by_thread": r.id, "by_account": r.id}), &rep)
}

#[test]
fn someone_elses_pass_keeps_a_finding_that_was_confirmed_at_this_commit() {
    let (_d, _db, store, t) = worker();
    let (s1, s2) = ("1".repeat(40), "2".repeat(40));
    let (a, b, c) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2), reviewer(&store, &t, 3));
    let f = New { problem: "Rounds down".into(), steps: "s".into(), acceptance: "a".into(), ..Default::default() };
    say(&store, &t, &a, &s1, false, Report { findings: vec![f], strict: true, ..Default::default() }).unwrap();
    // At the corrected commit B checks it: still there. C passes the same commit and calls it fixed.
    assert_eq!(say(&store, &t, &b, &s2, false, Report { still_open: vec![1], strict: true, ..Default::default() }).unwrap().1, ["F1"]);
    let _ = say(&store, &t, &c, &s2, true, Report { resolved: vec![1], strict: true, ..Default::default() });
    assert_eq!(open_ids(&store, &t.id).unwrap(), ["F1"], "B's failure at this commit stands");
}

#[test]
fn a_cloud_recheck_does_not_turn_unrelated_work_into_a_blocker() {
    let (_d, _db, store, t) = worker();
    let (s1, s2) = ("1".repeat(40), "2".repeat(40));
    let (a, b) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2));
    let f = New { problem: "Rounds down".into(), steps: "s".into(), acceptance: "a".into(), ..Default::default() };
    say(&store, &t, &a, &s1, false, Report { findings: vec![f], strict: true, ..Default::default() }).unwrap();
    enrol(&store, &b, &json!({"review": {"target": t.id, "sha": s2, "mode": "focused", "since": s1}})).unwrap();
    let rep = Report::from_text("COUNCIL_FINDING: {\"problem\":\"The menu is misaligned\",\"steps\":\"s\",\"acceptance\":\"a\",\"kind\":\"review\"}\nCOUNCIL_RESOLVED: F1\nCOUNCIL_VERDICT: FAIL");
    let _ = say(&store, &t, &b, &s2, false, rep);
    let open: Vec<String> = findings(&store, &t.id).unwrap().into_iter().filter(|f| f.open()).map(|f| f.problem).collect();
    assert!(!open.iter().any(|p| p.contains("menu")), "{open:?}");
}

#[test]
fn a_failure_keeps_what_it_leaves_unmentioned_and_a_late_one_moves_nothing() {
    let (_d, _db, store, t) = worker();
    let (s1, s2) = ("1".repeat(40), "2".repeat(40));
    let (a, b, c) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2), reviewer(&store, &t, 3));
    let f = |p: &str| New { problem: p.into(), steps: "s".into(), acceptance: "a".into(), kind: "regression".into(), ..Default::default() };
    say(&store, &t, &a, &s1, false, Report { findings: vec![f("Rounds down")], strict: true, ..Default::default() }).unwrap();
    // B fails the next commit for something else and says nothing about F1.
    say(&store, &t, &b, &s2, false, Report { findings: vec![f("Leaks")], strict: true, ..Default::default() }).unwrap();
    // A's late word about the first commit doesn't hand F1 back to whoever comes next.
    let late = json!({"passed": false, "commit": s1, "by_thread": a.id, "by_account": a.id, "late": true});
    record(&store, &t, &a, "R", false, "late", late, &Report { still_open: vec![1], strict: true, ..Default::default() }).unwrap();
    let _ = say(&store, &t, &c, &s2, true, Report { resolved: vec![1, 2], strict: true, ..Default::default() });
    assert_eq!(open_ids(&store, &t.id).unwrap(), ["F1", "F2"]);
    // B itself, or anybody at a new commit, can settle them.
    let s3 = "3".repeat(40);
    assert!(say(&store, &t, &c, &s3, true, Report { resolved: vec![1, 2], strict: true, ..Default::default() }).unwrap().1.is_empty());
}

#[test]
fn each_account_reads_all_of_critical_work_before_it_rechecks() {
    let (_d, _db, store, t) = worker();
    let (s1, s2, s3) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
    let (a, b) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2));
    let modes = |sha: &str, who: &[&str]| plan_rounds(&store, &t, sha, 2, who).unwrap().iter().map(|r| (r["mode"].as_str().unwrap().to_string(), r["since"].as_str().map(|s| s[..1].to_string()))).collect::<Vec<_>>();
    let (full, since) = (("full".to_string(), None), |s: &str| ("focused".to_string(), Some(s.to_string())));
    assert_eq!(modes(&s1, &[&a.id, &b.id]), [full.clone(), full.clone()]);
    let f = New { problem: "Rounds down".into(), steps: "s".into(), acceptance: "a".into(), ..Default::default() };
    say(&store, &t, &a, &s1, false, Report { findings: vec![f], strict: true, ..Default::default() }).unwrap();
    // Whichever is named first: A did its whole review, B still owes one.
    assert_eq!(modes(&s2, &[&a.id, &b.id]), [since("1"), full.clone()]);
    assert_eq!(modes(&s2, &[&b.id, &a.id]), [full, since("1")]);
    say(&store, &t, &b, &s2, false, Report { still_open: vec![1], strict: true, ..Default::default() }).unwrap();
    assert_eq!(modes(&s3, &[&a.id, &b.id]), [since("1"), since("2")], "each from what it saw last");
    assert_eq!(modes(&s3, &["somebody"]), [since("2")], "two have read all of it");
}

#[test]
fn prose_in_a_failed_recheck_reaches_the_owner() {
    let (_d, _db, store, t) = worker();
    let (s1, s2) = ("1".repeat(40), "2".repeat(40));
    let (a, b) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2));
    let f = New { problem: "Rounds down".into(), steps: "s".into(), acceptance: "a".into(), ..Default::default() };
    say(&store, &t, &a, &s1, false, Report { findings: vec![f], strict: true, ..Default::default() }).unwrap();
    enrol(&store, &b, &json!({"review": {"target": t.id, "sha": s2, "mode": "focused", "since": s1}})).unwrap();
    let text = "F1 is fixed, but the correction deletes the user's data on save.\nCOUNCIL_VERDICT: FAIL";
    record(&store, &t, &b, "R", false, text, json!({"passed": false, "commit": s2, "by_thread": b.id, "by_account": b.id}), &Report { asked: true, ..Report::from_text(text) }).unwrap();
    let open: Vec<String> = findings(&store, &t.id).unwrap().iter().filter(|f| f.open()).map(Finding::text).collect();
    assert!(open.iter().any(|p| p.contains("deletes the user's data")), "the owner is sent only: {open:?}");
    // One with Council's tools is asked for what it left out.
    let c = reviewer(&store, &t, 3);
    let e = say(&store, &t, &c, &"3".repeat(40), false, Report { strict: true, ..Default::default() }).unwrap_err();
    assert!(e.is::<Incomplete>() && format!("{e}").contains("still_open"), "{e:#}");
}

/// One rule for a defect that the earlier review missed, whoever reports it and however.
#[test]
fn a_missed_defect_fails_a_recheck_in_every_form() {
    let whole = r#"{"problem":"It crashes on start","steps":"Start it","acceptance":"It starts"}"#;
    let with_kind = whole.replace('}', r#","kind":"missed"}"#);
    let forms = [
        ("a local report", None, false),
        ("a cloud finding with its kind", Some(format!("COUNCIL_FINDING: {with_kind}\nCOUNCIL_RESOLVED: F1")), false),
        ("a cloud finding without its kind", Some(format!("COUNCIL_FINDING: {whole}\nCOUNCIL_RESOLVED: F1")), true),
        ("a cloud finding without steps", Some("COUNCIL_FINDING: {\"problem\":\"It crashes on start\"}\nCOUNCIL_RESOLVED: F1".to_string()), true),
        ("prose", Some("F1 is fixed, but It crashes on start.\nCOUNCIL_VERDICT: FAIL".to_string()), true),
    ];
    for (form, text, asked_first) in forms {
        let (_d, _db, store, t) = worker();
        let (s1, s2) = ("1".repeat(40), "2".repeat(40));
        let (a, b) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2));
        let f = |p: &str, kind: &str| New { problem: p.into(), steps: "s".into(), acceptance: "a".into(), kind: kind.into(), ..Default::default() };
        say(&store, &t, &a, &s1, false, Report { findings: vec![f("Rounds down", "")], strict: true, ..Default::default() }).unwrap();
        enrol(&store, &b, &json!({"review": {"target": t.id, "sha": s2, "mode": "focused", "since": s1}})).unwrap();
        let report = match &text {
            None => Report { findings: vec![f("It crashes on start", "missed")], resolved: vec![1], strict: true, ..Default::default() },
            Some(text) => Report::from_text(text),
        };
        let fail = |r: &Report| record(&store, &t, &b, "R", false, text.as_deref().unwrap_or("no"), json!({"passed": false, "commit": s2, "by_thread": b.id, "by_account": b.id}), r);
        if asked_first {
            assert!(fail(&report).unwrap_err().is::<Incomplete>(), "{form} is asked about once");
        }
        fail(&Report { asked: asked_first, ..report }).unwrap();
        let found: Vec<_> = findings(&store, &t.id).unwrap().into_iter().filter(|f| f.open() && f.problem.contains("crashes")).map(|f| f.origin).collect();
        assert_eq!(found, ["missed"], "{form}");
    }
}

#[test]
fn a_repeated_title_keeps_its_new_evidence() {
    let (_d, _db, store, t) = worker();
    let (s1, s2, s3) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
    let (a, b, c) = (reviewer(&store, &t, 1), reviewer(&store, &t, 2), reviewer(&store, &t, 3));
    let f = |steps: &str| New { problem: "The proof fails".into(), steps: steps.into(), acceptance: "a".into(), kind: "regression".into(), ..Default::default() };
    say(&store, &t, &a, &s1, false, Report { findings: vec![f("types")], strict: true, ..Default::default() }).unwrap();
    say(&store, &t, &b, &s2, true, Report { resolved: vec![1], strict: true, ..Default::default() }).unwrap();
    say(&store, &t, &c, &s3, false, Report { findings: vec![f("migration test loses rows")], strict: true, ..Default::default() }).unwrap();
    let open: Vec<String> = findings(&store, &t.id).unwrap().iter().filter(|f| f.open()).map(Finding::text).collect();
    assert!(open.iter().any(|p| p.contains("loses rows")), "the owner is sent only: {open:?}");
}

#[test]
fn a_cloud_launch_cut_off_by_a_restart_is_the_same_request() {
    let (_d, _db, store, t) = worker();
    assert_eq!(request(&store, &t.project_id, "k", false).unwrap(), Request::Mine);
    enrol(&store, &t, &json!({"request": "k"})).unwrap();
    store.conn().execute("UPDATE threads SET cloud=1,status='starting',cloud_phase='sent' WHERE id=?1", [&t.id]).unwrap();
    store.mark_threads_interrupted().unwrap();
    let now = store.thread(&t.id).unwrap();
    assert_eq!(request(&store, &t.project_id, "k", false).unwrap(), Request::Existing(t.id.clone()), "{} {:?}", now.status, now.error);
}

#[test]
fn a_full_pass_says_what_was_checked() {
    let pass = |focused: bool, checked: Vec<Checked>| judge(&[], focused, "me", "now", true, "ok", &Report { checked, asked: true, ..Default::default() });
    assert!(pass(false, vec![]).unwrap_err().0.contains("COUNCIL_CHECKED"), "asked before or not");
    let half = Checked { evidence: String::new(), ..checked().remove(0) };
    assert!(pass(false, vec![checked().remove(0), half]).is_err());
    assert!(pass(false, checked()).is_ok() && pass(true, vec![]).is_ok(), "a recheck answers the findings");
    let read = |text: &str| pass(false, Report::from_text(text).checked).is_ok();
    assert!(read("COUNCIL_CHECKED: {\"requirement\":\"a\",\"how\":\"b\",\"evidence\":\"c\"}"));
    assert!(!read("COUNCIL_CHECKED: everything") && !read("I read it all"));
}

#[test]
fn a_cloud_finding_needs_steps_and_acceptance_or_one_question() {
    let bare = Report::from_text("COUNCIL_FINDING: {\"problem\":\"Panics\"}");
    let fail = |r: &Report| judge(&[], false, "me", "now", false, "no", r);
    assert!(fail(&bare).is_err());
    assert_eq!(fail(&Report { asked: true, ..bare }).unwrap().add[0].problem, "Panics");
}
