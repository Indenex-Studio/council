//! Whose limit holds whom. A project's limits are its own, a computer's slots are shared only by the
//! work on that computer, and only the provider's own refusals hold every project of an account.
//! Everything is a stored record, or a stand-in for the CLI: no provider, SSH or other computer.
use super::overflow_tests::{launches, overflow_fixture};
use super::*;
use crate::devices::DeviceConfig;
use crate::optimization::admission;
use crate::orchestration::dispatch;
use crate::projects::computers::{Place, Places};

struct World {
    _dir: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    one: Project,
    two: Project,
}

fn world(max_workers: u32) -> World {
    let (dir, st, sink, _, one) = setup(false);
    let two = st.store.create_project(&crate::store::ProjectInput { name: "Two".into(), short: "tw".into(), ..Default::default() }).unwrap();
    {
        let mut s = st.settings.write().unwrap();
        s.max_workers = max_workers;
        s.devices = [("laptop", "me@laptop.example"), ("travel", "laptop.example"), ("studio", "studio.example")]
            .map(|(name, host)| DeviceConfig { name: name.into(), host: host.into(), ..Default::default() }).to_vec();
    }
    World { _dir: dir, st, sink, one, two }
}

impl World {
    /// A worker `at` "here", "cloud", or on the named device, with these task facts.
    fn worker(&self, p: &Project, at: &str, status: &str, facts: serde_json::Value) -> Thread {
        let codex = self.st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let t = self.st.store.insert_thread(&p.id, "Work", "Do it", "codex", &codex.id, None, "edit_in_worktree", "user", "worker", at == "cloud").unwrap();
        if facts != json!({}) {
            dispatch::attach(&self.st.store, &t, &facts).unwrap();
        }
        if let Some(d) = self.st.settings().devices.iter().find(|d| d.name == at) {
            self.st.store.check_device_mapping(&t.id, &d.name, &d.host, "~/repo", true).unwrap();
            self.st.store.conn().execute("UPDATE threads SET worktree_path=?2 WHERE id=?1", rusqlite::params![t.id, crate::devices::remote_path(at, "~/work")]).unwrap();
        }
        self.st.store.conn().execute("UPDATE threads SET status=?2 WHERE id=?1", rusqlite::params![t.id, status]).unwrap();
        self.st.store.thread(&t.id).unwrap()
    }

    fn queued(&self, p: &Project, at: &str, facts: serde_json::Value) -> Thread {
        let t = self.worker(p, at, "queued", facts);
        assert!(queue::stage(&self.st, &self.sink, &t).unwrap());
        t
    }

    fn policy(&self, p: &Project, policy: serde_json::Value) {
        crate::orchestration::ipc::set_state(&self.st, json!({"scope":"project","project_id":p.id,"policy":policy})).unwrap();
    }

    fn waits_for(&self, t: &Thread) -> Option<String> {
        queue::waiting_for(&self.st, t).map(|v| v.to_string())
    }
}

/// Files of its own, so that only limits are at work.
fn alone(n: usize) -> serde_json::Value {
    json!({"files":[format!("src/part{n}.rs")]})
}

#[tokio::test]
async fn a_full_computer_holds_only_the_work_on_it() {
    // The slots stand for the computer's processor and memory. Fill one computer, from another project.
    for (full, free) in [("here", "laptop"), ("laptop", "here")] {
        let w = world(2);
        for n in 0..2 {
            w.worker(&w.one, full, "working", alone(n));
        }
        // With and without a plan: legacy work without task facts goes through its own check.
        for facts in [json!({}), alone(9)] {
            let held = w.queued(&w.two, full, facts.clone());
            let why = w.waits_for(&held).unwrap();
            assert!(why.contains("Every local worker slot on") && why.contains(if full == "here" { "this computer" } else { "laptop" }), "{why}");
            assert!(admission::claim(&w.st, &held).is_err(), "the claim refuses it too");
            // Without files it would wait for the writers of the project whose work fills the computer.
            let projects = if facts == json!({}) { vec![&w.two] } else { vec![&w.one, &w.two] };
            for p in projects {
                for at in [free, "studio", "cloud"] {
                    let t = w.queued(p, at, facts.clone());
                    assert_eq!(w.waits_for(&t), None, "{full} is full, {at} isn't");
                    assert!(!computers::full(&w.st, &t));
                    w.st.store.delete_thread(&t.id).unwrap();
                }
            }
            let t = w.queued(&w.two, free, facts);
            assert!(admission::claim(&w.st, &t).unwrap(), "{free} takes work while {full} is full");
            w.st.store.delete_thread(&t.id).unwrap();
            w.st.store.delete_thread(&held.id).unwrap();
        }
    }
}

