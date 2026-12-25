//! The coordinator's reviews when no model has confirmed subscription coverage, which is how every
//! installation starts: `review_of` asks the router for evidence that nobody has given.
use super::*;
use std::fs;

/// A pushed Codex cloud worker with both "run on the web" project settings and cloud first on.
async fn pushed() -> (tempfile::TempDir, Arc<AppState>, Thread, String) {
    let (d, mut st, _sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let root = d.path();
    let p = st.store.project(&t.project_id).unwrap();
    let mut config = project_input(&p);
    config.worker_tools.cloud_default = true;
    config.worker_tools.claude_cloud_default = true;
    config.worker_tools.codex_cloud_env = "frozen".into();
    st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.notifications = false;
        s.cloud_first = true;
        s.autonomous_handoffs = false;
        s.codex_path = s.claude_path.clone();
        s.claude_path = fake("fake_claude_worker.sh");
    }
    let (repo, origin, work) = (root.join("repo"), root.join("origin.git"), root.join("cloud"));
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::write(work.join("feature"), "x").unwrap();
    git::git(&work, &["add", "."]).unwrap();
    git::git(&work, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "feature"]).unwrap();
    git::git(&work, &["push", "-q", "origin", "HEAD:refs/heads/codex/work"]).unwrap();
    let head = git::git(&work, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    fs::write(root.join("head"), &head).unwrap();
    fs::write(root.join("comparison"), "1").unwrap();
    st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&t.id]).unwrap();
    (d, st, t, head)
}

async fn spawn(st: &Arc<AppState>, t: &Thread, args: serde_json::Value) -> Result<(Thread, serde_json::Value)> {
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: t.project_id.clone(), thread_id: "fixture".into() };
    let row: serde_json::Value = serde_json::from_str(&crate::mcp::tools::call(st, &grant, "spawn_worker", &args).await?)?;
    Ok((st.store.thread(row["id"].as_str().unwrap())?, row))
}

/// The way out on 0.1.61: a read-only Claude worker started from the reviewed branch, without a
/// review assignment, runs on this computer and its verdict counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_claude_worker_on_the_branch_can_review_without_routing_evidence() {
    let (_d, st, t, head) = pushed().await;
    let (r, row) = spawn(&st, &t, json!({"title":"Review","task":format!("Review worker {} at {head}.", t.id),
        "backend":"claude","permission_profile":"read_only","cloud":false,"start_from_branch":"codex/work"})).await.unwrap();
    assert!(!r.cloud && r.backend == "claude" && r.profile == "read_only", "{row}");
    assert_eq!(git::git(Path::new(r.worktree_path.as_deref().unwrap()), &["rev-parse", "HEAD"]).unwrap().trim(), head);
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: t.project_id.clone() };
    crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":true,"summary":"ok","expected_sha":head})).await.unwrap();
    let items = st.store.items(&t.id, None).unwrap();
    assert!(items.iter().any(|i| i.kind == "review" && i.status.as_deref() == Some("passed")));
    review_gate(&st, &t).await.unwrap();
    stop_and_wait(&st, &r.id).await;
}

fn weekly_left(st: &AppState, account: &Account, pct: f64) {
    let row = json!({"account_id":account.id,"provider":account.kind.as_str(),"observed_at_ms":crate::store::now_ms(),
        "weekly_remaining_pct":pct,"weekly_reset_at_ms":crate::store::now_ms() + 86_400_000,"thread_id":null});
    st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![account.id, row.to_string()]).unwrap();
}

fn account(st: &AppState, kind: BackendKind) -> Account {
    st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap()
}

fn review(t: &Thread, extra: serde_json::Value) -> serde_json::Value {
    let mut a = json!({"title":"Review","task":"Review it","permission_profile":"read_only","review_of":t.id,"task_kind":"review","risk":"high"});
    a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    a
}

fn texts(st: &AppState, id: &str) -> Vec<String> {
    st.store.items(id, None).unwrap().into_iter().map(|i| i.text).collect()
}

/// What refused Hearthwood's reviews: no account has a model with confirmed coverage. The review
/// starts on the account's defaults, keeps its assignment and is pinned to the commit.
#[tokio::test(flavor = "multi_thread")]
async fn an_assigned_review_starts_without_confirmed_coverage() {
    for extra in [json!({}), json!({"backend":"codex"}), json!({"backend":"claude"}), json!({"backend":"claude","cloud":false})] {
        let (_d, st, t, head) = pushed().await;
        let (r, row) = spawn(&st, &t, review(&t, extra.clone())).await.unwrap();
        assert!(r.cloud && r.backend == "codex" && r.created_by == "cloud-review", "{extra}: {row}");
        assert!(r.task.contains(&head), "{}", r.task);
        let facts = crate::orchestration::dispatch::facts(&st.store, &r.id).unwrap();
        assert_eq!((facts["review_of"].as_str(), &facts["routing_fallback"]), (Some(t.id.as_str()), &json!(true)));
        assert!(texts(&st, &r.id).iter().any(|x| x.contains("No model has confirmed subscription coverage")));
        stop_and_wait(&st, &r.id).await;
    }
}

