//! Resilient Codex cloud launches: a per-account cap and cooldown, a refused launch put back in the
//! cloud queue as the same worker (never moved to this computer), a correction's routing fallback,
//! and finished cloud work that can't push brought to GitHub from the patch in its reply.
use super::*;
use crate::store::{now_ms, CloudMonitor};
use std::fs;

async fn until(what: &str, condition: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn enable_handoffs(st: &AppState, id: &str) {
    st.settings.write().unwrap().autonomous_handoffs = true;
    autopilot::sync_enabled(st);
    std::thread::sleep(Duration::from_millis(2));
    st.store.conn().execute("UPDATE threads SET started_at=?2 WHERE id=?1", rusqlite::params![id, now_ms()]).unwrap();
}

/// A new Codex cloud worker on `project`, ready for its create launch.
fn new_cloud_worker(st: &AppState, project: &Project, branch: &str) -> (Thread, Account) {
    let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let th = st.store.insert_thread(&project.id, "Cloud fix", "Fix it", "codex", &codex.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
    st.store.reserve_branch(&th.id, project, branch, "main").unwrap();
    st.store.set_thread_cloud(&th.id, None, branch, "main").unwrap();
    st.store.set_thread_started(&th.id).unwrap();
    (st.store.thread(&th.id).unwrap(), codex)
}

/// A new cloud worker waiting in the queue for its launch, as start_cloud_thread leaves it.
fn queued_cloud_worker(st: &AppState, project: &Project, branch: &str) -> (Thread, Account) {
    let (th, codex) = new_cloud_worker(st, project, branch);
    st.store.conn().execute("UPDATE threads SET status='queued' WHERE id=?1", [&th.id]).unwrap();
    (st.store.thread(&th.id).unwrap(), codex)
}

fn texts(st: &AppState, id: &str) -> Vec<String> {
    st.store.items(id, None).unwrap().into_iter().map(|i| i.text).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker() {
    let (d, st, sink, proj) = web_fixture();
    let (th, codex) = new_cloud_worker(&st, &proj, "codex/dm-1-cloud-fix");
    // Enrolled in the durable queue, as every queued cloud start is.
    st.store.conn().execute("UPDATE threads SET status='queued' WHERE id=?1", [&th.id]).unwrap();
    assert!(queue::stage(&st, &sink, &st.store.thread(&th.id).unwrap()).unwrap());
    st.store.conn().execute("UPDATE threads SET status='starting' WHERE id=?1", [&th.id]).unwrap();
    let launcher = d.path().join("launcher");
    fake_launcher(&launcher);
    // On a busy machine the usual test cooldown can end, and the worker launch again, between two checks.
    cloud_capacity::set_cooldown(&st, Some(600_000));
    let launch = worker::CloudLaunch { program: fake("fake_codex_cloud.sh").into(), account: codex.clone(), cwd: launcher.clone(), env: None, model: None };
    worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), th.generation, launch, Some("refused-always: build the thing".into()), true).await.unwrap();
    until("the launch to fail", || st.store.thread(&th.id).unwrap().status == "failed").await;
    // It leaves the registry just after that, and until then a queue pass skips it.
    until("the failed launch to be cleaned up", || st.workers.try_lock().is_ok_and(|w| !w.contains_key(&th.id))).await;
    // A real launch leaves its queue entry running.
    st.store.conn().execute("UPDATE optimization_work_queue SET phase='running', generation=1, starts=1 WHERE id=?1", [&th.id]).unwrap();
    let failed = st.store.thread(&th.id).unwrap();
    let error = failed.error.clone().unwrap();
    assert!(error.starts_with(cloud_capacity::REFUSED), "{error}");
    assert!(error.contains("Codex reported a capacity or rate limit (limit 30)"), "the stated limit is kept, in fixed words: {error}");
    assert!(!error.contains("too many concurrent"), "nothing the CLI printed is quoted: {error}");
    assert!(!error.contains("fixture-secret"), "stderr is scrubbed: {error}");
    assert_eq!(fs::read_to_string(launcher.join("calls")).unwrap().lines().count(), 1);
    assert!(cloud_rescue::stranded(&failed));

    // While the account cools down, other new cloud tasks on it wait in the queue.
    let (other, _) = queued_cloud_worker(&st, &proj, "codex/dm-2-other");
    assert!(cloud_capacity::hold(&st, &other).is_some_and(|r| r.contains("waiting")), "{:?}", cloud_capacity::hold(&st, &other));
    assert!(!queue::eligible(&st, &other));

    // The queue's next pass puts it back in the cloud queue as a fresh, unsent launch of the same
    // worker. Nothing moves to this computer.
    queue::recheck(&st, &sink).await;
    let requeued = st.store.thread(&th.id).unwrap();
    assert!(requeued.cloud && requeued.worktree_path.is_none(), "{requeued:?}");
    assert_eq!((requeued.status.as_str(), requeued.generation, requeued.error.as_deref()), ("queued", 0, None));
    assert_eq!(requeued.branch.as_deref(), Some("codex/dm-1-cloud-fix"));
    assert!(texts(&st, &th.id).iter().any(|t| t.contains("back in the cloud queue as the same worker")));
    assert!(!st.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?1)", [&th.id], |r| r.get::<_, bool>(0)).unwrap());
    let phase: String = st.store.conn().query_row("SELECT phase FROM optimization_work_queue WHERE id=?1", [&th.id], |r| r.get(0)).unwrap();
    assert_eq!(phase, "queued", "its queue entry is back in the queue too");
    // Once the cooldown has passed, an ordinary queue pass launches it again in the cloud.
    cloud_capacity::set_cooldown(&st, None);
    assert_eq!(cloud_capacity::hold(&st, &requeued), None);
    queue::recheck(&st, &sink).await;
    until("the queue to start it again", || st.store.thread(&th.id).unwrap().status == "failed").await;
    let relaunched = st.store.thread(&th.id).unwrap();
    assert!(relaunched.cloud, "{relaunched:?}");
    // The ordinary queue start ran again: it posts the launch request (the first launch, started
    // directly, did not) and then stops at preparing the launcher, since this fixture has no GitHub.
    let requests = texts(&st, &th.id).into_iter().filter(|t| t.starts_with("Requesting a codex cloud task")).count();
    assert_eq!(requests, 1, "{:?}", texts(&st, &th.id));
    assert!(relaunched.error.as_deref().is_some_and(|e| e.starts_with("Cloud launch failed")), "{:?}", relaunched.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_exit_without_a_capacity_error_is_never_relaunched() {
    let (d, st, sink, proj) = web_fixture();
    let (th, codex) = new_cloud_worker(&st, &proj, "codex/dm-1-cloud-fix");
    let launcher = d.path().join("launcher");
    fake_launcher(&launcher);
    let launch = worker::CloudLaunch { program: fake("fake_codex_cloud.sh").into(), account: codex.clone(), cwd: launcher.clone(), env: None, model: None };
    // `transport*`: nothing on stdout, an unrelated error on stderr. It may exist in Codex.
    worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), th.generation, launch, Some("transport: build".into()), true).await.unwrap();
    until("the launch to fail", || st.store.thread(&th.id).unwrap().status == "failed").await;
    let failed = st.store.thread(&th.id).unwrap();
    assert!(failed.error.as_deref().unwrap().starts_with("No cloud task ID received"), "{:?}", failed.error);
    assert!(!failed.error.as_deref().unwrap().contains("secret-detail"), "only diagnostic lines are shown: {:?}", failed.error);
    assert!(!cloud_rescue::stranded(&failed));
    let (other, _) = queued_cloud_worker(&st, &proj, "codex/dm-2-other");
    assert_eq!(cloud_capacity::hold(&st, &other), None, "no cooldown for a non-capacity failure");
    queue::recheck(&st, &sink).await;
    assert_eq!(st.store.thread(&th.id).unwrap().status, "failed", "never relaunched by itself");
}

#[tokio::test]
async fn the_cap_holds_new_cloud_tasks_and_a_refusal_lowers_it_for_a_while() {
    let (_d, st, _sink, _ev, proj) = setup(false);
    let mut input = project_input(&proj);
    input.github_repo = Some("org/demo".into());
    let proj = update_project(&st, &proj.id, input).unwrap();
    st.settings.write().unwrap().cloud_task_limit = 3;
    let mut running = vec![];
    for n in 0..3 {
        let (t, _) = new_cloud_worker(&st, &proj, &format!("codex/run-{n}"));
        st.store.conn().execute("UPDATE threads SET status='working', generation=1, session_id=?2 WHERE id=?1", rusqlite::params![t.id, format!("cloud-thread-{n}")]).unwrap();
        running.push(t);
    }
    let (next, codex) = queued_cloud_worker(&st, &proj, "codex/next");
    assert_eq!(cloud_capacity::running(&st, &codex.id), 3);
    let reason = cloud_capacity::hold(&st, &next).unwrap();
    assert!(reason.contains("limit 3"), "{reason}");
    assert!(!queue::eligible(&st, &next));
    // Follow-ups to tasks Codex already created are never held by the cap.
    assert_eq!(cloud_capacity::hold(&st, &st.store.thread(&running[0].id).unwrap()), None);

    // One finishes its turn: room for one more.
    st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&running[0].id]).unwrap();
    assert_eq!(cloud_capacity::hold(&st, &next), None);

    // Codex refused one while two others ran: the account cools down, then stays under two.
    let wait = cloud_capacity::refused(&st, &codex.id, 2);
    assert_eq!(wait, cloud_capacity::backoff(1));
    assert!(cloud_capacity::hold(&st, &next).unwrap().contains("waiting"));
    assert_eq!(cloud_capacity::refused(&st, &codex.id, 2), cloud_capacity::backoff(1), "one burst is one strike");
    std::thread::sleep(Duration::from_millis(cloud_capacity::backoff(1) as u64 + 5));
    assert_eq!(cloud_capacity::refused(&st, &codex.id, 2), cloud_capacity::backoff(2), "the next cooldown doubles");
    std::thread::sleep(Duration::from_millis(cloud_capacity::backoff(2) as u64 + 5));
    assert_eq!(cloud_capacity::limit(&st, &codex.id), 2);
    assert!(cloud_capacity::hold(&st, &next).unwrap().contains("limit 2"));
    // An accepted launch ends the cooldown; the learned limit rises with what runs.
    st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&running[0].id]).unwrap();
    cloud_capacity::accepted(&st, &codex.id);
    assert_eq!(cloud_capacity::limit(&st, &codex.id), 3);
}

