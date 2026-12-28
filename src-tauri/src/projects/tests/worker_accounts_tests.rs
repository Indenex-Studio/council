//! Reviews of cloud work in a project that allows only some accounts (`worker_accounts`): Council's
//! own, the coordinator's, and ones that wait in the cloud queue. Accounts and providers are stand-ins.
use super::review_routing_tests::{account, pushed, review, spawn, web, weekly_left};
use super::*;
use std::fs;

fn allow(st: &AppState, project: &str, accounts: &[&Account]) -> Project {
    let mut p = project_input(&st.store.project(project).unwrap());
    p.default_worker_accounts = accounts.iter().map(|a| a.id.clone()).collect();
    st.store.update_project(project, &p).unwrap()
}

fn second(d: &tempfile::TempDir, st: &AppState, kind: BackendKind, name: &str) -> Account {
    let folder = d.path().join(name);
    fs::create_dir(&folder).unwrap();
    st.store.add_account(kind, name, Some(&folder)).unwrap()
}

fn workers(st: &AppState, t: &Thread) -> usize {
    st.store.threads(Some(&t.project_id)).unwrap().len()
}

#[tokio::test(flavor = "multi_thread")]
async fn councils_cloud_reviews_keep_to_the_projects_accounts() {
    let (d, st, t, _head) = pushed().await;
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let other = second(&d, &st, BackendKind::Codex, "other-codex");
    let cloud = |p: &Project, used: &[String]| autopilot::cloud_reviewer_accounts(&st, p, &t, 1, used, &[]).map(|a| a[0].id.clone());
    assert_eq!(cloud(&allow(&st, &t.project_id, &[]), &[]), Ok(other.id.clone()), "as before: Codex, not the author's account");
    let only = allow(&st, &t.project_id, &[&claude]);
    assert_eq!(cloud(&only, &[]), Ok(claude.id.clone()), "although Codex has all its usage");
    // A retry never falls back to the ones left out, in the cloud or here.
    let used = [claude.id.clone()];
    assert!(cloud(&only, &used).unwrap_err().contains("include no Codex account"));
    let e = autopilot::reviewer_accounts(&st, &only, &t, 1, &used).unwrap_err().to_string();
    assert!(e.contains(&format!("{}: already has a review of this commit", claude.name)) && !e.contains("other-codex"), "{e}");
    // The second seat of the project chat is no worker account.
    let mut seat = only.clone();
    seat.reviewer_account_id = Some(other.id.clone());
    assert_eq!(cloud(&seat, &[]), Ok(claude.id.clone()));
    // Mixed: Codex first as before, unless only the author's own account of it is left.
    assert_eq!(cloud(&allow(&st, &t.project_id, &[&claude, &codex, &other]), &[]), Ok(other.id.clone()));
    assert_eq!(cloud(&allow(&st, &t.project_id, &[&claude, &codex]), &[]), Ok(claude.id.clone()));
    // Usage counts only for the allowed accounts.
    weekly_left(&st, &other, 1.);
    assert_eq!(cloud(&allow(&st, &t.project_id, &[&claude, &other]), &[]), Ok(claude.id.clone()), "the one with usage is left out");
}

