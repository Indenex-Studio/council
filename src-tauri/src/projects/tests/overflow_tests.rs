//! Cloud overflow: with every local slot busy, waiting local work moves to a Codex cloud task
//! (opt-in), keeping its identity, branch and queue entry. Work that can't safely move, or no
//! account with room, leaves the queue exactly as before.
use super::*;
use std::fs;

/// One local slot, already taken, and a project on (fake) GitHub whose Codex cloud launches are
/// recorded in `launches`.
pub(super) fn overflow_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Project) {
    let (d, mut st, sink, p) = web_fixture();
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let mut config = project_input(&p);
    config.worker_tools.codex_cloud_env = "frozen".into();
    let p = st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.codex_path = s.claude_path.clone();
        s.max_workers = 1;
        s.notifications = false;
    }
    let repo = PathBuf::from(p.repo_path.clone().unwrap());
    git::git(&repo, &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
    // As if fetched: GitHub's base is the local base.
    git::git(&repo, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();
    fake_launcher(&cloud::launcher_dir(&st, &p.id, "org/demo", "main"));
    st.store.create_thread(&p.id, "Busy", "occupied", "claude", "a", None, "read_only", "user").unwrap();
    (d, st, sink, p)
}

async fn queued_local(st: &Arc<AppState>, sink: &Sink, p: &Project, title: &str, profile: &str) -> Thread {
    let mut req = new(p, st, BackendKind::Claude, title);
    req.profile = profile.into();
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    assert_eq!((t.status.as_str(), t.cloud), ("queued", false), "{:?}", t.error);
    assert!(Path::new(t.worktree_path.as_deref().unwrap()).exists());
    t
}

pub(super) fn launches(d: &tempfile::TempDir) -> usize {
    fs::read_to_string(d.path().join("launches")).map(|s| s.lines().count()).unwrap_or(0)
}

#[tokio::test]
async fn full_local_slots_move_new_work_to_codex_cloud() {
    let (d, st, sink, p) = overflow_fixture();
    let t = queued_local(&st, &sink, &p, "Overflow", "edit_in_worktree").await;

    // Off by default: the worker keeps waiting for a local slot.
    assert!(!Settings::default().cloud_overflow);
    coordinator::start_queued(&st, &sink).await;
    let waiting = st.store.thread(&t.id).unwrap();
    assert_eq!((waiting.status.as_str(), waiting.cloud), ("queued", false));
    assert_eq!(launches(&d), 0);

    st.settings.write().unwrap().cloud_overflow = true;
    coordinator::start_queued(&st, &sink).await;
    wait_status(&st, &t.id, &["idle", "failed"]).await;
    let moved = st.store.thread(&t.id).unwrap();
    assert_eq!(moved.status, "idle", "{:?}", moved.error);
    assert!(moved.cloud && moved.backend == "codex" && moved.model.is_none());
    let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    assert_eq!(moved.account_id.as_deref(), Some(codex.id.as_str()));
    // Same worker, same branch: dependents and the coordinator keep following it.
    assert_eq!((moved.number, &moved.branch, &moved.base), (t.number, &t.branch, &t.base));
    assert!(moved.worktree_path.is_none());
    assert!(!Path::new(t.worktree_path.as_deref().unwrap()).exists(), "the untouched local worktree is removed");
    assert_eq!(launches(&d), 1);
    assert_eq!(moved.session_id.as_deref(), Some(fs::read_to_string(d.path().join("launches")).unwrap().trim()));
    let notes = st.store.items(&t.id, None).unwrap();
    assert!(notes.iter().any(|i| i.text.contains("moved this work to a Codex cloud task")));
    // Its durable queue entry follows the new runner.
    let entry = crate::optimization::admission::entry(&st.store, &p.id, &t.id).unwrap().unwrap();
    assert_eq!(entry.task.owner, codex.id);
    assert_eq!(entry.task.facts["provider"], "codex");
    stop_and_wait(&st, &t.id).await;
}

#[tokio::test]
async fn unsafe_work_and_full_accounts_stay_local() {
    let (d, st, sink, p) = overflow_fixture();
    let read_only = queued_local(&st, &sink, &p, "Read", "read_only").await;
    let started = queued_local(&st, &sink, &p, "Started", "edit_in_worktree").await;
    let wt = PathBuf::from(started.worktree_path.clone().unwrap());
    fs::write(wt.join("b.txt"), "local work").unwrap();
    git::git(&wt, &["add", "."]).unwrap();
    git::git(&wt, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "local"]).unwrap();
    // A model chosen for the work (set directly: the fixture has no model registry).
    let pinned = queued_local(&st, &sink, &p, "Pinned", "edit_in_worktree").await;
    st.store.conn().execute("UPDATE threads SET model='opus' WHERE id=?", [&pinned.id]).unwrap();
    st.settings.write().unwrap().cloud_overflow = true;
    coordinator::start_queued(&st, &sink).await;
    for t in [&read_only, &started, &pinned] {
        let saved = st.store.thread(&t.id).unwrap();
        assert_eq!((saved.status.as_str(), saved.cloud), ("queued", false), "{}: {:?}", t.title, saved.error);
        assert_eq!(saved.worktree_path, t.worktree_path);
    }
    assert!(wt.join("b.txt").exists());

    // A local base with commits GitHub doesn't have stays local too.
    let repo = PathBuf::from(p.repo_path.clone().unwrap());
    fs::write(repo.join("c.txt"), "unpushed").unwrap();
    git::git(&repo, &["add", "."]).unwrap();
    git::git(&repo, &["commit", "-qm", "unpushed base"]).unwrap();
    st.settings.write().unwrap().cloud_overflow = false;
    let unpushed = queued_local(&st, &sink, &p, "Unpushed", "edit_in_worktree").await;
    st.settings.write().unwrap().cloud_overflow = true;
    coordinator::start_queued(&st, &sink).await;
    let saved = st.store.thread(&unpushed.id).unwrap();
    assert_eq!((saved.status.as_str(), saved.cloud), ("queued", false));
    st.store.delete_thread(&unpushed.id).unwrap();
    git::git(&repo, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();

    // No account with room: the per-account cap counts cloud work already waiting.
    st.settings.write().unwrap().cloud_overflow_limit = 1;
    let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let other = st.store.insert_thread(&p.id, "Cloud", "task", "codex", &codex.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
    st.store.set_thread_status(&other.id, "working", None).unwrap();
    st.settings.write().unwrap().cloud_overflow = false;
    let fresh = queued_local(&st, &sink, &p, "Fresh", "edit_in_worktree").await;
    st.settings.write().unwrap().cloud_overflow = true;
    coordinator::start_queued(&st, &sink).await;
    let saved = st.store.thread(&fresh.id).unwrap();
    assert_eq!((saved.status.as_str(), saved.cloud), ("queued", false));
    assert_eq!(launches(&d), 0);

    // Room again, but Codex just refused a launch on the account: it waits out the cooldown
    // locally instead of being moved, refused again and requeued.
    st.store.set_thread_status(&other.id, "idle", None).unwrap();
    // The cooldown is ended by hand: a queue pass can outlast a real one on a busy machine.
    crate::projects::cloud_capacity::set_cooldown(&st, Some(600_000));
    crate::projects::cloud_capacity::refused(&st, &codex.id, 0);
    coordinator::start_queued(&st, &sink).await;
    let saved = st.store.thread(&fresh.id).unwrap();
    assert_eq!((saved.status.as_str(), saved.cloud), ("queued", false));
    assert_eq!(launches(&d), 0);

    // The cooldown is over: it moves.
    crate::projects::cloud_capacity::set_cooldown(&st, None);
    coordinator::start_queued(&st, &sink).await;
    wait_status(&st, &fresh.id, &["idle", "failed"]).await;
    let saved = st.store.thread(&fresh.id).unwrap();
    assert!(saved.cloud && saved.status == "idle", "{:?}", saved.error);
    stop_and_wait(&st, &fresh.id).await;
}

#[tokio::test]
async fn new_work_is_offered_to_the_cloud_as_soon_as_it_queues() {
    let (d, st, sink, p) = overflow_fixture();
    st.settings.write().unwrap().cloud_overflow = true;
    let t = start_thread(st.clone(), sink.clone(), new(&p, &st, BackendKind::Claude, "Soon")).await.unwrap();
    // No slot release or heartbeat: the pass started by the spawn moves and launches it.
    wait_status(&st, &t.id, &["idle", "failed"]).await;
    let saved = st.store.thread(&t.id).unwrap();
    assert!(saved.cloud && saved.status == "idle", "{:?}", saved.error);
    assert_eq!(launches(&d), 1);
    stop_and_wait(&st, &t.id).await;
}

#[test]
fn overflow_settings_default_off_and_keep_everything() {
    let s = Settings::default();
    assert!(!s.cloud_overflow);
    assert_eq!(s.cloud_overflow_limit, overflow::DEFAULT_LIMIT);
    // A settings file from before this feature keeps Everything exactly.
    let old: Settings = toml::from_str("auto_approve = \"all\"\nmax_workers = 4\n").unwrap();
    assert_eq!((old.auto_approve.as_str(), old.max_workers, old.cloud_overflow), ("all", 4, false));
    let mut bad = Settings::default();
    bad.cloud_overflow_limit = 0;
    assert!(bad.validate().is_err());
}

fn coordinator_grant(p: &Project) -> crate::mcp::Grant {
    crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: p.id.clone(), thread_id: "fixture".into() }
}

async fn spawn(st: &Arc<AppState>, p: &Project, args: serde_json::Value) -> (Thread, serde_json::Value) {
    let reply = crate::mcp::tools::call(st, &coordinator_grant(p), "spawn_worker", &args).await.unwrap();
    let row: serde_json::Value = serde_json::from_str(&reply).unwrap();
    (st.store.thread(row["id"].as_str().unwrap()).unwrap(), row)
}

/// Cloud first: the coordinator's ordinary work goes straight to a Codex cloud task, even with a
/// local slot free and Claude routed, and says so.
#[tokio::test]
async fn cloud_first_sends_ordinary_work_to_codex_cloud() {
    let (d, st, _sink, p) = overflow_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.cloud_first = true;
        s.max_workers = 8;
    }
    let (t, row) = spawn(&st, &p, json!({"title": "Fix login", "task": "Do the thing: make the login form accept plus addresses."})).await;
    assert_eq!(row["placement"], "cloud: cloud first", "{row}");
    assert!(t.cloud && t.backend == "codex", "{t:?}");
    assert!(t.worktree_path.is_none());
    wait_status(&st, &t.id, &["idle", "failed"]).await;
    let saved = st.store.thread(&t.id).unwrap();
    assert_eq!(saved.status, "idle", "{:?}", saved.error);
    assert_eq!(launches(&d), 1);
    assert!(st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.contains("Cloud first: runs as a Codex cloud task")));
    stop_and_wait(&st, &t.id).await;
}