#[tokio::test]
async fn a_blocked_correction_falls_back_to_the_accounts_defaults_unless_critical() {
    let (_d, st, _sink, _ev, proj) = setup(true);
    let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let t = st.store.insert_thread(&proj.id, "Work", "task", "codex", &codex.id, None, "edit_in_worktree", "user", "worker", false).unwrap();
    let body = json!({"task_kind":"implementation","complexity":"high","risk":"low"});
    st.store.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?1,?2)", rusqlite::params![t.id, body.to_string()]).unwrap();
    let route = || crate::orchestration::launch(&st.store, &st.settings(), &codex, Some(&proj.id), Some(&t.id), None, None);
    let blocked = route().unwrap_err().to_string();
    assert!(blocked.contains("Routing blocked"), "{blocked}");
    autopilot::correction_route(&st, &t).unwrap();
    assert_eq!(crate::orchestration::dispatch::facts(&st.store, &t.id).unwrap()["routing_fallback"], true);
    route().unwrap();

    // Critical work keeps its routing: the correction escalates instead.
    let c = st.store.insert_thread(&proj.id, "Critical", "task", "codex", &codex.id, None, "edit_in_worktree", "user", "worker", false).unwrap();
    let body = json!({"task_kind":"implementation","complexity":"high","risk":"critical"});
    st.store.conn().execute("INSERT INTO orchestration_tasks(id,body) VALUES(?1,?2)", rusqlite::params![c.id, body.to_string()]).unwrap();
    assert!(crate::orchestration::dispatch::critical(&st.store, &c).unwrap());
    assert!(autopilot::correction_route(&st, &c).is_err());
    assert!(crate::orchestration::dispatch::facts(&st.store, &c.id).unwrap()["routing_fallback"].is_null());
}