/// With Codex nearly out, a review moves to Claude by itself, whoever it was asked for, and its
/// verdict counts for the pinned commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_moves_to_claude_when_codex_is_nearly_out() {
    for extra in [json!({}), json!({"backend":"codex"}), json!({"backend":"claude"})] {
        let (_d, st, t, head) = pushed().await;
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let (r, row) = spawn(&st, &t, review(&t, extra.clone())).await.unwrap();
        assert!(!r.cloud && r.backend == "claude" && r.profile == "read_only", "{extra}: {row}");
        assert_eq!(git::git(Path::new(r.worktree_path.as_deref().unwrap()), &["rev-parse", "HEAD"]).unwrap().trim(), head);
        assert!(r.task.contains(&head) && r.task.contains("Don't build or test here"), "{}", r.task);
        let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Worker, thread_id: r.id.clone(), project_id: t.project_id.clone() };
        crate::mcp::tools::call(&st, &grant, "record_review", &json!({"id":t.id,"passed":true,"summary":"ok","expected_sha":head})).await.unwrap();
        review_gate(&st, &t).await.unwrap();
        stop_and_wait(&st, &r.id).await;
    }
}

/// Ordinary work moves too, to a Claude web session, so it stays in the cloud.
#[tokio::test(flavor = "multi_thread")]
async fn work_moves_to_claude_on_the_web_when_codex_is_nearly_out() {
    for extra in [json!({}), json!({"backend":"codex"}), json!({"risk":"high","complexity":"high"})] {
        let (d, st, t, _head) = pushed().await;
        // The fake GitHub reports this head for every branch, and the new one doesn't exist yet.
        fs::remove_file(d.path().join("head")).unwrap();
        st.settings.write().unwrap().claude_path = d.path().join("fake").display().to_string();
        weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
        let p = st.store.project(&t.project_id).unwrap();
        let mut config = project_input(&p);
        config.worker_tools.claude_cloud_default = false;
        st.store.update_project(&p.id, &config).unwrap();
        let mut a = json!({"title":"Fix login","task":"Fix the form","files":["login/"]});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (w, row) = spawn(&st, &t, a).await.unwrap();
        assert!(w.cloud && w.backend == "claude", "{extra}: {row}");
    }
}

/// With usage left nothing moves, and a second account of the same provider goes first.
#[tokio::test(flavor = "multi_thread")]
async fn another_account_of_the_same_provider_goes_first() {
    let (d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    let first = account(&st, BackendKind::Claude);
    let folder = d.path().join("second");
    fs::create_dir(&folder).unwrap();
    let second = st.store.add_account(BackendKind::Claude, "Second", Some(&folder)).unwrap();
    let pick = |args: serde_json::Value| crate::orchestration::delegate_or_default(&st, &project, &args, &mut json!({"task":{}})).unwrap().id;
    let named = json!({"account":first.id,"cloud":false});
    weekly_left(&st, &first, 40.);
    assert_eq!(pick(named.clone()), first.id);
    weekly_left(&st, &first, 2.);
    assert_eq!(pick(named.clone()), second.id);
    weekly_left(&st, &second, 2.);
    assert_eq!(pick(named.clone()), account(&st, BackendKind::Codex).id);
    // Everything is low: nothing better exists, so the choice stands.
    weekly_left(&st, &account(&st, BackendKind::Codex), 1.);
    assert_eq!(pick(named), first.id);
}

/// What the user decided is never dropped: critical work, a model, a policy, another provider.
#[tokio::test(flavor = "multi_thread")]
async fn critical_work_models_and_policies_stay_blocked() {
    let (_d, st, t, _head) = pushed().await;
    let e = spawn(&st, &t, review(&t, json!({"risk":"critical"}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("Model subscription coverage"), "{e:#}");
    let e = spawn(&st, &t, review(&t, json!({"backend":"claude","model":"claude-opus-5-6"}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("Routing blocked"), "{e:#}");
    let policy = |p: serde_json::Value| crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":t.project_id,"policy":p})).unwrap();
    policy(json!({"denied":["fixture"]}));
    let e = spawn(&st, &t, review(&t, json!({}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("Routing blocked"), "{e:#}");
    // Codex wrote it, so only Claude may review it.
    policy(json!({"cross_provider_review":"require"}));
    let e = spawn(&st, &t, review(&t, json!({"backend":"codex"}))).await.unwrap_err();
    assert!(format!("{e:#}").contains("another provider"), "{e:#}");
    let (r, row) = spawn(&st, &t, review(&t, json!({}))).await.unwrap();
    assert!(r.backend == "claude" && !r.cloud, "{row}");
    stop_and_wait(&st, &r.id).await;
}

/// Council's own reviews move the same way: in the cloud on Codex while it has usage, else on
/// Claude, and back in the Codex queue when no account has any left.
#[tokio::test(flavor = "multi_thread")]
async fn autopilots_reviews_move_to_claude_when_codex_is_nearly_out() {
    let (_d, st, t, _head) = pushed().await;
    let project = st.store.project(&t.project_id).unwrap();
    let (claude, codex) = (account(&st, BackendKind::Claude), account(&st, BackendKind::Codex));
    let cloud = || autopilot::cloud_reviewer_accounts(&st, &project, &t, 1, &[]);
    assert_eq!(cloud().unwrap()[0].id, codex.id);
    weekly_left(&st, &codex, 1.);
    assert!(cloud().unwrap_err().contains("almost none of its usage"));
    // Also for work Claude wrote, which would otherwise prefer Codex.
    let mut author = t.clone();
    author.backend = "claude".into();
    author.account_id = Some("another-claude-account".into());
    assert_eq!(autopilot::reviewer_accounts(&st, &project, &author, 1, &[]).unwrap()[0].id, claude.id);
    weekly_left(&st, &claude, 1.);
    assert_eq!(cloud().unwrap()[0].id, codex.id);
}