#[tokio::test]
async fn a_computer_is_known_before_its_folder_and_by_its_address() {
    let w = world(1);
    // Its folder is still being made over SSH.
    let preparing = w.worker(&w.one, "laptop", "starting", alone(0));
    w.st.store.conn().execute("UPDATE threads SET worktree_path=NULL WHERE id=?", [&preparing.id]).unwrap();
    assert!(!computers::full(&w.st, &w.queued(&w.two, "here", alone(1))), "it takes no slot here");
    // Another name for the same address is the same computer, in any project.
    let same = w.queued(&w.two, "travel", alone(2));
    assert!(w.waits_for(&same).unwrap().contains("travel"));
    // Renaming or removing the device doesn't move a worker that runs on it.
    w.st.settings.write().unwrap().devices.clear();
    let places = Places::read(&w.st);
    assert_eq!(places.of(&w.st.store.thread(&preparing.id).unwrap()), Place::Device("laptop.example".into()));
    assert_eq!(places.of(&w.worker(&w.one, "cloud", "working", json!({}))), Place::Cloud);
}

#[tokio::test]
async fn a_claim_that_has_not_registered_yet_takes_a_slot_on_its_own_computer_only() {
    let w = world(1);
    let claimed = w.queued(&w.one, "here", alone(0));
    assert!(admission::claim(&w.st, &claimed).unwrap());
    let (here, laptop) = (w.queued(&w.two, "here", alone(1)), w.queued(&w.two, "laptop", alone(2)));
    assert!(!admission::claim(&w.st, &here).unwrap_or(false), "the claim has the only slot here");
    assert!(admission::claim(&w.st, &laptop).unwrap());
    let next = w.queued(&w.one, "laptop", alone(3));
    assert!(!admission::claim(&w.st, &next).unwrap_or(false), "and now the laptop's is taken as well");
}

#[tokio::test]
async fn a_limit_of_twenty_and_a_limit_of_three_are_independent() {
    let w = world(1);
    w.policy(&w.one, json!({"max_parallel":20}));
    w.policy(&w.two, json!({"max_parallel":3}));
    let start = |p: &Project, n: usize| (0..n).map(|i| w.worker(p, "cloud", "working", alone(i))).collect::<Vec<_>>();
    // Same account, all in the cloud. The provider refused nothing, so only the projects' limits count.
    w.st.settings.write().unwrap().cloud_task_limit = 64;
    start(&w.one, 19);
    let twos = start(&w.two, 3);
    let (one, two) = (w.queued(&w.one, "cloud", alone(90)), w.queued(&w.two, "cloud", alone(91)));
    assert_eq!(w.waits_for(&one), None, "the twentieth starts, whatever the other project does");
    let why = w.waits_for(&two).unwrap();
    assert!(why.contains("project_cap") && why.contains("\"max_parallel\":3"), "{why}");

    start(&w.one, 1);
    assert!(w.waits_for(&one).unwrap().contains("project_cap"), "twenty run");
    w.st.store.set_thread_status(&twos[0].id, "idle", None).unwrap();
    assert_eq!(w.waits_for(&two), None, "its own place is free, though the other project is full");
}

#[tokio::test]
async fn the_cloud_task_limit_counts_one_project_and_a_refusal_holds_them_all() {
    let w = world(1);
    w.st.settings.write().unwrap().cloud_task_limit = 3;
    for n in 0..3 {
        w.worker(&w.one, "cloud", "working", alone(n));
    }
    let (one, two) = (w.queued(&w.one, "cloud", json!({})), w.queued(&w.two, "cloud", json!({})));
    let account = two.account_id.clone().unwrap();
    assert!(cloud_capacity::hold(&w.st, &one).unwrap().contains("this project's"));
    assert_eq!(cloud_capacity::hold(&w.st, &two), None, "the same account, but the limit is the other project's");
    assert_eq!(cloud_capacity::running(&w.st, &account), 3);

    // Codex refuses a task of one project while three run on the account: nobody starts another one.
    cloud_capacity::set_cooldown(&w.st, Some(600_000));
    cloud_capacity::refused(&w.st, &account, 3);
    for t in [&one, &two] {
        assert!(cloud_capacity::hold(&w.st, t).unwrap().contains("Codex refused a new cloud task"));
        assert!(!queue::eligible(&w.st, t));
    }
    // After the wait the count that Codex refused at still holds both, though the second project runs none.
    cloud_capacity::set_cooldown(&w.st, None);
    let why = cloud_capacity::hold(&w.st, &two).unwrap();
    assert!(why.contains("limit 3") && why.contains("Codex refused more"), "{why}");
}