fn completed_turn(st: &AppState, t: &Thread) {
    let monitor = CloudMonitor { state: "completed".into(), since: now_ms(), last_event: Some(now_ms()), ..Default::default() };
    st.store.conn().execute("UPDATE threads SET status='idle', cloud_monitor=?2 WHERE id=?1",
        rusqlite::params![t.id, serde_json::to_string(&monitor).unwrap()]).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_cloud_work_that_cant_push_reaches_github_from_its_patch() {
    let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    let root = d.path();
    let repo = root.join("repo");
    let origin = root.join("origin.git");
    git::git(root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]).unwrap();
    // origin is the project's GitHub repository, served here by a bare repository.
    git::git(&repo, &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
    git::git(&repo, &["config", &format!("url.{}.insteadOf", origin.display()), "https://github.com/org/demo.git"]).unwrap();
    git::git(&repo, &["push", "-q", "origin", "main"]).unwrap();
    // The cloud task's own checkout, which can't push.
    let work = root.join("cloud");
    git::git(root, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]).unwrap();
    fs::write(work.join("feature.txt"), "done\n").unwrap();
    git::git(&work, &["add", "."]).unwrap();
    git::git(&work, &["-c", "user.name=W", "-c", "user.email=w@example.invalid", "commit", "-qm", "Add feature"]).unwrap();
    let patch = git::git(&work, &["format-patch", "--stdout", "origin/main..HEAD"]).unwrap();
    enable_handoffs(&st, &t.id);

    // The turn finished without a branch on GitHub and without a patch: ask once.
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    let asks: Vec<_> = st.store.items(&t.id, None).unwrap().into_iter().filter(|i| i.text.contains("isn't on GitHub")).collect();
    assert_eq!(asks.len(), 1, "{:?}", texts(&st, &t.id));
    assert!(asks[0].text.contains("git push origin codex/work") && asks[0].text.contains(cloud_rescue::PATCH_BEGIN));
    st.workers.lock().await.remove(&t.id);

    // Its reply carries the patch. With "Ask before changing GitHub" on, Council doesn't push it
    // and says so once.
    st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE id=?1", [&asks[0].id]).unwrap();
    st.store.add_item(&t.id, "assistant", "Codex", &format!("I can't push from here.\n{}\n{patch}{}\n", cloud_rescue::PATCH_BEGIN, cloud_rescue::PATCH_END), None, None, None).unwrap();
    st.settings.write().unwrap().github_confirm_writes = true;
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    autopilot::advance(&st, &sink, &t.id).await;
    assert!(git::git(&origin, &["rev-parse", "--verify", "-q", "refs/heads/codex/work"]).is_err(), "nothing pushed while Council asks first");
    let waiting = texts(&st, &t.id).iter().filter(|x| x.contains("Ask before changing GitHub")).count();
    assert_eq!(waiting, 1, "{:?}", texts(&st, &t.id));
    assert!(!texts(&st, &t.id).iter().any(|x| x.contains("couldn't apply the patch")));

    // With the setting off, Council applies it here and pushes the branch.
    st.settings.write().unwrap().github_confirm_writes = false;
    autopilot::advance(&st, &sink, &t.id).await;
    let pushed = git::git(&origin, &["rev-parse", "refs/heads/codex/work"]).unwrap().trim().to_string();
    assert_eq!(git::git(&origin, &["show", &format!("{pushed}:feature.txt")]).unwrap(), "done\n");
    assert_eq!(git::git(&origin, &["log", "-1", "--format=%s", &pushed]).unwrap().trim(), "Add feature");
    assert!(texts(&st, &t.id).iter().any(|x| x.contains("applied the patch") && x.contains(&pushed[..8])));
    assert!(!root.join("data").join("cloud-patches").join(&t.id).exists());
    // The same patch is never applied twice.
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(git::git(&origin, &["rev-parse", "refs/heads/codex/work"]).unwrap().trim(), pushed);
}

