use super::*;
use crate::backends::BackendKind;
use crate::store::{ProjectInput, Store};
use serde_json::json;

const HOUR: i64 = 3_600_000;

struct Fixture {
    st: AppState,
    project: String,
    codex: String,
    claude: String,
    _root: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let project = store.create_project(&ProjectInput { name: "Hearthwood".into(), short: "hw".into(), ..Default::default() }).unwrap().id;
    store.create_project(&ProjectInput { name: "Council".into(), short: "co".into(), ..Default::default() }).unwrap();
    let codex = store.add_account(BackendKind::Codex, "ChatGPT", None).unwrap().id;
    let claude = store.add_account(BackendKind::Claude, "Claude 2", None).unwrap().id;
    let st = AppState::new(crate::paths::Paths::under(root.path()), store, Default::default());
    Fixture { st, project, codex, claude, _root: root }
}

impl Fixture {
    fn worker(&self, backend: &str, status: &str, cloud: bool) -> Thread {
        let account = if backend == "codex" { &self.codex } else { &self.claude };
        let id = self.st.store.create_thread(&self.project, "Task", "Do it", backend, account, None, "edit_in_worktree", "user").unwrap().id;
        self.st.store.conn().execute("UPDATE threads SET status=?, cloud=? WHERE id=?", rusqlite::params![status, cloud, id]).unwrap();
        self.st.store.thread(&id).unwrap()
    }

    fn facts(&self, id: &str, facts: Value) {
        self.st.store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?,?)", [id, &facts.to_string()]).unwrap();
    }

    fn usage(&self, account: &str, mut u: Value) {
        u["account_id"] = json!(account);
        self.st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?,?)", [account, &u.to_string()]).unwrap();
    }

    fn event(&self, at: i64, thread: &str, kind: &str) {
        self.st.store.conn().execute(
            "INSERT INTO throughput_events(at,project,thread,generation,kind,local,capacity) VALUES(?,?,?,1,?,0,3)",
            rusqlite::params![at, self.project, thread, kind],
        ).unwrap();
    }

    fn row(&self) -> Project {
        read(&self.st).unwrap().projects.into_iter().find(|p| p.id == self.project).unwrap()
    }
}

/// One open Claude web session used to turn every count on the page into "Unknown".
#[test]
fn web_sessions_count_instead_of_hiding_every_number() {
    let f = fixture();
    f.worker("claude", "cloud_pending", true);
    f.worker("codex", "working", true);
    f.worker("claude", "working", false);
    f.worker("claude", "waiting_for_you", false);
    f.worker("claude", "queued", true);
    for over in ["idle", "done", "failed", "stopped", "usage_limit"] {
        f.worker("claude", over, false);
    }
    let silent = f.worker("claude", "cloud_pending", true);
    let long_ago = now_ms() - 5 * 24 * HOUR;
    f.st.store.conn().execute("UPDATE threads SET started_at=? WHERE id=?", rusqlite::params![long_ago, silent.id]).unwrap();
    crate::projects::autopilot::init(&f.st.store.conn()).unwrap();
    f.st.store.conn().execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?,'','read',?,1)",
        rusqlite::params![silent.id, now_ms()],
    ).unwrap();

    let o = read(&f.st).unwrap();
    assert_eq!(o.projects.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Council", "Hearthwood"]);
    let p = &o.projects[1];
    assert_eq!((p.local, p.cloud, p.needs_you, p.quiet, p.queued), (1, 2, 1, 1, 1));
    assert_eq!((o.computer.slots_used, o.computer.slots), (2, f.st.settings().max_workers), "a worker that waits for you keeps its slot");
    assert_eq!(o.projects[0].local + o.projects[0].cloud + o.projects[0].queued, 0);
}

#[test]
fn every_account_is_listed_with_its_workers_models_and_usage() {
    let f = fixture();
    let now = now_ms();
    let web = f.worker("claude", "cloud_pending", true);
    let local = f.worker("claude", "working", false);
    f.st.store.conn().execute("UPDATE threads SET model='opus' WHERE id IN (?,?)", [&web.id, &local.id]).unwrap();
    f.st.store.conn().execute(
        "INSERT INTO orchestration_runs(id,generation,body) VALUES(?,?,?)",
        rusqlite::params![local.id, local.generation, json!({"confirmed_model":"claude-opus-5-6"}).to_string()],
    ).unwrap();
    // An older reading of a window that has started over says nothing about today.
    f.usage(&f.claude, json!({"provider":"claude","observed_at_ms":now - 9 * HOUR,"remaining_pct":0.,"reset_at_ms":now - HOUR,
        "weekly_remaining_pct":60.,"weekly_reset_at_ms":now + 48 * HOUR}));

    let accounts = read(&f.st).unwrap().accounts;
    assert_eq!(accounts.iter().map(|a| (a.name.as_str(), a.kind, a.running)).collect::<Vec<_>>(), [("ChatGPT", "codex", 0), ("Claude 2", "claude", 2)]);
    let (codex, claude) = (&accounts[0], &accounts[1]);
    assert!(codex.short_used_pct.is_none() && codex.weekly_used_pct.is_none() && codex.usage_read_at.is_none());
    assert_eq!((claude.short_used_pct, claude.weekly_used_pct), (None, Some(40.)));
    assert_eq!(claude.usage_read_at, Some(now - 9 * HOUR));
    let models: Vec<_> = claude.models.iter().map(|m| (m.name.as_str(), m.workers, m.confirmed)).collect();
    assert_eq!(models, [("claude-opus-5-6", 1, true), ("opus", 1, false)]);
    assert!(!claude.limited);

    f.st.limits.lock().unwrap().insert(f.codex.clone(), crate::chats::AccountLimit {
        account_id: f.codex.clone(), limited: true, resets_at: Some(now / 1000 + 600), used_pct: None,
        usage_resets_at: None, checked_at: None, limited_at: Some(now),
    });
    let codex = read(&f.st).unwrap().accounts.remove(0);
    assert_eq!((codex.limited, codex.limited_until), (true, Some((now / 1000 + 600) * 1000)));
}