/// A policy that wants another provider is not relaxed because the project allows only one.
#[tokio::test(flavor = "multi_thread")]
async fn a_required_other_provider_is_still_required() {
    let (d, st, t, _head) = pushed().await;
    let claude = account(&st, BackendKind::Claude);
    let other = second(&d, &st, BackendKind::Claude, "other-claude");
    crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":t.project_id,"policy":{"cross_provider_review":"require"}})).unwrap();
    let own = st.store.insert_thread(&t.project_id, "Web", "task", "claude", &claude.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
    let pick = |p: &Project| autopilot::reviewer_accounts(&st, p, &own, 1, &[]).map(|a| a[0].kind);
    assert_eq!(pick(&allow(&st, &t.project_id, &[])).unwrap(), BackendKind::Codex);
    let e = pick(&allow(&st, &t.project_id, &[&claude, &other])).unwrap_err().to_string();
    assert!(e.contains("other-claude: same provider as the author"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_coordinators_reviews_keep_to_the_projects_accounts() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    allow(&st, &t.project_id, &[&claude]);
    let before = workers(&st, &t);
    for extra in [json!({"backend":"codex"}), json!({"account":codex.name}), json!({"account":codex.id,"cloud":true})] {
        let e = format!("{:#}", spawn(&st, &t, review(&t, extra.clone())).await.unwrap_err());
        assert!(e.contains("among this project's worker accounts"), "{extra}: {e}");
    }
    assert_eq!(workers(&st, &t), before, "nothing was started");
    let (r, row) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert!(r.cloud && r.backend == "claude" && r.account_id == Some(claude.id), "{row}");
}

/// The coordinator's review waits for the cloud when its account is left out. It doesn't launch, the
/// coordinator hears once, and it goes on when the account is allowed again.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_cloud_review_is_held_and_told_once() {
    let (d, st, t, _head) = pushed().await;
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let launching = st.cloud_start.clone().try_lock_owned().unwrap();
    let (r, row) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert!(r.status == "queued" && r.account_id.as_ref() == Some(&codex.id), "{row}");
    drop(launching);
    allow(&st, &t.project_id, &[&claude]);
    for _ in 0..3 {
        coordinator::start_queued(&st, &st.sink()).await;
        autopilot::reconcile(&st, &st.sink()).await;
    }
    let now = st.store.thread(&r.id).unwrap();
    assert_eq!((now.status.as_str(), now.generation, now.session_id), ("queued", 0, None));
    assert_eq!(overflow_tests::launches(&d), 0);
    let told = st.store.items(&r.id, None).unwrap().into_iter().filter(|i| i.text.contains("remove_unstarted_worker") && i.text.contains(&codex.name)).count();
    assert_eq!(told, 1);
    // The user's own workers are not held.
    let mut own = st.store.thread(&r.id).unwrap();
    own.created_by = "user".into();
    assert_eq!(worker_accounts::hold(&st, &own).unwrap(), None);
    allow(&st, &t.project_id, &[&claude, &codex]);
    assert_eq!(worker_accounts::hold(&st, &st.store.thread(&r.id).unwrap()).unwrap(), None);
    coordinator::start_queued(&st, &st.sink()).await;
    assert_ne!(st.store.thread(&r.id).unwrap().status, "queued");
}

fn reviewers(st: &AppState, t: &Thread) -> Vec<Thread> {
    let mut all = cloud_autopilot_tests::reviewers(st, t);
    all.sort_by_key(|r| r.number);
    all
}

/// The pushed work is critical, and these accounts have a model that is confirmed for its reviews.
fn critical(st: &AppState, t: &Thread, reviewers: &[&Account]) {
    critical_on(st, t, reviewers, "cloud");
}

pub(in crate::projects) fn critical_on(st: &AppState, t: &Thread, reviewers: &[&Account], transport: &str) {
    st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", rusqlite::params![t.id, json!({"risk":"critical"}).to_string()]).unwrap();
    for a in reviewers {
        let model = json!({"model":"fixture","hidden":false,"inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"high"},{"reasoningEffort":"xhigh"}]});
        crate::orchestration::events::catalog(&st.store, &a.id, &json!({"data":[model],"nextCursor":null})).unwrap();
        crate::orchestration::subscription::set(&st.store, &json!({"action":"confirm","account_id":a.id,"provider":"codex","model":"fixture",
            "transport":transport,"subscription_only":true,"current_generation":true,"capabilities":["review","leadership"],"evidence_ref":"fixture","expires_at_ms":crate::store::now_ms() + 600_000})).unwrap();
    }
    crate::orchestration::ipc::set_state(st, json!({"scope":"project","project_id":t.project_id,"provider":"codex","policy":{"model":"fixture"}})).unwrap();
}

/// Critical work needs two accounts. When one reviewer passed it and the other ended without a
/// verdict, the retry used to go to the one that had passed.
#[tokio::test(flavor = "multi_thread")]
async fn a_critical_retry_never_goes_to_the_account_that_passed() {
    let (d, st, t, head) = pushed().await;
    let author = account(&st, BackendKind::Codex);
    let (b, c) = (second(&d, &st, BackendKind::Codex, "codex-b"), second(&d, &st, BackendKind::Codex, "codex-c"));
    allow(&st, &t.project_id, &[&author, &b, &c]);
    critical(&st, &t, &[&b, &c]);
    cloud_autopilot_tests::enable_handoffs(&st, &t);
    let idle = || {
        let m = crate::store::CloudMonitor { state: "completed".into(), since: 1, last_event: Some(1), ..Default::default() };
        st.store.conn().execute("UPDATE threads SET status='idle',cloud_monitor=?2 WHERE id=?1", rusqlite::params![t.id, serde_json::to_string(&m).unwrap()]).unwrap();
    };
    idle();
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let first = reviewers(&st, &t);
    assert_eq!(first.len(), 2, "{:?}", autopilot::history(&st, &t.id));
    for r in &first {
        stop_and_wait(&st, &r.id).await;
    }
    let passed = first[0].account_id.clone().unwrap();
    let verdict = json!({"expected_sha":head,"commit":head,"passed":true,"by_thread":first[0].id,"by_account":passed});
    st.store.add_item(&t.id, "review", "Reviewer", "Fine", Some(&verdict), Some("passed"), None).unwrap();
    for r in &first {
        st.store.set_thread_status(&r.id, "done", None).unwrap();
    }
    // The one that ended isn't allowed any more: nobody is left, so it waits and says why.
    let one = st.store.account(&passed).unwrap();
    allow(&st, &t.project_id, &[&author, &one]);
    idle();
    for _ in 0..2 {
        autopilot::advance(&st, &st.sink(), &t.id).await;
    }
    assert_eq!(reviewers(&st, &t).len(), 2, "no second review by the account that passed");
    let why: Vec<_> = autopilot::history(&st, &t.id).unwrap().into_iter().filter(|c| c.action == "escalate").filter_map(|c| c.detail).collect();
    assert!(why.len() == 1 && why[0].contains(&format!("{}: already has a review of this commit", one.name)), "{why:?}");
    // Allowed again, that one may try once more.
    allow(&st, &t.project_id, &[&author, &b, &c]);
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let now = reviewers(&st, &t);
    assert_eq!(now.len(), 3, "{:?}", autopilot::history(&st, &t.id));
    assert_eq!(now[2].account_id, first[1].account_id);
    stop_and_wait(&st, &now[2].id).await;
}

/// A review by the coordinator counts too: Council's second one goes to someone else.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_passed_is_out_for_council_and_the_cloud() {
    let (d, st, t, _head) = pushed().await;
    let (b, c) = (second(&d, &st, BackendKind::Codex, "codex-b"), second(&d, &st, BackendKind::Codex, "codex-c"));
    critical(&st, &t, &[&b, &c]);
    let p = allow(&st, &t.project_id, &[]);
    let both = [b.id.clone(), c.id.clone()];
    let pick = |passed: &[String]| autopilot::cloud_reviewer_accounts(&st, &p, &t, 1, &both, passed).map(|a| a[0].id.clone());
    assert_eq!(pick(&both[..1]), Ok(c.id.clone()));
    assert_eq!(pick(&both[1..]), Ok(b.id.clone()));
    assert!(pick(&both).unwrap_err().contains("critical work needs two accounts"));
}

/// Its account is left out while the launch downloads the repository: nothing is sent, and the
/// review waits in the queue instead of failing.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_review_left_out_during_its_launch_waits_in_the_queue() {
    let (d, st, t, head) = pushed().await;
    web(&d, &st, &head);
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    allow(&st, &t.project_id, &[&claude]);
    fs::write(d.path().join("pause"), "repo clone").unwrap();
    let launch = {
        let (st, t) = (st.clone(), t.clone());
        tokio::spawn(async move { spawn(&st, &t, review(&t, json!({}))).await })
    };
    cloud_autopilot_tests::eventually("the download", || d.path().join("waiting").exists()).await;
    allow(&st, &t.project_id, &[&codex]);
    fs::write(d.path().join("release"), "").unwrap();
    let (r, row) = launch.await.unwrap().unwrap();
    assert!(r.backend == "claude" && r.cloud, "{row}");
    let held = |r: &Thread| {
        assert_eq!((r.status.as_str(), r.generation, &r.session_id, &r.error), ("queued", 0, &None, &None));
        assert_eq!(overflow_tests::launches(&d), 0);
        let why = queue::waiting_for(&st, r).unwrap()["reason"].as_str().unwrap().to_string();
        assert!(why.contains(&claude.name) && why.contains("no longer among this project's worker accounts"), "{why}");
    };
    held(&r);
    assert!(st.cloud_waits.lock().unwrap().is_empty(), "no failed try");
    let said = format!("Queued: {} is no longer among this project's worker accounts, so this review doesn't start on it. Nothing was sent.", claude.name);
    assert!(st.store.items(&r.id, None).unwrap().iter().any(|i| i.text == said));
    // It stays there on later passes, and starts once, when its account is allowed again.
    coordinator::start_queued(&st, &st.sink()).await;
    held(&st.store.thread(&r.id).unwrap());
    allow(&st, &t.project_id, &[&claude]);
    for _ in 0..2 {
        coordinator::start_queued(&st, &st.sink()).await;
    }
    cloud_autopilot_tests::eventually("the launch", || st.store.thread(&r.id).unwrap().status == "cloud_pending").await;
    assert_eq!(overflow_tests::launches(&d), 1);
}

/// The same for Codex, right after the queue claimed it and right before the task is requested.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_review_left_out_after_its_claim_waits_in_the_queue() {
    let (d, st, t, _head) = pushed().await;
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let launching = st.cloud_start.clone().try_lock_owned().unwrap();
    let (r, row) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert!(r.status == "queued" && r.account_id.as_ref() == Some(&codex.id), "{row}");
    for late in [false, true] {
        allow(&st, &t.project_id, &[&claude, &codex]);
        // As a queue pass reads it.
        let r = crate::store::Store::thread_in(&st.store.conn(), &r.id).unwrap();
        assert!(crate::optimization::admission::claim(&st, &r).unwrap(), "late={late}");
        let claimed = claim_cloud_launch(&st, &r).unwrap().unwrap();
        allow(&st, &t.project_id, &[&claude]);
        if late {
            let e = start_codex_cloud(st.clone(), st.sink(), &claimed.thread, Some("Review it".into()), worker::CloudStart::Create).await.unwrap_err();
            assert!(crate::orchestration::dispatch::held(&e), "{e:#}");
            assert!(cloud_capacity::try_later(&st, &st.sink(), &claimed.thread, &e).await);
        } else {
            run_cloud_launch(&st, &st.sink(), claimed).await.unwrap();
        }
        let now = st.store.thread(&r.id).unwrap();
        assert_eq!((now.status.as_str(), now.generation, now.session_id, now.error), ("queued", 0, None, None), "late={late}");
        assert_eq!(overflow_tests::launches(&d), 0);
    }
    drop(launching);
    allow(&st, &t.project_id, &[&claude, &codex]);
    coordinator::start_queued(&st, &st.sink()).await;
    assert_ne!(st.store.thread(&r.id).unwrap().status, "queued", "it starts again by itself");
    stop_and_wait(&st, &r.id).await;
}

pub(in crate::projects) fn outside_pass(st: &AppState, t: &Thread, head: &str, account: &Account) {
    let verdict = json!({"expected_sha":head,"commit":head,"passed":true,"by_thread":"coordinators-review","by_account":account.id});
    st.store.add_item(&t.id, "review", "Reviewer", "Fine", Some(&verdict), Some("passed"), None).unwrap();
}

fn idle(st: &AppState, t: &Thread) {
    let m = crate::store::CloudMonitor { state: "completed".into(), since: 1, last_event: Some(1), ..Default::default() };
    st.store.conn().execute("UPDATE threads SET status='idle',cloud_monitor=?2 WHERE id=?1", rusqlite::params![t.id, serde_json::to_string(&m).unwrap()]).unwrap();
}

/// The coordinator's review passed critical work and Council's own is still to come. Each heartbeat
/// used to take that pass for the answer of Council's reviewer, and start another one.
#[tokio::test(flavor = "multi_thread")]
async fn a_coordinators_pass_starts_no_second_review_beside_councils() {
    let (d, st, t, head) = pushed().await;
    let author = account(&st, BackendKind::Codex);
    let (b, c, e) = (second(&d, &st, BackendKind::Codex, "codex-b"), second(&d, &st, BackendKind::Codex, "codex-c"), second(&d, &st, BackendKind::Codex, "codex-e"));
    allow(&st, &t.project_id, &[&author, &b, &c]);
    critical(&st, &t, &[&b, &c, &e]);
    cloud_autopilot_tests::enable_handoffs(&st, &t);
    outside_pass(&st, &t, &head, &b);
    idle(&st, &t);
    let beats = || async {
        for _ in 0..3 {
            autopilot::reconcile(&st, &st.sink()).await;
            autopilot::advance(&st, &st.sink(), &t.id).await;
        }
        let all = reviewers(&st, &t);
        assert_eq!(all.len(), 1, "{:?}", autopilot::history(&st, &t.id));
        assert_eq!(all[0].account_id.as_ref(), Some(&c.id));
        all[0].clone()
    };
    // In the queue, with no other account and with a free one.
    let launching = st.cloud_start.clone().try_lock_owned().unwrap();
    assert_eq!(beats().await.status, "queued");
    allow(&st, &t.project_id, &[&author, &b, &c, &e]);
    let r = beats().await;
    assert_eq!(r.status, "queued");
    // Running, and after Council was closed meanwhile.
    let m = crate::store::CloudMonitor { state: "working".into(), since: crate::store::now_ms(), last_event: Some(crate::store::now_ms()), ..Default::default() };
    st.store.conn().execute("UPDATE threads SET status='working',generation=1,session_id='cloud-review-1',cloud_phase='sent',started_at=1,cloud_monitor=?2 WHERE id=?1",
        rusqlite::params![r.id, serde_json::to_string(&m).unwrap()]).unwrap();
    assert_eq!(beats().await.status, "working");
    st.store.mark_threads_interrupted().unwrap();
    beats().await;
    drop(launching);
}

/// A review the coordinator started itself is under way: Council gives its account no second one,
/// and waits for it without asking anyone for a decision.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_with_a_review_under_way_gets_no_second_one() {
    let (d, st, t, _head) = pushed().await;
    let author = account(&st, BackendKind::Codex);
    let (b, c) = (second(&d, &st, BackendKind::Codex, "codex-b"), second(&d, &st, BackendKind::Codex, "codex-c"));
    allow(&st, &t.project_id, &[&author, &b, &c]);
    critical(&st, &t, &[&b, &c]);
    cloud_autopilot_tests::enable_handoffs(&st, &t);
    let launching = st.cloud_start.clone().try_lock_owned().unwrap();
    let (r, row) = spawn(&st, &t, review(&t, json!({"account":b.id,"risk":"critical"}))).await.unwrap();
    assert!(r.status == "queued" && r.account_id.as_ref() == Some(&b.id), "{row}");
    idle(&st, &t);
    for _ in 0..3 {
        autopilot::advance(&st, &st.sink(), &t.id).await;
    }
    assert!(reviewers(&st, &t).is_empty(), "{:?}", autopilot::history(&st, &t.id));
    assert!(!autopilot::history(&st, &t.id).unwrap().iter().any(|c| c.action == "escalate"));
    let said = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("codex-b: already has a review of this commit")).count();
    assert_eq!(said, 1);
    // It ended without a verdict: both accounts are free again.
    st.store.set_thread_status(&r.id, "done", None).unwrap();
    autopilot::advance(&st, &st.sink(), &t.id).await;
    let mut ids: Vec<_> = reviewers(&st, &t).into_iter().filter_map(|r| r.account_id).collect();
    ids.sort();
    let mut both = vec![b.id.clone(), c.id.clone()];
    both.sort();
    assert_eq!(ids, both);
    drop(launching);
}