/// A worker that stopped to ask about its design was told to commit and push at once, before anyone
/// could answer, and then reported as work that never reached GitHub.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_worker_that_asks_first_is_not_told_to_push() {
    let (_d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
    enable_handoffs(&st, &t.id);
    delivery::enrol(&st.store, &t, &json!({"enrol": true})).unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
    let told = || texts(&st, &t.id).iter().filter(|x| x.contains("isn't on GitHub") || x.contains("never reached GitHub")).count();

    st.store.add_item(&t.id, "assistant", "Codex", "1. A title\n2. Five lines\n\n**Should it be for users or for developers?**", None, None, None).unwrap();
    completed_turn(&st, &t);
    for _ in 0..3 { autopilot::advance(&st, &sink, &t.id).await; }
    assert_eq!(told(), 0, "{:?}", texts(&st, &t.id));

    // Once it says that it is finished, or just stops, its branch is still asked for.
    st.store.add_item(&t.id, "assistant", "Codex", "Why not push?\nCOUNCIL_READY: 1111111111111111111111111111111111111111", None, None, None).unwrap();
    completed_turn(&st, &t);
    autopilot::advance(&st, &sink, &t.id).await;
    assert_eq!(told(), 1, "{:?}", texts(&st, &t.id));
}

/// Every start used to wait for a cloud launch's download from GitHub, and a second cloud launch
/// kept its coordinator waiting too.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_cloud_launch_holds_up_no_other_start() {
    let (d, st, sink, proj) = web_fixture();
    fs::write(d.path().join("pause"), "repo clone").unwrap();
    let start = |title: &str, cloud: bool| {
        let mut req = new(&proj, &st, BackendKind::Claude, title);
        req.cloud = cloud;
        start_thread(st.clone(), sink.clone(), req)
    };
    let slow = tokio::spawn(start("slow", true));
    until("the download to start", || d.path().join("waiting").exists()).await;
    let soon = Duration::from_secs(5);
    let second = tokio::time::timeout(soon, start("second", true)).await.expect("queued at once").unwrap();
    assert_eq!(second.status, "queued");
    drop(tokio::time::timeout(soon, st.queue_lock.lock()).await.expect("the queue is free"));
    tokio::time::timeout(soon, queue::recheck(&st, &sink)).await.expect("a pass goes by the launch");
    assert_eq!(st.store.thread(&second.id).unwrap().status, "queued", "one cloud launch at a time");
    assert!(!slow.is_finished());
    fs::write(d.path().join("release"), "").unwrap();
    assert_eq!(slow.await.unwrap().unwrap().status, "cloud_pending");
    until("the second launch", || st.store.thread(&second.id).unwrap().status == "cloud_pending").await;
    assert_eq!(fs::read_to_string(d.path().join("launches")).unwrap().lines().count(), 2);
}

/// GitHub being away for a few minutes used to fail every cloud launch of that time for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_launch_that_github_held_up_starts_again_by_itself() {
    let (d, st, sink, proj) = web_fixture();
    // The launch tries the download twice each time: two launches fail, the third goes through.
    fs::write(d.path().join("slow-clones"), "4").unwrap();
    let mut req = new(&proj, &st, BackendKind::Claude, "later");
    req.cloud = true;
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    until("the launch to go through", || st.store.thread(&t.id).unwrap().status == "cloud_pending").await;
    let waits = texts(&st, &t.id).iter().filter(|x| x.contains("failed before anything was sent")).count();
    assert_eq!(waits, 2, "{:?}", texts(&st, &t.id));
    assert_eq!(fs::read_to_string(d.path().join("launches")).unwrap().lines().count(), 1, "one session");
    assert!(st.cloud_waits.lock().unwrap().is_empty());

    // It gives up in the end, and says so.
    fs::write(d.path().join("slow-clones"), "1000").unwrap();
    st.cloud_waits.lock().unwrap().clear();
    let mut req = new(&proj, &st, BackendKind::Claude, "never");
    req.cloud = true;
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    st.cloud_waits.lock().unwrap().insert(t.id.clone(), (12, 0));
    until("the launch to be given up", || st.store.thread(&t.id).unwrap().status == "failed").await;
    let error = st.store.thread(&t.id).unwrap().error.unwrap();
    assert!(error.contains("took too long"), "{error}");
    assert_eq!(fs::read_to_string(d.path().join("launches")).unwrap().lines().count(), 1);
}

/// A fixture whose repository GitHub calls large, with files below its top folder.
fn large_repository() -> (tempfile::TempDir, Arc<AppState>, Sink, Project) {
    let (d, st, sink, proj) = web_fixture();
    let repo = d.path().join("repo");
    for (file, text) in [("CLAUDE.md", "rules"), ("art/world.bin", "large"), ("src/game/main.rs", "fn main() {}")] {
        fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
        fs::write(repo.join(file), text).unwrap();
        git::git(&repo, &["add", file]).unwrap();
    }
    git::git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "files"]).unwrap();
    fs::write(d.path().join("size"), "2500000").unwrap();
    (d, st, sink, proj)
}

