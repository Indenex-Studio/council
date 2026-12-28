//! Graphical workers share `.council/visuals/`, but each reserves only its own folder there.
//! Fixture rows only. No provider or worker process is started.
use super::reservation_release::{phase, refused};
use super::*;
use crate::optimization::holds;
use crate::orchestration::dispatch;
use crate::projects::{queue::waiting_for, visual_output::{self, EVERY}};

const MIN: i64 = 60_000;
const SHARED: &str = ".council/visuals";

struct Fixture {
    _root: tempfile::TempDir,
    st: Arc<AppState>,
    project: String,
    codex: String,
}

/// A project with room for all of these at once, so that only files can hold one back.
fn fixture_project() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let (st, projects, _) = host(root.path());
    let project = projects[0].clone();
    let mut config = projects::project_input(&st.store.project(&project).unwrap());
    config.github_repo = Some("fixture/repo".into());
    st.store.update_project(&project, &config).unwrap();
    let codex = st.store.project(&project).unwrap().coordinator_account_id.unwrap();
    st.settings.write().unwrap().cloud_task_limit = 32;
    crate::orchestration::ipc::set_state(&st, json!({"scope":"project","project_id":project,"policy":{"max_parallel":16}})).unwrap();
    Fixture { _root: root, st, project, codex }
}

impl Fixture {
    /// A cloud worker in the queue, its entry written as every version before this one did.
    fn queued(&self, title: &str, visual: bool, files: &[&str]) -> Thread {
        let st = &self.st;
        let p = st.store.project(&self.project).unwrap();
        let t = st.store.create_configured_thread(&p.id, title, "probe", "codex", &self.codex, None, "edit_in_worktree",
            "coordinator", "worker", &json!({"files": files}), &json!({}), false, true).unwrap();
        st.store.set_thread_visual(&t.id, visual).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        st.store.queue_cloud_launch(&t, &p, &format!("codex/t{}", t.number), "main", None, "fixture").unwrap();
        let t = self.saved(&t.id);
        admission::stage(st, &t).unwrap();
        t
    }

    /// The row as admission reads it.
    fn saved(&self, id: &str) -> Thread {
        Store::thread_in(&self.st.store.conn(), id).unwrap()
    }