/// Only work that truly needs this computer stays local (a GPU, desktop art software, the setting
/// turned off), and nothing launches in the cloud for it.
#[tokio::test]
async fn cloud_first_keeps_local_work_local() {
    let (d, st, _sink, p) = overflow_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.cloud_first = true;
        s.max_workers = 1;
    }
    for (args, why) in [
        (json!({"title": "Train", "task": "Benchmark the CUDA build."}), "local: it needs a GPU"),
        (json!({"title": "Terrain", "task": "Export the heightmap from Gaea."}), "local: it uses artwork"),
        // A GPU test the coordinator also asked to keep here.
        (json!({"title": "Shaders", "visual": false, "task": "Run the CUDA kernel tests.", "cloud": false, "device": "this"}), "local: it needs a GPU"),
    ] {
        let (t, row) = spawn(&st, &p, args.clone()).await;
        assert!(row["placement"].as_str().unwrap().starts_with(why), "{args}: {row}");
        assert!(!t.cloud, "{args}");
        if why != "local: requested" {
            assert!(st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.starts_with("Runs locally, not in the cloud")), "{args}");
        }
    }
    // Off: the old behavior, with no note.
    st.settings.write().unwrap().cloud_first = false;
    let (t, row) = spawn(&st, &p, json!({"title": "Off", "task": "Refactor the parser."})).await;
    assert_eq!(row["placement"], "local: cloud first is off");
    assert!(!t.cloud);
    assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.starts_with("Runs locally")));
    // With cloud first off, an explicit cloud=false is still honored.
    let (t, row) = spawn(&st, &p, json!({"title": "Plain", "task": "Refactor the parser.", "cloud": false})).await;
    assert_eq!(row["placement"], "local: requested");
    assert!(!t.cloud);
    assert_eq!(launches(&d), 0);
}