async fn launch_web(st: &Arc<AppState>, sink: &Sink, proj: &Project, title: &str) -> anyhow::Result<Thread> {
    let mut req = new(proj, st, BackendKind::Claude, title);
    req.cloud = true;
    start_thread(st.clone(), sink.clone(), req).await
}

/// "light" or "whole" for each checkout that Claude was asked from.
fn asked(d: &tempfile::TempDir) -> Vec<String> {
    fs::read_to_string(d.path().join("checkouts-asked")).unwrap().lines().map(String::from).collect()
}

fn sessions(d: &tempfile::TempDir) -> usize {
    fs::read_to_string(d.path().join("launches")).map_or(0, |s| s.lines().count())
}

/// Every launch used to download all of a large repository, 5.7 GB for one game, and delete it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_from_a_large_repository_leaves_its_files_on_github() {
    let (d, st, sink, proj) = large_repository();
    let repo = d.path().join("repo");
    let all: Vec<String> = git::git(&repo, &["ls-files"]).unwrap().lines().map(String::from).collect();
    let head = git::git(&repo, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
    let checkout = || -> (Vec<String>, u64) {
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(d.path().join("checkout")).unwrap()).unwrap();
        (serde_json::from_value(v["files"].clone()).unwrap(), v["missing"].as_u64().unwrap())
    };
    let t = launch_web(&st, &sink, &proj, "large").await.unwrap();
    assert_eq!(t.status, "cloud_pending", "{:?}", t.error);
    let top: Vec<String> = all.iter().filter(|f| !f.contains('/')).cloned().collect();
    assert!(top.contains(&"CLAUDE.md".into()));
    assert_eq!(checkout(), (top, 2), "art and src stay on GitHub");
    assert_eq!(st.store.thread(&t.id).unwrap().cloud_env.unwrap(), format!("org/demo@{head}"));

    // Where Claude can't clone by itself, it uploads the checkout, so a small one is whole.
    fs::remove_file(d.path().join("size")).unwrap();
    launch_web(&st, &sink, &proj, "small").await.unwrap();
    assert_eq!(checkout(), (all, 0));
    assert_eq!(asked(&d), ["light", "whole"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_light_checkout_is_replaced_by_a_whole_one_in_the_same_launch() {
    let (d, st, sink, proj) = large_repository();
    // The terminal moves the cursor in place of the spaces.
    fs::write(d.path().join("refuse-light"), "Error:Notuploadingthisworkingtree:trackedfilesaremissing\n").unwrap();
    let t = launch_web(&st, &sink, &proj, "refused").await.unwrap();
    assert_eq!(t.status, "cloud_pending", "{:?}", t.error);
    assert!(t.session_id.is_some() && t.cloud_env.is_some());
    assert_eq!((asked(&d), sessions(&d)), (vec!["light".to_string(), "whole".into()], 1));
    assert_eq!(texts(&st, &t.id).iter().filter(|x| x.contains("asks once more")).count(), 1);
    // The next one doesn't try the light one again, until a day has passed.
    launch_web(&st, &sink, &proj, "next").await.unwrap();
    assert_eq!(asked(&d)[2..], ["whole"]);
    fs::remove_file(d.path().join("refuse-light")).unwrap();
    st.store.set_whole_checkout("Org/Demo", now_ms() - 1).unwrap();
    launch_web(&st, &sink, &proj, "later").await.unwrap();
    assert_eq!(asked(&d)[3..], ["light"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launch_that_ends_without_a_reason_is_not_repeated_but_the_next_is_whole() {
    let (d, st, sink, proj) = large_repository();
    fs::write(d.path().join("refuse-light"), "").unwrap();
    assert!(launch_web(&st, &sink, &proj, "silent").await.is_err());
    assert_eq!((asked(&d), sessions(&d)), (vec!["light".to_string()], 0), "a session may exist");
    let t = launch_web(&st, &sink, &proj, "next").await.unwrap();
    assert_eq!(t.status, "cloud_pending", "{:?}", t.error);
    assert_eq!((asked(&d)[1..].to_vec(), sessions(&d)), (vec!["whole".to_string()], 1));
}

/// A session that Council doesn't know of would work on the same branch as the second one.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_is_repeated_only_when_claude_surely_made_no_session() {
    let (d, st, sink, proj) = large_repository();
    fs::write(d.path().join("made-anyway"), "").unwrap();
    let refusal = "Not uploading this working tree: tracked files are missing\n";
    let long = format!("{}\n{refusal}View: https://claude.ai/code/session_12345678?odd query\n", "x".repeat(600));
    for (said, exit) in [
        ("Uploading bundle…\nError: connection reset by peer\n", 1),
        ("Bundle uploaded.\nError: Request timed out\n", 1),
        ("The working tree has 3 files\n", 0),
        (refusal, 0),
        (&format!("{refusal}Error:Requesttimedout\n"), 1),
        (&format!("Created cloud session: Task\n{refusal}"), 1),
        (&long, 1),
    ] {
        st.store.set_whole_checkout("org/demo", 0).unwrap();
        fs::write(d.path().join("refuse-light"), said).unwrap();
        fs::write(d.path().join("refuse-exit"), exit.to_string()).unwrap();
        let (before, made) = (asked_count(&d), sessions(&d));
        assert!(launch_web(&st, &sink, &proj, "x").await.is_err());
        assert_eq!((asked(&d)[before..].to_vec(), sessions(&d) - made), (vec!["light".to_string()], 1), "{said}");
        assert!(st.store.whole_checkout("org/demo").unwrap(), "{said}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_account_or_a_lost_connection_says_nothing_about_the_checkout() {
    let (d, st, sink, proj) = large_repository();
    for said in ["Error:Cloudsessioncreatefailed:Requestfailedwithstatuscode403\n", "Error: connection reset\n"] {
        fs::write(d.path().join("refuse-light"), said).unwrap();
        let before = asked_count(&d);
        assert!(launch_web(&st, &sink, &proj, "x").await.is_err());
        assert_eq!(asked(&d)[before..], ["light"], "{said}");
        assert!(!st.store.whole_checkout("org/demo").unwrap(), "{said}");
        // Or the account isn't asked again for an hour.
        st.store.conn().execute("DELETE FROM web_refusals", []).unwrap();
    }
}

/// The second request of one launch, with the whole checkout, can meet a refused account. That counts
/// once, and not at all when Claude had named a session.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_counts_once_and_only_without_a_session() {
    let (d, st, sink, proj) = large_repository();
    let strikes = || st.store.conn().query_row("SELECT coalesce(sum(strikes),0) FROM web_refusals", [], |r| r.get::<_, i64>(0)).unwrap();
    let refused = "Error:Cloudsessioncreatefailed:Requestfailedwithstatuscode403\n";
    fs::write(d.path().join("refuse-light"), format!("View: https://claude.ai/code/session_12345678\n{refused}")).unwrap();
    assert!(launch_web(&st, &sink, &proj, "named").await.is_err());
    assert_eq!((asked(&d), strikes()), (vec!["light".to_string()], 0));

    fs::write(d.path().join("refuse-light"), "Not uploading this working tree: tracked files are missing\n").unwrap();
    fs::write(d.path().join("refuse-accounts"), "default").unwrap();
    assert!(launch_web(&st, &sink, &proj, "refused").await.is_err());
    assert_eq!((asked(&d)[1..].to_vec(), strikes()), (vec!["light".to_string(), "whole".to_string()], 1));
    assert!(launch_web(&st, &sink, &proj, "held").await.is_err());
    assert_eq!((asked_count(&d), strikes()), (3, 1), "a refused account was asked again");
}

fn asked_count(d: &tempfile::TempDir) -> usize {
    fs::read_to_string(d.path().join("checkouts-asked")).map_or(0, |s| s.lines().count())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_light_download_that_fails_is_made_whole() {
    let (d, st, sink, proj) = large_repository();
    fs::write(d.path().join("no-filter"), "").unwrap();
    let t = launch_web(&st, &sink, &proj, "old git").await.unwrap();
    assert_eq!(t.status, "cloud_pending", "{:?}", t.error);
    assert_eq!(asked(&d), ["whole"]);
}

/// A merge to main during the download used to fail the launch for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_during_the_download_does_not_fail_a_cloud_launch() {
    let (d, st, sink, proj) = web_fixture();
    let start = |title: &str| {
        let mut req = new(&proj, &st, BackendKind::Claude, title);
        req.cloud = true;
        start_thread(st.clone(), sink.clone(), req)
    };
    let waits = |id: &str| texts(&st, id).iter().filter(|x| x.contains("kept moving on GitHub")).count();
    let head = || git::git(&d.path().join("repo"), &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
    let launches = || fs::read_to_string(d.path().join("launches")).unwrap().lines().count();

    // One merge: the download is made again within the same launch, and pins the new commit.
    let before = head();
    fs::write(d.path().join("main-moves"), "1").unwrap();
    let t = start("one merge").await.unwrap();
    assert_eq!(t.status, "cloud_pending", "{:?}", t.error);
    assert_ne!(head(), before, "main moved");
    assert_eq!(st.store.thread(&t.id).unwrap().cloud_env.unwrap(), format!("org/demo@{}", head()));
    assert_eq!((waits(&t.id), launches()), (0, 1));

    // Merges during every download of the first try: it waits in the queue and starts by itself.
    fs::write(d.path().join("main-moves"), "2").unwrap();
    let t = start("many merges").await.unwrap();
    until("the launch to go through", || st.store.thread(&t.id).unwrap().status == "cloud_pending").await;
    assert_eq!(st.store.thread(&t.id).unwrap().cloud_env.unwrap(), format!("org/demo@{}", head()));
    assert_eq!((waits(&t.id), launches()), (1, 2), "{:?}", texts(&st, &t.id));
}

/// The connection being away for longer than all its tries is no reason to give a launch up.
#[tokio::test(flavor = "multi_thread")]
async fn a_cloud_launch_waits_out_a_lost_connection_and_starts_when_it_is_back() {
    let (d, st, sink, proj) = web_fixture();
    net::seen(&st, &sink, true).await;
    net::seen(&st, &sink, false).await;
    fs::write(d.path().join("slow-clones"), "1000").unwrap();
    let mut req = new(&proj, &st, BackendKind::Claude, "later");
    req.cloud = true;
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    st.cloud_waits.lock().unwrap().insert(t.id.clone(), (12, 0));
    until("a try after its last one", || st.cloud_waits.lock().unwrap().get(&t.id).is_some_and(|(n, at)| *n == 12 && *at > 0)).await;
    assert_ne!(st.store.thread(&t.id).unwrap().status, "failed");
    // Its next try would be due much later.
    fs::write(d.path().join("slow-clones"), "0").unwrap();
    st.cloud_waits.lock().unwrap().insert(t.id.clone(), (12, i64::MAX));
    net::seen(&st, &sink, true).await;
    until("the launch to go through", || st.store.thread(&t.id).unwrap().status == "cloud_pending").await;
    assert_eq!(fs::read_to_string(d.path().join("launches")).unwrap().lines().count(), 1, "one session");
}

/// Each return of the connection starts an extra try at once. Those don't use up the launch's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_comes_and_goes_does_not_use_up_a_cloud_launch() {
    let (d, st, sink, proj) = web_fixture();
    fs::write(d.path().join("slow-clones"), "1000").unwrap();
    let mut req = new(&proj, &st, BackendKind::Claude, "later");
    req.cloud = true;
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    let tries = || texts(&st, &t.id).iter().filter(|x| x.contains("failed before anything was sent")).count();
    for n in 1..=14 {
        until("the next try", || tries() >= n).await;
        // Its own next try would be due much later.
        if let Some(w) = st.cloud_waits.lock().unwrap().get_mut(&t.id) {
            w.1 = i64::MAX;
        }
        net::seen(&st, &sink, false).await;
        net::seen(&st, &sink, true).await;
    }
    assert_ne!(st.store.thread(&t.id).unwrap().status, "failed");
}

/// Codex refused a task for the last time: whoever waits for its work is told.
#[tokio::test]
async fn a_cloud_task_given_up_after_refusals_is_reported_to_the_coordinator() {
    let (_d, st, sink, proj) = web_fixture();
    let (th, _) = new_cloud_worker(&st, &proj, "codex/dm-1-cloud-fix");
    let seat = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
    st.store.insert_thread(&proj.id, "Coordinator", "coordinate", "claude", &seat.id, None, "read_only", "user", "coordinator", false).unwrap();
    st.store.set_thread_status(&th.id, "failed", Some(cloud_capacity::REFUSED)).unwrap();
    for _ in 0..cloud_rescue::MAX_REFUSALS {
        st.store.add_item(&th.id, "error", "Council", cloud_capacity::REFUSED, None, None, None).unwrap();
    }
    for _ in 0..2 {
        cloud_rescue::requeue_refused(&st, &sink).await;
    }
    let notes = st.pending_notes.lock().unwrap();
    let told = notes.values().flatten().filter(|n| format!("{n:?}").contains("Codex kept refusing")).count();
    assert_eq!(told, 1, "once");
}

/// A queue pass between the two steps of a return to the queue took the launch for a lost one, and
/// the worker waited for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_goes_back_to_the_queue_in_one_step() {
    let (_d, st, sink, proj) = web_fixture();
    let one = st.cloud_start.clone().try_lock_owned().unwrap();
    let mut req = new(&proj, &st, BackendKind::Claude, "x");
    req.cloud = true;
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    let pass = st.queue_lock.lock().await;
    assert!(crate::optimization::admission::claim(&st, &t).unwrap());
    let claimed = claim_cloud_launch(&st, &t).unwrap().unwrap().thread;
    // Git's own words for a lock that a killed fetch left behind.
    let e = anyhow::anyhow!("git fetch failed: fatal: Unable to create '/x/.git/shallow.lock': File exists.");
    let (st2, sink2) = (st.clone(), sink.clone());
    let back = tokio::spawn(async move { cloud_capacity::try_later(&st2, &sink2, &claimed, &e).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(st.store.thread(&t.id).unwrap().status, "starting", "not while a pass runs");
    crate::optimization::admission::recover(&st).unwrap();
    drop(pass);
    assert!(back.await.unwrap());
    drop(one);
    until("the launch", || st.store.thread(&t.id).unwrap().status == "cloud_pending").await;
}

/// Pausing while a cloud worker's checkout is still being prepared: nothing was asked of Claude yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_during_a_cloud_launch_keeps_the_work_queued() {
    let (_d, st, sink, proj) = web_fixture();
    let one = st.cloud_start.clone().try_lock_owned().unwrap();
    let mut req = new(&proj, &st, BackendKind::Claude, "x");
    req.cloud = true;
    let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
    let claimed = {
        let _pass = st.queue_lock.lock().await;
        assert!(crate::optimization::admission::claim(&st, &t).unwrap());
        claim_cloud_launch(&st, &t).unwrap().unwrap()
    };
    pause::pause(&st, &sink, &proj.id, Some("stop")).await.unwrap();
    let e = run_cloud_launch(&st, &sink, claimed).await;
    drop(one);
    let paused = st.store.thread(&t.id).unwrap();
    pause::resume(&st, &sink, &proj.id).await.unwrap();
    for _ in 0..20 {
        heartbeat::tick(&st, &sink, now_ms(), false).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let after = st.store.thread(&t.id).unwrap();
    let notes = format!("{:?}", st.pending_notes.lock().unwrap());
    assert!(paused.status == "queued" && after.status == "cloud_pending", "paused: {} ({:?}); after the resume: {} ({:?}); launch said {e:?}; coordinator notes {notes}", paused.status, paused.error, after.status, after.error);
}

/// The same for Codex: before Council registers the launch, and just before its CLI is started.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_during_a_codex_launch_keeps_the_work_queued() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, sink, proj) = web_fixture();
    let (early, _) = queued_cloud_worker(&st, &proj, "codex/dm-1-early");
    st.store.conn().execute("UPDATE threads SET cloud_phase='pending',started_at=NULL WHERE id=?1", [&early.id]).unwrap();
    let claimed = claim_cloud_launch(&st, &early).unwrap().unwrap();
    pause::pause(&st, &sink, &proj.id, None).await.unwrap();
    run_cloud_launch(&st, &sink, claimed).await.unwrap();
    assert_eq!(st.store.thread(&early.id).unwrap().status, "queued", "{:?}", texts(&st, &early.id));
    st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&early.id]).unwrap();
    pause::resume(&st, &sink, &proj.id).await.unwrap();

    let (late, codex) = new_cloud_worker(&st, &proj, "codex/dm-2-late");
    st.store.conn().execute("UPDATE threads SET status='queued' WHERE id=?1", [&late.id]).unwrap();
    assert!(queue::stage(&st, &sink, &st.store.thread(&late.id).unwrap()).unwrap());
    st.store.conn().execute("UPDATE threads SET status='starting' WHERE id=?1", [&late.id]).unwrap();
    let (launcher, slow, log) = (d.path().join("launcher"), d.path().join("codex-slow"), d.path().join("asked"));
    fake_launcher(&launcher);
    std::fs::write(&slow, format!("#!/bin/sh\ncase \"$*\" in *build*) echo task >> {0};; *) touch {0}.probe; sleep 1;; esac\nexec \"{1}\" \"$@\"\n", log.display(), fake("fake_codex_cloud.sh"))).unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launch = worker::CloudLaunch { program: slow, account: codex, cwd: launcher, env: None, model: None };
    worker::spawn_cloud(st.clone(), sink.clone(), late.id.clone(), late.generation, launch, Some("build the thing".into()), true).await.unwrap();
    let probe = d.path().join("asked.probe");
    until("the probe", || probe.exists()).await;
    pause::pause(&st, &sink, &proj.id, None).await.unwrap();
    until("the launch to stop", || st.store.thread(&late.id).unwrap().status == "failed").await;
    until("it to be cleaned up", || st.workers.try_lock().is_ok_and(|w| !w.contains_key(&late.id))).await;
    cloud_rescue::requeue_refused(&st, &sink).await;
    assert_eq!(st.store.thread(&late.id).unwrap().status, "queued", "{:?}", texts(&st, &late.id));
    assert!(!log.exists(), "Codex was asked for a task in a paused project");
    assert_eq!(cloud_capacity::account_hold(&st, late.account_id.as_deref().unwrap()), None, "no refusal by Codex");
}

/// The pause comes while the repository is being downloaded for the launch, the long part of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_while_the_repository_is_downloaded_keeps_the_work_queued() {
    use std::os::unix::fs::PermissionsExt;
    let (d, st, sink, proj) = web_fixture();
    let root = d.path();
    let real = st.settings().gh_path.clone();
    let wrap = root.join("gh-slow");
    std::fs::write(&wrap, format!("#!/bin/sh\ncase \"$1 $2\" in 'repo clone') [ -e {0}/cloning ] || {{ touch {0}/cloning; sleep 1; }};; esac\nexec \"{real}\" \"$@\"\n", root.display())).unwrap();
    std::fs::set_permissions(&wrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    st.settings.write().unwrap().gh_path = wrap.display().to_string();
    let mut req = new(&proj, &st, BackendKind::Claude, "x");
    req.cloud = true;
    let begin = start_thread(st.clone(), sink.clone(), req);
    let stop = async {
        until("the download", || root.join("cloning").exists()).await;
        pause::pause(&st, &sink, &proj.id, Some("stop")).await.unwrap();
    };
    let (said, _) = tokio::join!(begin, stop);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = st.store.threads(Some(&proj.id)).unwrap().into_iter().find(|t| t.cloud).unwrap();
    assert_eq!(t.status, "queued", "{:?}; {:?}", t.error, said.err());
    pause::resume(&st, &sink, &proj.id).await.unwrap();
    until("the launch", || st.store.thread(&t.id).unwrap().status == "cloud_pending").await;
}

/// The same while Codex's own checkout is prepared.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_while_the_codex_checkout_is_prepared_keeps_the_work_queued() {
    let (_d, mut st, sink, proj) = web_fixture();
    Arc::get_mut(&mut st).unwrap().selftest = Some("offline-cloud-queue".into());
    let (t, _) = queued_cloud_worker(&st, &proj, "codex/dm-1-fetch");
    st.store.conn().execute("UPDATE threads SET cloud_phase='pending',started_at=NULL WHERE id=?1", [&t.id]).unwrap();
    let claimed = claim_cloud_launch(&st, &t).unwrap().unwrap();
    let preparing = cloud::PREPARING.lock().await;
    let stop = async {
        // It is past its first look at the pause once it has said this, and waits for the checkout.
        until("the request", || texts(&st, &t.id).iter().any(|t| t.starts_with("Requesting"))).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        pause::pause(&st, &sink, &proj.id, None).await.unwrap();
        drop(preparing);
    };
    let (said, _) = tokio::join!(run_cloud_launch(&st, &sink, claimed), stop);
    said.unwrap();
    assert_eq!(st.store.thread(&t.id).unwrap().status, "queued", "{:?}", texts(&st, &t.id));
}
