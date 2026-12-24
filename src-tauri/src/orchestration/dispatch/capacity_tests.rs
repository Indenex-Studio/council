//! Which saved worker states hold planner slots and files, and how a block explains itself.
//! Everything is a stored record at a fixed time: no provider, process, network or waiting.
use super::*;
use crate::{
    backends::BackendKind,
    paths::Paths,
    projects::autopilot,
    settings::Settings,
    store::{now_ms, ProjectInput},
};

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;

struct World {
    _dir: tempfile::TempDir,
    st: AppState,
    project: String,
    claude: String,
    codex: String,
    now: i64,
}

fn world(limit: u64) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_memory().unwrap();
    let claude = store.add_account(BackendKind::Claude, "a", None).unwrap().id;
    let codex = store.add_account(BackendKind::Codex, "b", None).unwrap().id;
    let project = store.create_project(&ProjectInput { name: "One".into(), short: "one".into(), ..Default::default() }).unwrap().id;
    let st = AppState::new(Paths::under(dir.path()), store, Settings { max_workers: 4, ..Default::default() });
    let w = World { _dir: dir, st, project, claude, codex, now: now_ms() };
    w.policy(json!({"max_parallel": limit}));
    w
}

impl World {
    fn policy(&self, policy: Value) {
        ipc::set_state(&self.st, json!({"scope":"project","project_id":self.project,"policy":policy})).unwrap();
    }

    fn worker(&self, project: &str, backend: &str, cloud: bool, status: &str, files: &str) -> Thread {
        let account = if backend == "claude" { &self.claude } else { &self.codex };
        let t = self.st.store.insert_thread(project, "Secret title", "Secret task", backend, account, None,
            "edit_in_worktree", "user", "worker", cloud).unwrap();
        attach(&self.st.store, &t, &json!({"files":[files]})).unwrap();
        self.st.store.conn().execute("UPDATE threads SET status=?2 WHERE id=?1", params![t.id, status]).unwrap();
        self.st.store.thread(&t.id).unwrap()
    }

    /// A Claude web session that was launched `ago` before now.
    fn web(&self, files: &str, ago: i64) -> Thread {
        let t = self.worker(&self.project, "claude", true, "cloud_pending", files);
        self.st.store.conn().execute("UPDATE threads SET started_at=?2,session_id='session_secret' WHERE id=?1",
            params![t.id, self.now - ago]).unwrap();
        // Creates the table, then leaves only the rows a test writes.
        autopilot::web_session_read(&self.st.store, &t.id, None).unwrap();
        self.st.store.conn().execute("DELETE FROM autopilot_actions WHERE thread_id=?", [&t.id]).unwrap();
        self.st.store.thread(&t.id).unwrap()
    }

    fn action(&self, t: &Thread, sha: &str, action: &str, ago: i64) {
        self.st.store.conn().execute(
            "INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,?3,?4,1)",
            params![t.id, sha, action, self.now - ago]).unwrap();
    }

    fn message(&self, t: &Thread, status: &str, ago: i64) {
        let i = self.st.store.add_item(&t.id, "user", "Council", "Secret message", None, Some(status), None).unwrap();
        self.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![i.id, self.now - ago]).unwrap();
    }

    fn verdict(&self, t: &Thread, sha: &str, passed: bool) {
        self.st.store.add_item(&t.id, "review", "Reviewer", "Secret finding",
            Some(&json!({"passed":passed,"commit":sha,"expected_sha":sha,"by_thread":"r"})),
            Some(if passed { "passed" } else { "failed" }), None).unwrap();
    }

    /// A web session whose push `x` carried the finish trailer an hour ago.
    fn finished(&self, files: &str) -> Thread {
        let t = self.web(files, 5 * HOUR);
        self.action(&t, "x", "seen", HOUR);
        self.action(&t, "x", "marked", HOUR);
        self.action(&t, "", "read", MIN);
        t
    }

    /// The queued candidate, on files nobody else declares unless said otherwise.
    fn next(&self, files: &str) -> Thread {
        self.worker(&self.project, "claude", true, "queued", files)
    }

    fn hold(&self, t: &Thread) -> Option<String> {
        hold(&self.st, t).unwrap()
    }

    fn plan(&self, t: &Thread) -> Value {
        snapshot(&self.st, t).unwrap().unwrap()
    }

    fn block(&self, t: &Thread) -> Value {
        self.plan(t)["blocked"].as_array().unwrap().iter().find(|b| b["id"] == t.id).unwrap().clone()
    }
}