/// A coordinator can't keep a test or build on the user's computer by asking for it (T296: a
/// headless Godot test spawned with cloud=false, device "this", "on the affected computer"). It
/// runs in the cloud, and the reply tells the coordinator to ask the user instead.
#[tokio::test]
async fn cloud_first_overrules_a_coordinators_local_request_for_tests() {
    let (d, st, _sink, p) = overflow_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.cloud_first = true;
        s.max_workers = 8;
    }
    for args in [
        json!({"title": "launcher-build-18020-local-authentication", "task": "Do the thing. On the affected computer, run tools/release/test-launcher-auth-rejected.sh headless in Godot mono.", "cloud": false, "device": "this"}),
        json!({"title": "Tests here", "task": "Do the thing. Run the unit tests.", "device": "this"}),
        json!({"title": "Tests asked here", "task": "Do the thing. Run the unit tests on this computer.", "cloud": false}),
    ] {
        let (t, row) = spawn(&st, &p, args.clone()).await;
        let placement = row["placement"].as_str().unwrap();
        assert!(placement.starts_with("cloud: cloud first") && placement.contains("ask them to run it"), "{args}: {row}");
        assert!(t.cloud && t.worktree_path.is_none(), "{args}: {t:?}");
        assert_eq!(row["device"], "cloud");
        wait_status(&st, &t.id, &["idle", "failed"]).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "idle");
        stop_and_wait(&st, &t.id).await;
    }
    assert_eq!(launches(&d), 3);
}