#[tokio::test]
async fn overflow_counts_only_this_projects_cloud_tasks() {
    let w = world(1);
    w.st.settings.write().unwrap().cloud_overflow_limit = 1;
    let task = w.worker(&w.one, "cloud", "working", alone(0));
    let room = |p: &Project| overflow::codex_account(&w.st, &p.id, &json!({}), None, false).unwrap().map(|a| a.id);
    assert_eq!(room(&w.one), None);
    assert_eq!(room(&w.two), task.account_id, "the other project has its own limit");
    // A usage limit is the account's, so it holds both.
    let id = task.account_id.clone().unwrap();
    w.st.limits.lock().unwrap().insert(id.clone(), crate::chats::AccountLimit {
        account_id: id, limited: true, resets_at: Some(crate::store::now_ms() / 1000 + 600), used_pct: None,
        usage_resets_at: None, checked_at: None, limited_at: Some(crate::store::now_ms()),
    });
    assert_eq!(room(&w.two), None);
}

#[tokio::test]
async fn a_named_resource_belongs_to_a_computer_and_files_to_the_project() {
    let w = world(8);
    let gpu = |file: &str| json!({"files":[file],"resources":{"gpu":1}});
    w.worker(&w.one, "here", "working", gpu("a.rs"));
    assert!(w.waits_for(&w.queued(&w.one, "here", gpu("b.rs"))).unwrap().contains("resource_limit"));
    for at in ["laptop", "cloud"] {
        assert_eq!(w.waits_for(&w.queued(&w.one, at, gpu("c.rs"))), None, "{at} has nothing to do with this computer's GPU");
        let clash = w.queued(&w.one, at, gpu("a.rs"));
        assert!(w.waits_for(&clash).unwrap().contains("file_conflict"), "{at} still waits for the same files");
    }
}

#[tokio::test]
async fn this_computers_memory_says_nothing_about_another_computer() {
    use crate::projects::resource_pause::{stopped_with, Memory};
    let w = world(8);
    let short = Some(Memory { total: 100, available: 1, swap_total: 100, swap_free: 1, stall: Some(50.) });
    assert!(short.unwrap().under_pressure());
    assert!(stopped_with(&w.st, &w.worker(&w.one, "here", "working", json!({})), false, short));
    for at in ["laptop", "cloud"] {
        let t = w.worker(&w.one, at, "working", json!({}));
        assert!(!stopped_with(&w.st, &t, false, short) && !stopped_with(&w.st, &t, true, short), "{at}");
    }
}

/// One project waits at its own limit with several workers at the head of the queue. The next
/// project's worker behind them starts in the same pass, and theirs start once there is room.
#[tokio::test]
async fn a_project_at_its_limit_does_not_hold_up_the_next_one() {
    let (d, st, sink, one) = overflow_fixture();
    let mut config = project_input(&one);
    (config.name, config.short) = ("Two".into(), "tw".into());
    let two = st.store.create_project(&config).unwrap();
    fake_launcher(&cloud::launcher_dir(&st, &two.id, "org/demo", "main"));
    st.settings.write().unwrap().cloud_task_limit = 1;
    let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
    let busy = st.store.insert_thread(&one.id, "Busy", "task", "codex", &codex.id, None, "read_only", "user", "worker", true).unwrap();
    st.store.set_thread_status(&busy.id, "working", None).unwrap();

    // Codex holds the account, so all of them queue, the first project's ahead.
    cloud_capacity::set_cooldown(&st, Some(600_000));
    cloud_capacity::refused(&st, &codex.id, 0);
    let mut waiting = vec![];
    for (p, title) in [(&one, "First"), (&one, "Second"), (&one, "Third"), (&two, "Other")] {
        let mut req = new(p, &st, BackendKind::Codex, title);
        req.cloud = true;
        let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
        assert_eq!(t.status, "queued", "{title}: {:?}", t.error);
        waiting.push(t);
    }
    coordinator::start_queued(&st, &sink).await;
    assert_eq!(launches(&d), 0, "a refusal holds both projects");

    cloud_capacity::set_cooldown(&st, None);
    coordinator::start_queued(&st, &sink).await;
    let other = waiting.pop().unwrap();
    wait_status(&st, &other.id, &["idle", "failed"]).await;
    assert_eq!(st.store.thread(&other.id).unwrap().status, "idle", "{:?}", st.store.thread(&other.id).unwrap().error);
    assert_eq!(launches(&d), 1);
    assert!(waiting.iter().all(|t| st.store.thread(&t.id).unwrap().status == "queued"));

    // Its own limit frees up: the first project's work goes on, one after the other, each once.
    st.store.set_thread_status(&busy.id, "idle", None).unwrap();
    for t in &waiting {
        coordinator::start_queued(&st, &sink).await;
        wait_status(&st, &t.id, &["idle", "failed"]).await;
        assert_eq!(st.store.thread(&t.id).unwrap().status, "idle");
    }
    assert_eq!(launches(&d), 4);
    for t in waiting.iter().chain([&other]) {
        stop_and_wait(&st, &t.id).await;
    }
}