#[test]
fn a_reading_without_a_reset_time_shows_while_it_is_recent() {
    let f = fixture();
    let now = now_ms();
    let shown = || {
        let a = read(&f.st).unwrap().accounts.remove(0);
        (a.short_used_pct, a.weekly_used_pct, a.usage_read_at)
    };
    f.usage(&f.codex, json!({"provider":"codex","observed_at_ms":now - 2 * HOUR,"remaining_pct":90.}));
    assert_eq!(shown(), (None, None, None));
    f.usage(&f.codex, json!({"provider":"codex","observed_at_ms":now - 1_000,"remaining_pct":55.}));
    f.usage(&f.codex, json!({"provider":"codex","observed_at_ms":now - 60_000,"remaining_pct":70.,"reset_at_ms":now + HOUR}));
    assert_eq!(shown(), (Some(45.), None, Some(now - 1_000)), "the newest reading wins over an older dated one");
}

#[test]
fn slot_use_covers_only_the_time_with_records() {
    let f = fixture();
    let now = now_ms();
    f.st.store.conn().execute(
        "INSERT INTO throughput_events(at,project,thread,generation,kind,local,capacity) VALUES(?,?,'a',1,'busy',1,1)",
        rusqlite::params![now - HOUR, f.project],
    ).unwrap();
    let o = read(&f.st).unwrap();
    assert_eq!((o.measured_from, o.computer.slot_use), (Some(now - HOUR), Some(1.)));
}

#[test]
fn queued_workers_say_what_holds_them() {
    let f = fixture();
    let base = f.worker("claude", "working", true);
    f.facts(&base.id, json!({"files":["docs"]}));
    let next = f.worker("claude", "queued", true);
    let more = f.worker("claude", "queued", true);
    for t in [&next, &more] {
        f.facts(&t.id, json!({"dependencies":[base.id],"files":["src"]}));
    }
    let row = f.row();
    assert_eq!(row.waiting.len(), 1, "{:?}", row.waiting);
    assert_eq!(row.waiting[0].reason, format!("Waiting for T{} to finish", base.number));
    assert_eq!(row.waiting[0].workers.iter().map(|w| w.number).collect::<Vec<_>>(), [next.number, more.number]);

    f.facts(&next.id, json!({"files":["docs/a.md"]}));
    crate::orchestration::ipc::set_state(&f.st, json!({"scope":"project","project_id":f.project,"policy":{"max_parallel":0}})).unwrap();
    assert!(f.row().waiting.iter().any(|w| w.reason.starts_with("New work is paused")), "{:?}", f.row().waiting);
    crate::orchestration::ipc::set_state(&f.st, json!({"scope":"project","project_id":f.project,"policy":{"max_parallel":9}})).unwrap();
    assert!(f.row().waiting.iter().any(|w| w.reason == format!("T{} has the same files reserved (docs)", base.number)), "{:?}", f.row().waiting);
    f.facts(&next.id, json!({}));
    assert!(f.row().waiting.iter().any(|w| w.reason.starts_with(&format!("It didn't say which files it changes, so it waits for T{}", base.number))), "{:?}", f.row().waiting);
}

#[test]
fn a_web_session_that_finished_is_neither_running_nor_quiet() {
    let f = fixture();
    let t = f.worker("claude", "cloud_pending", true);
    crate::projects::autopilot::init(&f.st.store.conn()).unwrap();
    let now = now_ms();
    f.st.store.conn().execute("UPDATE threads SET started_at=? WHERE id=?", rusqlite::params![now - HOUR, t.id]).unwrap();
    f.st.store.conn().execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed,detail)
         VALUES(?1,'','read',?2,1,'abc'),(?1,'abc','seen',?2,1,NULL),(?1,'abc','marked',?2,1,'0')",
        rusqlite::params![t.id, now],
    ).unwrap();
    assert!(crate::projects::web_turns::finished(&f.st.store, &f.st.store.thread(&t.id).unwrap()).unwrap());
    let row = f.row();
    assert_eq!((row.cloud, row.quiet), (0, 0));
}