/// The incident: a queued worker met `parallel_limit` beside 14 `cloud_pending` records whose work
/// was reviewed, escalated, or had a correction refused before it reached the session.
#[test]
fn fourteen_finished_web_sessions_hold_no_slot() {
    let w = world(1);
    for n in 0..14 {
        let t = w.finished(&format!("done/{n}"));
        match n % 3 {
            0 => w.verdict(&t, "x", true),
            1 => {
                w.verdict(&t, "x", false);
                w.message(&t, "failed", MIN);
            }
            _ => w.action(&t, "x", "escalate", MIN),
        }
    }
    let next = w.next("next");
    assert_eq!(w.hold(&next), None);
    let c = &w.plan(&next)["capacity"];
    assert_eq!((&c["released_finished"], &c["uncertain"], &c["confirmed"]), (&json!(14), &json!(0), &json!(0)));
}

/// A finish belongs to one push. What the session was given or pushed after it is new work, even
/// when Council records something about the old push later still.
#[test]
fn a_finish_for_older_work_releases_nothing() {
    let newer: [(&str, fn(&World, &Thread)); 4] = [
        ("a checkpoint read while the old push was being judged", |w, t| {
            w.action(t, "y", "seen", 30 * MIN);
            w.action(t, "x", "marked", 20 * MIN);
        }),
        ("the same for a push judged by its quiet period", |w, t| {
            w.action(t, "y", "seen", 30 * MIN);
            w.action(t, "x", "quiet", 20 * MIN);
        }),
        ("a message, then an escalation of the old push", |w, t| {
            w.message(t, "sent", 30 * MIN);
            w.action(t, "x", "escalate", 20 * MIN);
        }),
        ("a retried message, then an escalation of the old push", |w, t| {
            w.message(t, "failed", 2 * HOUR);
            w.action(t, "", "messaged", 30 * MIN);
            w.action(t, "x", "escalate", 20 * MIN);
        }),
    ];
    for (what, change) in newer {
        let w = world(1);
        let t = w.finished("src/a");
        let next = w.next("src/a");
        assert_eq!(w.hold(&next), None, "{what}: finished first");
        change(&w, &t);
        assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"), "{what}");
        w.policy(json!({"max_parallel": 2}));
        assert_eq!(w.hold(&next).as_deref(), Some("file_conflict"), "{what}: its files stay reserved");
        // Judging the newest push does release it.
        w.action(&t, "z", "seen", 10 * MIN);
        w.action(&t, "z", "marked", 9 * MIN);
        assert_eq!(w.hold(&next), None, "{what}: finished again");
    }
}

/// Age, a push, a verdict on a checkpoint or an unanswered delivery never prove an end.
#[test]
fn unknown_web_sessions_keep_slots_and_files() {
    let unknown: [(&str, fn(&World, &Thread)); 6] = [
        ("launched days ago, never read", |_, _| {}),
        ("pushed only", |w, t| w.action(t, "x", "seen", 2 * HOUR)),
        ("pushed long ago and not read since", |w, t| {
            w.action(t, "x", "seen", 40 * HOUR);
            w.action(t, "", "read", 40 * HOUR);
        }),
        ("reviewed but never judged finished", |w, t| {
            w.action(t, "x", "seen", HOUR);
            w.verdict(t, "x", true);
        }),
        ("message delivery unconfirmed", |w, t| {
            w.action(t, "x", "seen", 2 * HOUR);
            w.action(t, "x", "marked", 2 * HOUR);
            w.message(t, "sending", HOUR);
        }),
        ("finish claim cut off before it was recorded", |w, t| {
            w.action(t, "x", "seen", HOUR);
            w.action(t, "x", "marked", HOUR);
            w.st.store.conn().execute("UPDATE autopilot_actions SET completed=0 WHERE action='marked'", []).unwrap();
        }),
    ];
    for (what, change) in unknown {
        let w = world(1);
        let t = w.web("src/a", 72 * HOUR);
        change(&w, &t);
        let next = w.next("src/a");
        let b = w.block(&next);
        assert_eq!(b["reason"], "parallel_limit", "{what}");
        assert_eq!((&b["capacity"]["limit"], &b["capacity"]["uncertain_workers"]), (&json!("project_cap"), &json!([t.number])), "{what}");
        w.policy(json!({"max_parallel": 2}));
        let b = w.block(&next);
        assert_eq!((&b["reason"], &b["capacity"]["owner_state"], &b["capacity"]["owner_number"]),
            (&json!("file_conflict"), &json!("uncertain"), &json!(t.number)), "{what}");
    }
}

