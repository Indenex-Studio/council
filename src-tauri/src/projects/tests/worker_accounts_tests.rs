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
    let cloud = |p: &Project, used: &[String]| autopilot::cloud_reviewer_accounts(&st, p, &t, 1, used).map(|a| a[0].id.clone());
    assert_eq!(cloud(&allow(&st, &t.project_id, &[]), &[]), Ok(other.id.clone()), "as before: Codex, not the author's account");
    let only = allow(&st, &t.project_id, &[&claude]);
    assert_eq!(cloud(&only, &[]), Ok(claude.id.clone()), "although Codex has all its usage");
    // A retry never falls back to the ones left out, in the cloud or here.
    let used = [claude.id.clone()];
    assert!(cloud(&only, &used).unwrap_err().contains("include no Codex account"));
    let e = autopilot::reviewer_accounts(&st, &only, &t, 1, &used).unwrap_err().to_string();
    assert!(e.contains(&format!("{}: already had a review of this commit", claude.name)) && !e.contains("other-codex"), "{e}");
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