#[test]
fn a_silent_worker_that_holds_files_is_not_called_working() {
    let f = fixture();
    let owner = f.worker("claude", "cloud_pending", true);
    f.facts(&owner.id, json!({"files":["docs"]}));
    crate::projects::autopilot::init(&f.st.store.conn()).unwrap();
    f.st.store.conn().execute("UPDATE threads SET started_at=? WHERE id=?", rusqlite::params![now_ms() - 20 * HOUR, owner.id]).unwrap();
    f.st.store.conn().execute(
        "INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?,'','read',?,1)",
        rusqlite::params![owner.id, now_ms()],
    ).unwrap();
    let next = f.worker("claude", "queued", true);
    f.facts(&next.id, json!({"files":["docs/a.md"]}));
    let row = f.row();
    assert_eq!(row.quiet, 1);
    assert_eq!(row.waiting[0].reason, format!("T{} went silent and still holds the same files (docs), for up to a day after its last sign", owner.number));
}

#[test]
fn an_account_that_the_queue_holds_is_shown_at_its_limit() {
    let f = fixture();
    let now = now_ms();
    f.usage(&f.claude, json!({"provider":"claude","observed_at_ms":now - 60_000,"weekly_remaining_pct":0.,"weekly_reset_at_ms":now + 40 * HOUR}));
    f.usage(&f.claude, json!({"provider":"claude","observed_at_ms":now - 1_000,"weekly_remaining_pct":55.}));
    f.worker("claude", "queued", true);
    let o = read(&f.st).unwrap();
    assert!(o.projects[1].waiting[0].reason.starts_with("Its account is at a usage limit"), "{:?}", o.projects[1].waiting);
    assert!(o.accounts[1].limited);
}

#[test]
fn a_long_queue_is_counted_in_full_but_explained_in_part() {
    let f = fixture();
    for _ in 0..MAX_EXPLAINED + 3 {
        f.worker("claude", "queued", true);
    }
    let row = f.row();
    assert_eq!((row.queued, row.unchecked), (MAX_EXPLAINED + 3, 3));
    assert_eq!(row.waiting.iter().map(|w| w.workers.len()).sum::<usize>(), MAX_EXPLAINED);
}

#[test]
fn finished_work_and_waits_cover_the_last_day() {
    let f = fixture();
    assert_eq!(read(&f.st).unwrap().measured_from, None);
    let now = now_ms();
    f.event(now - 30 * HOUR, "old", "done");
    f.event(now - 3 * HOUR, "a", "queued");
    f.event(now - 2 * HOUR, "a", "launch");
    f.event(now - HOUR, "a", "done");
    let o = read(&f.st).unwrap();
    assert_eq!(o.measured_from, Some(o.generated_at - WINDOW_MS));
    let p = o.projects.iter().find(|p| p.id == f.project).unwrap();
    assert_eq!((p.finished, p.median_wait_ms), (1, Some(HOUR)));
    let quiet = o.projects.iter().find(|p| p.id != f.project).unwrap();
    assert_eq!((quiet.finished, quiet.median_wait_ms), (0, None));
}

#[cfg(target_os = "linux")]
#[test]
fn the_first_reading_already_has_processor_and_memory_use() {
    let f = fixture();
    // The counters are shared by every test in this process, and a clash reads as nothing.
    let c = (0..20).map(|_| read(&f.st).unwrap().computer).find(|c| c.cpu_used_pct.is_some()).expect("no processor reading");
    assert!(c.supported && c.memory_used_pct.is_some_and(|v| v > 0. && v < 100.));
}

#[test]
fn reading_changes_nothing_and_stays_on_the_desktop() {
    let f = fixture();
    f.worker("claude", "queued", true);
    let before = f.st.store.change_count();
    read(&f.st).unwrap();
    assert_eq!(f.st.store.change_count(), before);
    assert!(!f.st.paths.data.join("verification").exists());
    assert!(!include_str!("../remote/dispatch.rs").contains("optimization_snapshot"));
}

#[test]
fn reasons_are_sentences() {
    let numbers = HashMap::from([("a", 4), ("b", 7)]);
    let says = |block: Value| explain(&block, &numbers);
    assert_eq!(says(json!({"reason":"dependencies","waiting_for":["a","b","gone"]})), "Waiting for T4, T7 and a removed worker to finish");
    assert_eq!(says(json!({"reason":"parallel_limit","capacity":{"limit":"project_cap","max_parallel":3}})), "The project is at its limit of 3 parallel workers");
    assert_eq!(says(json!({"reason":"provider_limit","capacity":{"limit":"provider_cap","provider":"codex","provider_cap":2}})), "The project is at its limit of 2 Codex workers");
    assert_eq!(says(json!({"reason":"file_conflict","owner":"a","path":"."})), "T4 has the whole repository reserved");
    assert_eq!(says(json!({"reason":"unavailable_checks"})), "Unavailable checks");
    assert_eq!(says(json!({"reason":"It has no account"})), "It has no account");
}