/// Autopilot releases a session whose branch was read hours after its last activity. That policy
/// stays, and the diagnosis doesn't call it finished.
#[test]
fn a_silence_release_is_reported_apart_from_finished_work() {
    for escalated in [false, true] {
        let w = world(1);
        let t = w.finished("src/a");
        w.message(&t, "sent", 4 * HOUR);
        w.action(&t, "x", "seen", 5 * HOUR);
        w.action(&t, "x", "marked", 5 * HOUR);
        if escalated {
            w.action(&t, "x", "escalate", MIN);
        }
        let next = w.next("next");
        assert_eq!(w.hold(&next), None);
        let c = &w.plan(&next)["capacity"];
        assert_eq!((&c["released_silent"], &c["released_finished"]), (&json!(1), &json!(0)));
        // The limit is the one autopilot uses.
        w.action(&t, "", "read", 4 * HOUR - WEB_SILENT_MS);
        assert!(!autopilot::web_session_active(&w.st.store, &t).unwrap());
        assert_eq!(w.hold(&next), None);
        w.action(&t, "", "read", 4 * HOUR - WEB_SILENT_MS + 1);
        assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"));
        assert_eq!(autopilot::web_session_active(&w.st.store, &t).unwrap(), !escalated);
    }
}

/// When every slot is genuinely reserved the block says so, without anything private in it.
#[test]
fn a_full_project_explains_its_reservations() {
    let w = world(14);
    let mut numbers: Vec<_> = (0..13).map(|n| w.web(&format!("secret/{n}"), HOUR).number).collect();
    numbers.truncate(LISTED);
    w.worker(&w.project, "codex", true, "working", "secret/codex");
    w.finished("secret/finished");
    let next = w.next("next");
    let b = w.block(&next);
    let c = &b["capacity"];
    assert_eq!((&b["reason"], &c["limit"], &c["max_parallel"]), (&json!("parallel_limit"), &json!("project_cap"), &json!(14)));
    assert_eq!((&c["confirmed"], &c["uncertain"], &c["released_finished"]), (&json!(1), &json!(13), &json!(1)));
    assert_eq!(c["uncertain_workers"], json!(numbers));
    assert!(c["action"].as_str().unwrap().contains("mark the finished ones done"));
    let text = c.to_string();
    for private in ["Secret", "secret", w.claude.as_str(), w.codex.as_str(), w.project.as_str()] {
        assert!(!text.contains(private), "{text}");
    }
    // The reason codes and the error that callers match on are unchanged.
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"));
    let e = check(&w.plan(&next), &next).unwrap_err();
    assert!(held(&e));
    let blocks: Value = serde_json::from_str(&e.downcast_ref::<Held>().unwrap().0).unwrap();
    assert!(blocks.as_array().unwrap().iter().any(|b| b["id"] == next.id && b["reason"] == "parallel_limit" && b["capacity"] == *c));
}