/// Local is a last resort: a Claude or model choice, a local base GitHub doesn't have, a review,
/// and every Codex account being busy all still go to the cloud, and the placement says why.
#[tokio::test]
async fn cloud_first_sends_reviews_choices_unpushed_bases_and_full_accounts_to_the_cloud() {
    let (_d, st, _sink, p) = overflow_fixture();
    {
        let mut s = st.settings.write().unwrap();
        s.cloud_first = true;
        s.max_workers = 1;
    }
    let mut started = vec![];
    for (args, note) in [
        (json!({"title": "Claude", "task": "Refactor the parser.", "backend": "claude"}), "not the Claude account"),
        (json!({"title": "Assets", "task": "Regenerate the asset manifest on this machine and my laptop."}), ""),
    ] {
        let (t, row) = spawn(&st, &p, args.clone()).await;
        let placement = row["placement"].as_str().unwrap();
        assert!(placement.starts_with("cloud: cloud first") && placement.contains(note), "{args}: {row}");
        assert!(t.cloud && t.backend == "codex" && t.model.is_none(), "{args}: {t:?}");
        started.push(t);
    }
    // A local base with commits GitHub doesn't have: the cloud task starts from GitHub's base.
    let repo = PathBuf::from(p.repo_path.clone().unwrap());
    fs::write(repo.join("c.txt"), "unpushed").unwrap();
    git::git(&repo, &["add", "."]).unwrap();
    git::git(&repo, &["commit", "-qm", "unpushed base"]).unwrap();
    let (t, row) = spawn(&st, &p, json!({"title": "Unpushed", "task": "Refactor the parser."})).await;
    assert!(row["placement"].as_str().unwrap().contains("aren't pushed yet aren't included"), "{row}");
    assert!(t.cloud);
    started.push(t);
    git::git(&repo, &["update-ref", "refs/remotes/origin/main", "main"]).unwrap();
    // Every Codex account at its limit: it waits in the cloud queue instead of running here.
    st.settings.write().unwrap().cloud_overflow_limit = 1;
    let (t, row) = spawn(&st, &p, json!({"title": "Full", "task": "Refactor the parser."})).await;
    assert!(row["placement"].as_str().unwrap().contains("waits in the cloud queue"), "{row}");
    assert!(t.cloud);
    started.push(t);
    for t in started {
        stop_and_wait(&st, &t.id).await;
    }
}