    /// `t` has a Codex task whose stream was lost `ago` minutes ago.
    fn lose(&self, t: &Thread, ago: i64) {
        let at = crate::store::now_ms() - ago * MIN;
        let monitor = json!({"state":"unknown","since":at - MIN,"last_activity":at - MIN,"transport_error":at,"disconnected":true,
            "disconnect":{"cause":"launcher_exit","at":at,"exit_code":1}});
        self.run("UPDATE optimization_work_queue SET phase='running',generation=1 WHERE id=?1", &t.id);
        assert_eq!(self.st.store.conn().execute("UPDATE threads SET status='working',cloud_phase='sent',session_id='s-'||number,generation=1,
            started_at=?2,updated_at=?2,cloud_monitor=?3 WHERE id=?1", params![t.id, at, monitor.to_string()]).unwrap(), 1);
    }

    fn run(&self, sql: &str, id: &str) {
        assert_eq!(self.st.store.conn().execute(sql, [id]).unwrap(), 1, "{sql}");
    }

    fn definition(&self, id: &str) -> String {
        self.st.store.conn().query_row("SELECT definition FROM optimization_work_queue WHERE id=?", [id], |r| r.get(0)).unwrap()
    }

    fn conflict(&self, t: &Thread) -> Option<Value> {
        let held = waiting_for(&self.st, &self.saved(&t.id));
        if let Some(h) = &held { assert_eq!(h["reason"], "file_conflict", "{h}"); }
        assert_eq!(held.is_some(), refused_without_a_claim(&self.st, &self.saved(&t.id)));
        held
    }

    /// Council closes, and this version opens the same data.
    fn reopen(self) -> Self {
        let path = self._root.path().join(format!("{}.sqlite", uuid::Uuid::new_v4()));
        self.st.store.snapshot_to(&path).unwrap();
        let store = Store::open(&path).unwrap();
        store.mark_threads_interrupted().unwrap();
        let st = Arc::new(AppState::new(self.st.paths.clone(), store, self.st.settings()));
        admission::recover(&st).unwrap();
        projects::overtaken::hold_once(&st).unwrap();
        Self { st, ..self }
    }
}

/// What admission itself decides, with nothing claimed.
fn refused_without_a_claim(st: &AppState, t: &Thread) -> bool {
    let entry = admission::entry(&st.store, &t.project_id, &t.id).unwrap();
    crate::optimization::notices::configure(&st.store, true).unwrap();
    !matches!(admission::preflight_review(st, t, entry.as_ref()), Ok(true))
}

/// T561 lost its connection while it held `.council/visuals`. A login worker, seven UI workers and
/// T634, which named a folder of its own, all waited for it.
#[tokio::test]
async fn a_lost_graphical_worker_holds_no_other_graphical_work() {
    for lost_for in [5, 180] {
        let f = fixture_project();
        let t561 = f.queued("Hero art", true, &[SHARED, "src/hero"]);
        f.lose(&t561, lost_for);
        let mut waiting = vec![f.queued("Login", true, &[SHARED, "src/login"])];
        for n in 0..7 {
            waiting.push(f.queued("UI part", true, &[[".council/visuals/", "./.council/visuals"][n % 2], &format!("src/ui/{n}")]));
        }
        waiting.push(f.queued("Explicit folder", true, &[".council/visuals/t634", "src/map"]));
        let same_source = f.queued("Hero pose", true, &[SHARED, "src/hero/pose.rs"]);

        // An update restarts Council with all of them queued. Nothing is added, dropped or rewritten.
        let ids = |f: &Fixture| f.st.store.threads(None).unwrap().into_iter().map(|t| t.id).collect::<Vec<_>>();
        let (before, entries) = (ids(&f), waiting.iter().map(|t| f.definition(&t.id)).collect::<Vec<_>>());
        let f = f.reopen();
        assert_eq!(ids(&f), before);
        assert_eq!(waiting.iter().map(|t| f.definition(&t.id)).collect::<Vec<_>>(), entries);
        for t in &waiting {
            assert_eq!(f.conflict(t), None, "{}", t.title);
        }
        let held = f.conflict(&same_source).unwrap();
        assert_eq!((&held["owner"], &held["path"]), (&json!(t561.id), &json!("src/hero")), "the source stays locked");

        // They all launch at the same moment, each asked for twice. Each gets one send right.
        let claims: usize = std::thread::scope(|s| {
            let all: Vec<_> = waiting.iter().chain(&waiting).map(|t| {
                let (st, t) = (f.st.clone(), f.saved(&t.id));
                s.spawn(move || usize::from(!refused(&st, &t)))
            }).collect();
            all.into_iter().map(|h| h.join().unwrap()).sum()
        });
        // One that only lost a race to its twin is asked for again by the queue's next pass.
        let later = waiting.iter().filter(|t| phase(&f.st, &t.id).as_deref() == Some("queued")).filter(|t| !refused(&f.st, &f.saved(&t.id))).count();
        assert_eq!(claims + later, waiting.len());
        for t in &waiting {
            assert!(refused(&f.st, &f.saved(&t.id)), "a second send right");
            assert_eq!(phase(&f.st, &t.id).as_deref(), Some("uncertain"), "being launched");
        }
        // While they are being launched, their sources are taken and their images are not.
        // Only admission sees a launch that has its right and no running thread yet.
        assert!(refused_without_a_claim(&f.st, &f.saved(&same_source.id)));
        assert!(refused_without_a_claim(&f.st, &f.queued("Login again", true, &["src/login/form.rs"])));
        assert_eq!(f.conflict(&f.queued("Late", true, &[SHARED])), None);
    }
}

/// Work that isn't graphical and names the shared folder, or graphical work that names all of it or
/// a parent, means all of it.
#[tokio::test]
async fn a_lock_on_every_workers_images_is_kept() {
    for (visual, lock) in [(false, SHARED), (false, EVERY), (true, EVERY), (true, "./.council/visuals/**"), (true, ".council"), (false, ".council")] {
        let f = fixture_project();
        let sweep = f.queued("Move old images", visual, &[lock]);
        let art = f.queued("Art", true, &[SHARED]);
        // Its folder counts although nobody declared it: its brief sends it there.
        let quiet_art = f.queued("Art", true, &["src/a"]);
        let code = f.queued("Code", false, &["src/b"]);
        f.lose(&sweep, 180);
        for t in [&art, &quiet_art] {
            assert_eq!(f.conflict(t).unwrap()["owner"], json!(sweep.id), "{lock}");
        }
        assert_eq!(f.conflict(&code), None);
        // Also against a file in it, and against another such lock.
        assert_eq!(f.conflict(&f.queued("Old image", false, &[".council/visuals/login.png"])).unwrap()["owner"], json!(sweep.id));
        assert_eq!(f.conflict(&f.queued("Another sweep", true, &[EVERY])).unwrap()["owner"], json!(sweep.id));

        // And the other way around.
        let f = fixture_project();
        let art = f.queued("Art", true, &["src/a"]);
        f.lose(&art, 5);
        let held = f.conflict(&f.queued("Move old images", visual, &[lock])).unwrap();
        assert_eq!(held["path"], json!(visual_output::folder(&art.id)), "{lock}");
    }
}

/// A graphical worker on a computer is never sent to the shared folder, so naming it is a choice.
#[tokio::test]
async fn a_local_graphical_workers_lock_is_kept() {
    let f = fixture_project();
    let local = super::reservation_release::writer_of(&f.st, &f.project, json!({"files": [SHARED]}));
    f.st.store.set_thread_visual(&local.id, true).unwrap();
    f.run("UPDATE threads SET status='working',generation=1 WHERE id=?1", &local.id);
    assert_eq!(visual_output::of(&f.st.store.thread(&local.id).unwrap()), None);
    let held = f.conflict(&f.queued("Art", true, &[SHARED])).unwrap();
    assert_eq!((&held["owner"], &held["path"]), (&json!(local.id), &json!(SHARED)));
}

/// Started the coordinator's way: work that only makes images says so with the plain shared folder.
/// Any number of those launch at once, beside a writer. Work that names no files still waits for all.
#[tokio::test]
async fn image_only_work_reserves_no_source() {
    let f = fixture_project();
    let limit = |n: u64| crate::orchestration::ipc::set_state(&f.st, json!({"scope":"project","project_id":f.project,"policy":{"max_parallel":n}})).unwrap();
    let grant = Grant { owner: Owner::Coordinator, project_id: f.project.clone(), thread_id: seat(&f.st, &f.project).id };
    limit(0);
    let spawn = |files: Option<Value>| {
        let (st, grant) = (f.st.clone(), grant.clone());
        let mut args = json!({"title":"Concept art","task":"Draw it","provider":"codex","visual":true,"cloud":true});
        if let Some(files) = files { args["files"] = files; }
        async move {
            let reply: Value = serde_json::from_str(&crate::mcp::tools::call(&st, &grant, "spawn_worker", &args).await.unwrap()).unwrap();
            assert_eq!(reply["status"], "queued", "{reply}");
            (reply["id"].as_str().unwrap().to_owned(), reply["files_note"].is_string())
        }
    };
    let mut images = vec![];
    for _ in 0..3 {
        let (id, whole) = spawn(Some(json!([SHARED]))).await;
        assert!(!whole, "it doesn't reserve the project");
        images.push(id);
    }
    let (unnamed, whole) = spawn(None).await;
    assert!(whole, "the coordinator hears that it does");
    let code = f.queued("Code", false, &["src"]);
    limit(16);
    f.lose(&code, 5);
    let claims: usize = std::thread::scope(|s| {
        let all: Vec<_> = images.iter().map(|id| {
            let (st, t) = (f.st.clone(), f.saved(id));
            s.spawn(move || usize::from(!refused(&st, &t)))
        }).collect();
        all.into_iter().map(|h| h.join().unwrap()).sum()
    });
    assert_eq!(claims, 3);
    assert!(refused_without_a_claim(&f.st, &f.saved(&unnamed)), "nobody said what it edits");
    // And nothing starts beside it once it runs.
    let f = fixture_project();
    let unnamed = f.queued("Unnamed", true, &["src/x"]);
    f.run("UPDATE orchestration_tasks SET body='{}' WHERE id=?1", &unnamed.id);
    f.lose(&unnamed, 5);
    assert_eq!(f.conflict(&f.queued("Art", true, &[SHARED])).unwrap()["path"], ".");
}

/// A launch that nobody confirmed, listed or removed, holds its own images and source.
#[tokio::test]
async fn an_unconfirmed_launch_holds_only_its_own() {
    for removed in [false, true] {
        let f = fixture_project();
        let first = f.queued("Art", true, &[SHARED, "src/a"]);
        let next = f.queued("Art", true, &[SHARED, "src/b"]);
        let same = f.queued("Art", true, &[SHARED, "src/a"]);
        assert!(admission::claim(&f.st, &f.saved(&first.id)).unwrap());
        assert_eq!(f.conflict(&next), None, "while it launches");
        f.run("UPDATE threads SET status='failed',cloud_phase='sent' WHERE id=?1", &first.id);
        if removed {
            f.st.store.delete_thread(&first.id).unwrap();
        }
        let list = holds::list(&f.st, None).unwrap();
        assert_eq!(list["holds"][0]["files"], json!([visual_output::folder(&first.id), "src/a"]), "the owner sees what it holds");
        assert_eq!(f.conflict(&next), None, "removed {removed}");
        assert_eq!(f.conflict(&same).unwrap()["owner"], json!(first.id), "removed {removed}");
    }
}

/// The coordinator may start a worker that replaces a lost one, with the same title. It gets its
/// own folder and branch, and the lost one's source only once the coordinator lets go of that.
#[tokio::test]
async fn a_replacement_never_takes_over_by_its_title_alone() {
    let f = fixture_project();
    let lost = f.queued("Hero art", true, &[SHARED, "src/hero"]);
    f.lose(&lost, 180);
    let same = f.queued("Hero art", true, &[SHARED, "src/other"]);
    let next = f.queued(&format!("Hero art (replaces T{})", lost.number), true, &[SHARED, "src/hero"]);
    let folders: std::collections::HashSet<_> = [&lost, &same, &next].iter().map(|t| visual_output::of(t).unwrap()).collect();
    assert_eq!(folders.len(), 3);
    assert_eq!(f.conflict(&same), None);
    assert_eq!(f.conflict(&next).unwrap()["path"], "src/hero");
    // Restarting Council ends the lost one's monitor. That alone releases nothing.
    let f = f.reopen();
    assert_eq!(f.conflict(&next).unwrap()["path"], "src/hero");

    let grant = Grant { owner: Owner::Coordinator, project_id: f.project.clone(), thread_id: seat(&f.st, &f.project).id };
    crate::mcp::tools::call(&f.st, &grant, "stop_worker", &json!({"id": lost.id})).await.unwrap();
    assert_eq!(f.conflict(&next), None);
    assert!(f.st.store.thread(&lost.id).is_ok(), "its history stays");
}

/// The same worker, after a drop, a restart, a new title or a new account: its folder is the same,
/// its brief names it, and no other graphical worker holds back its next turn.
#[tokio::test]
async fn a_worker_keeps_its_folder_when_it_comes_back() {
    let f = fixture_project();
    let t = f.queued("Hero art", true, &[SHARED, "src/hero"]);
    let own = visual_output::of(&t).unwrap();
    let brief = |f: &Fixture| projects::effective_instructions(&f.st, &f.st.store.thread(&t.id).unwrap()).unwrap();
    assert!(brief(&f).contains(&format!("under `{own}/` on your branch")), "{}", brief(&f));
    f.lose(&t, 180);
    let other = f.queued("Other art", true, &[SHARED, "src/other"]);
    f.lose(&other, 180);
    let f = f.reopen();
    f.run("UPDATE threads SET title='Renamed',generation=7 WHERE id=?1", &t.id);
    let back = f.st.store.thread(&t.id).unwrap();
    assert_eq!(visual_output::of(&back).as_ref(), Some(&own));
    assert!(brief(&f).contains(&own));
    assert_eq!(dispatch::hold(&f.st, &back).unwrap(), None);
}