#[test]
fn each_cap_is_named_and_enforced() {
    // The project's own limit, met by turns Council can see.
    let w = world(2);
    for n in 0..2 {
        w.worker(&w.project, "claude", false, "working", &format!("local/{n}"));
    }
    let next = w.next("next");
    let c = &w.block(&next)["capacity"];
    assert_eq!((&c["limit"], &c["confirmed"], &c["uncertain"]), (&json!("project_cap"), &json!(2), &json!(0)));
    assert_eq!(c["action"], "Wait for a running worker to finish.");
    w.policy(json!({"max_parallel": 3}));
    assert_eq!(w.hold(&next), None);
    // An owner's pause holds with nothing running.
    let w = world(0);
    let next = w.next("next");
    assert_eq!(w.block(&next)["capacity"]["limit"], "paused");
    // The profile's default counts when no limit is set.
    let w = world(1);
    w.policy(json!({"profile": "quality"}));
    let next = w.next("next");
    assert_eq!(w.plan(&next)["capacity"]["max_parallel"], 2);
    // A provider's cap.
    w.policy(json!({"max_parallel": 5, "provider_caps": {"claude": 1, "codex": 1}}));
    w.web("src/a", HOUR);
    let b = w.block(&next);
    assert_eq!((&b["reason"], &b["capacity"]["limit"], &b["capacity"]["uncertain"]), (&json!("provider_limit"), &json!("provider_cap"), &json!(1)));
}

/// Another project's cloud work never counts here. Its local work counts only against this
/// computer, and only for a local candidate.
#[test]
fn unrelated_cloud_and_local_work_uses_only_the_local_limit() {
    let w = world(1);
    let other = w.st.store.create_project(&ProjectInput { name: "Two".into(), short: "two".into(), ..Default::default() }).unwrap().id;
    for _ in 0..14 {
        w.worker(&other, "claude", true, "cloud_pending", "next");
    }
    let cloud = w.next("next");
    let local = w.worker(&w.project, "claude", false, "queued", "next");
    assert_eq!((w.hold(&cloud), w.hold(&local)), (None, None));
    for _ in 0..4 {
        w.worker(&other, "codex", false, "working", "next");
    }
    assert_eq!(w.hold(&cloud), None);
    let b = w.block(&local);
    let c = &b["capacity"];
    assert_eq!((&b["reason"], &c["limit"]), (&json!("parallel_limit"), &json!("local_workers")));
    assert_eq!((&c["local_running"], &c["max_workers"], &c["max_parallel"], &c["confirmed"], &c["uncertain"]),
        (&json!(4), &json!(4), &json!(1), &json!(0), &json!(0)));
}

#[test]
fn a_conflict_names_a_running_owner() {
    let w = world(3);
    let owner = w.worker(&w.project, "claude", false, "waiting_for_you", "src/a");
    w.web("docs", HOUR);
    let b = w.block(&w.next("src/a/b"));
    let c = &b["capacity"];
    assert_eq!((&b["reason"], &b["owner"], &c["limit"]), (&json!("file_conflict"), &json!(owner.id), &json!("files")));
    assert_eq!((&c["owner_number"], &c["owner_state"]), (&json!(owner.number), &json!("confirmed")));
    assert_eq!(c["action"], "Wait for a running worker to finish.");
    assert_eq!(w.hold(&w.next("other")), None);
}

/// Ended turns hold nothing. An unconfirmed Codex turn does, whatever its local status says.
#[test]
fn terminal_states_release_and_interrupted_codex_turns_do_not() {
    for (backend, cloud) in [("claude", false), ("claude", true), ("codex", true)] {
        let w = world(1);
        for status in ["done", "failed", "stopped", "idle", "queued"] {
            w.worker(&w.project, backend, cloud, status, "src/a");
        }
        let next = w.next("src/a");
        assert_eq!(w.hold(&next), None, "{backend} {cloud}");
    }
    let w = world(1);
    let t = w.worker(&w.project, "codex", true, "working", "src/a");
    w.st.store.conn().execute("UPDATE threads SET cloud_phase='sent',session_id='s',generation=1,started_at=?2,
        branch='codex/x',base='main',reserved_repo='org/demo' WHERE id=?1", params![t.id, w.now]).unwrap();
    w.st.store.mark_threads_interrupted().unwrap();
    assert!(w.st.store.thread(&t.id).unwrap().codex_interrupted());
    let b = w.block(&w.next("next"));
    assert_eq!((&b["capacity"]["uncertain"], &b["capacity"]["confirmed"]), (&json!(1), &json!(0)));
}