/// Overflow leaves work that needs this computer where it is.
#[tokio::test]
async fn overflow_keeps_gpu_work_local() {
    let (d, st, sink, p) = overflow_fixture();
    let mut req = new(&p, &st, BackendKind::Claude, "Kernels");
    req.task = "Tune the CUDA kernels.".into();
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    assert_eq!(t.status, "queued");
    st.settings.write().unwrap().cloud_overflow = true;
    coordinator::start_queued(&st, &sink).await;
    let saved = st.store.thread(&t.id).unwrap();
    assert_eq!((saved.status.as_str(), saved.cloud), ("queued", false));
    assert_eq!(launches(&d), 0);
}

/// Graphical work in a project whose workers all run in the cloud (both project settings on). Claude
/// on the web can't do it, so it goes to Codex cloud and stays graphical, instead of being refused.
#[tokio::test]
async fn graphical_work_runs_on_codex_cloud_when_claude_workers_run_on_the_web() {
    let (d, st, _sink, p) = overflow_fixture();
    let mut config = project_input(&p);
    config.worker_tools.codex_cloud_env = "frozen".into();
    config.worker_tools.claude_cloud_default = true;
    config.worker_tools.cloud_default = true;
    let p = st.store.update_project(&p.id, &config).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.cloud_first = true;
        s.max_workers = 8;
    }
    for args in [
        json!({"title": "Reply times", "task": "Do the thing. Show the time on replies.", "visual": true, "user_words": [], "backend": "claude", "account": "Claude", "speed": "standard"}),
        json!({"title": "Menu", "task": "Do the thing. Restyle the menu.", "visual": true, "user_words": []}),
    ] {
        let (t, row) = spawn(&st, &p, args.clone()).await;
        let placement = row["placement"].as_str().unwrap();
        assert!(placement.starts_with("cloud: "), "{args}: {row}");
        assert_eq!(placement.contains("can't do graphical work"), args.get("backend").is_some(), "{args}: {row}");
        assert!(t.cloud && t.backend == "codex" && t.visual, "{args}: {t:?}");
        wait_status(&st, &t.id, &["idle", "failed"]).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "idle");
        stop_and_wait(&st, &t.id).await;
    }
    assert_eq!(launches(&d), 2);

    // Refused, with the reason and nothing started: an effort no cloud can honor (never dropped
    // here), an explicit Claude web request, routing facts no Codex model is verified for (the
    // fixture has none), and no Codex account at all. Never a fallback to this computer.
    let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: p.id.clone(), thread_id: "fixture".into() };
    let before = st.store.threads(Some(&p.id)).unwrap().len();
    let refused = |args: serde_json::Value| {
        let (st, grant) = (st.clone(), grant.clone());
        async move { crate::mcp::tools::call(&st, &grant, "spawn_worker", &args).await.unwrap_err().to_string() }
    };
    let base = |extra: serde_json::Value| {
        let mut v = json!({"title": "No", "task": "Restyle the menu.", "visual": true, "user_words": [], "backend": "claude"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    // Asking for this computer doesn't get around it.
    for extra in [json!({"effort": "medium"}), json!({"effort": "medium", "cloud": false})] {
        let e = refused(base(extra)).await;
        assert!(e.contains("can't honor the effort"), "{e}");
    }
    // Work that needs this computer still runs here.
    let (t, row) = spawn(&st, &p, base(json!({"title": "Hero", "task": "Do the thing. Sculpt it in Blender."}))).await;
    assert!(row["placement"].as_str().unwrap().starts_with("local: it uses artwork"), "{row}");
    assert!(!t.cloud && t.visual && t.backend == "claude", "{t:?}");
    let before = before + 1;
    let e = refused(base(json!({"backend": "codex", "effort": "medium"}))).await;
    assert!(e.contains("only if the user accepts"), "{e}");
    let e = refused(base(json!({"cloud": true}))).await;
    assert!(e.contains("can't do graphical work"), "{e}");
    let e = refused(base(json!({"risk": "routine"}))).await;
    assert!(e.contains("can't run on Codex cloud either"), "{e}");
    for a in st.store.accounts().unwrap().into_iter().filter(|a| a.kind == BackendKind::Codex) {
        st.store.remove_account(&a.id).unwrap();
    }
    for extra in [json!({}), json!({"cloud": false})] {
        let e = refused(base(extra)).await;
        assert!(e.contains("can't run on Codex cloud either"), "{e}");
    }
    assert_eq!(st.store.threads(Some(&p.id)).unwrap().len(), before);
    assert_eq!(launches(&d), 2);
}
