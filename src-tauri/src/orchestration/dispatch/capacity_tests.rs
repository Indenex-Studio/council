//! Which saved worker states hold planner slots and files, and how a block explains itself.
//! Everything is a stored record at a fixed time: no provider, process, network or waiting.
use super::*;
use crate::{
    backends::BackendKind,
    paths::Paths,
    projects::{autopilot, web_turns},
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
    world_in(tempfile::tempdir().unwrap(), Store::in_memory().unwrap(), limit)
}

/// Like [`world`], with a database file that [`World::reopened`] can open again.
fn saved_world(limit: u64) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("saved.db")).unwrap();
    world_in(dir, store, limit)
}

fn world_in(dir: tempfile::TempDir, store: Store, limit: u64) -> World {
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

    fn message(&self, t: &Thread, status: &str, ago: i64) -> crate::store::Item {
        let i = self.st.store.add_item(&t.id, "user", "Council", "Secret message", None, Some(status), None).unwrap();
        self.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![i.id, self.now - ago]).unwrap();
        i
    }

    fn verdict(&self, t: &Thread, sha: &str, passed: bool) {
        self.st.store.add_item(&t.id, "review", "Reviewer", "Secret finding",
            Some(&json!({"passed":passed,"commit":sha,"expected_sha":sha,"by_thread":"r"})),
            Some(if passed { "passed" } else { "failed" }), None).unwrap();
    }

    /// The branch was just read with this head, first seen `ago`. Its commit marks `turn` finished.
    fn push(&self, t: &Thread, sha: &str, turn: Option<i64>, ago: i64) {
        self.action(t, sha, "seen", ago);
        if let Some(turn) = turn {
            self.action(t, sha, "marked", ago);
            self.st.store.conn().execute("UPDATE autopilot_actions SET detail=?3 WHERE thread_id=?1 AND sha=?2 AND action='marked'",
                params![t.id, sha, turn.to_string()]).unwrap();
        }
        self.read(t, Some(sha), 0);
    }

    /// Everything recorded about this session happened `by` earlier.
    fn ages(&self, t: &Thread, by: i64) {
        let c = self.st.store.conn();
        c.execute("UPDATE threads SET started_at=started_at-?2 WHERE id=?1", params![t.id, by]).unwrap();
        c.execute("UPDATE thread_items SET created_at=created_at-?2 WHERE thread_id=?1", params![t.id, by]).unwrap();
        c.execute("UPDATE autopilot_actions SET created_at=created_at-?2 WHERE thread_id=?1 AND action NOT IN ('read','heard')", params![t.id, by]).unwrap();
    }

    fn declares(&self, t: &Thread, facts: Value) {
        self.st.store.conn().execute("UPDATE orchestration_tasks SET body=?2 WHERE id=?1", params![t.id, facts.to_string()]).unwrap();
    }

    /// What GitHub listed as changed on the branch at `sha`.
    fn changed(&self, t: &Thread, sha: &str, files: &[&str]) {
        self.action(t, sha, "files", 0);
        self.st.store.conn().execute("UPDATE autopilot_actions SET detail=?3 WHERE thread_id=?1 AND sha=?2 AND action='files'",
            params![t.id, sha, json!(files).to_string()]).unwrap();
    }

    /// The branch and the check-ins were read, `ago` before now.
    fn read(&self, t: &Thread, sha: Option<&str>, ago: i64) {
        self.action(t, "", "heard", ago);
        self.action(t, "", "read", ago);
        self.st.store.conn().execute("UPDATE autopilot_actions SET detail=?2 WHERE thread_id=?1 AND action='read'", params![t.id, sha]).unwrap();
    }

    /// The records of a message to a web session: `sent`, `failed`, or `sending` when nobody knows.
    fn send(&self, t: &Thread, status: &str, ago: i64) -> i64 {
        self.message(t, status, ago);
        let turn = web_turns::begin(&self.st.store, &t.id).unwrap();
        match status {
            "failed" => web_turns::fail(&self.st.store, &t.id, turn).unwrap(),
            _ => self.action(t, "", "messaged", ago),
        }
        turn
    }

    /// A web session whose push `x` marked its launch finished an hour ago.
    fn finished(&self, files: &str) -> Thread {
        let t = self.web(files, 5 * HOUR);
        self.push(&t, "x", Some(0), HOUR);
        t
    }

    /// `t` takes no slot any more, but nobody else gets its files.
    fn files_only(&self, t: &Thread, what: &str) {
        self.policy(json!({"max_parallel": 1}));
        assert_eq!(self.hold(&self.next("elsewhere")), None, "{what}: its slot is free");
        let b = self.block(&self.next("src/a/b"));
        assert_eq!((&b["reason"], &b["capacity"]["owner_state"], &b["capacity"]["owner_number"]),
            (&json!("file_conflict"), &json!("files_only"), &json!(t.number)), "{what}");
        assert_eq!((&b["capacity"]["files_only"], &b["capacity"]["uncertain"]), (&json!(1), &json!(0)), "{what}");
    }

    /// Council closed while this Codex cloud turn ran.
    fn interrupt(&self, t: &Thread) {
        self.st.store.conn().execute("UPDATE threads SET cloud_phase='sent',session_id='s',generation=1,started_at=?2,
            branch='codex/x',base='main',reserved_repo='org/demo' WHERE id=?1", params![t.id, self.now]).unwrap();
        self.st.store.mark_threads_interrupted().unwrap();
        assert!(self.st.store.thread(&t.id).unwrap().codex_interrupted());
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

    /// `t` alone keeps the only slot, and with a second slot it still keeps its files.
    fn reserved(&self, t: &Thread, next: &Thread, what: &str) {
        self.policy(json!({"max_parallel": 1}));
        let b = self.block(next);
        assert_eq!(b["reason"], "parallel_limit", "{what}");
        assert_eq!((&b["capacity"]["limit"], &b["capacity"]["uncertain_workers"]), (&json!("project_cap"), &json!([t.number])), "{what}");
        self.policy(json!({"max_parallel": 2}));
        let b = self.block(next);
        assert_eq!((&b["reason"], &b["capacity"]["owner_state"], &b["capacity"]["owner_number"]),
            (&json!("file_conflict"), &json!("uncertain"), &json!(t.number)), "{what}");
        self.policy(json!({"max_parallel": 1}));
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

/// Only the latest message's own number ends a session's work, however pushes, reads and
/// deliveries were timed.
#[test]
fn only_the_latest_messages_finish_releases_a_session() {
    type Change = fn(&World, &Thread);
    let cases: [(&str, bool, Change); 12] = [
        ("finished its only task", true, |_, _| {}),
        ("a newer unmarked push", false, |w, t| w.push(t, "y", None, 30 * MIN)),
        ("a message after the finish", false, |w, t| { w.send(t, "sent", 30 * MIN); }),
        ("the launch's trailer again after a message", false, |w, t| {
            w.send(t, "sent", 30 * MIN);
            w.push(t, "y", Some(0), 20 * MIN);
        }),
        ("one message, answered", true, |w, t| {
            w.send(t, "sent", 30 * MIN);
            w.push(t, "y", Some(1), 20 * MIN);
        }),
        ("two messages, one finish", false, |w, t| {
            w.send(t, "sent", 40 * MIN);
            w.send(t, "sent", 30 * MIN);
            w.push(t, "y", Some(1), 20 * MIN);
        }),
        ("two messages, the last one answered", true, |w, t| {
            w.send(t, "sent", 40 * MIN);
            w.send(t, "sent", 30 * MIN);
            w.push(t, "y", Some(2), 20 * MIN);
        }),
        // The push was read before the CLI returned, so its times look older than the delivery.
        ("an answer that was read before its delivery was recorded", true, |w, t| {
            w.send(t, "sent", 10 * MIN);
            w.push(t, "y", Some(1), 20 * MIN);
        }),
        ("a failed message, then its retry", false, |w, t| {
            w.send(t, "failed", 40 * MIN);
            w.send(t, "sent", 30 * MIN);
            w.push(t, "y", Some(1), 20 * MIN);
        }),
        ("a failed message, then its answered retry", true, |w, t| {
            w.send(t, "failed", 40 * MIN);
            w.send(t, "sent", 30 * MIN);
            w.push(t, "y", Some(2), 20 * MIN);
        }),
        ("only failed messages", true, |w, t| {
            w.send(t, "failed", 40 * MIN);
            w.send(t, "failed", 30 * MIN);
        }),
        ("a branch reset to an older marked head after a message", false, |w, t| {
            w.send(t, "sent", 40 * MIN);
            w.push(t, "y", Some(1), 30 * MIN);
            w.read(t, Some("x"), 0);
        }),
    ];
    for (what, ends, change) in cases {
        let w = world(1);
        let t = w.finished("src/a");
        change(&w, &t);
        let next = w.next("src/a");
        if ends {
            assert_eq!(w.hold(&next), None, "{what}");
        } else {
            w.reserved(&t, &next, what);
        }
    }
}

/// Nobody knows whether a cut-off send arrived. An answer to it, or to a later message, settles it.
#[test]
fn an_unresolved_send_holds_until_it_is_answered() {
    let w = world(1);
    let t = w.finished("src/a");
    let next = w.next("src/a");
    let turn = w.send(&t, "sending", 50 * MIN);
    w.reserved(&t, &next, "cut off");
    w.push(&t, "y", Some(0), 30 * MIN);
    w.reserved(&t, &next, "an older finish");
    w.push(&t, "z", Some(turn), 20 * MIN);
    assert_eq!(w.hold(&next), None, "it arrived and was finished");
    let later = w.send(&t, "sent", 10 * MIN);
    w.reserved(&t, &next, "new work");
    w.push(&t, "v", Some(later), 5 * MIN);
    assert_eq!(w.hold(&next), None);
    // The owner's own word always settles it.
    w.send(&t, "sending", MIN);
    w.reserved(&t, &next, "cut off again");
    w.st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?", [&t.id]).unwrap();
    assert_eq!(w.hold(&next), None);
}

/// Before messages were numbered, every one asked for the launch's trailer again. Such a finish
/// may answer any of them.
#[test]
fn a_finish_after_an_unnumbered_message_proves_nothing() {
    for (status, ends) in [("sent", false), ("sending", false), ("failed", true)] {
        let w = world(1);
        let t = w.finished("src/a");
        w.message(&t, status, 90 * MIN);
        let next = w.next("src/a");
        if ends {
            assert_eq!(w.hold(&next), None, "{status}");
        } else {
            w.reserved(&t, &next, status);
            let turn = w.send(&t, "sent", 30 * MIN);
            w.push(&t, "y", Some(turn), 20 * MIN);
            assert_eq!(w.hold(&next), None, "a numbered finish covers everything before it");
        }
    }
}

/// Without a finish trailer, a session that may still be working keeps its slot and files.
#[test]
fn unknown_web_sessions_keep_slots_and_files() {
    let unknown: [(&str, fn(&World, &Thread)); 5] = [
        ("launched days ago, never read", |_, _| {}),
        ("pushed only", |w, t| w.push(t, "x", None, 2 * HOUR)),
        ("pushed long ago and not read since", |w, t| {
            w.push(t, "x", None, 40 * HOUR);
            w.read(t, Some("x"), 40 * HOUR);
        }),
        ("a message, then an escalation of the push before it", |w, t| {
            w.push(t, "x", None, 2 * HOUR);
            w.send(t, "sent", HOUR);
            w.action(t, "x", "escalate", 30 * MIN);
        }),
        ("finish claim cut off before it was recorded", |w, t| {
            w.push(t, "x", Some(0), HOUR);
            w.st.store.conn().execute("UPDATE autopilot_actions SET completed=0 WHERE action='marked'", []).unwrap();
        }),
    ];
    for (what, change) in unknown {
        let w = world(1);
        let t = w.web("src/a", 72 * HOUR);
        change(&w, &t);
        w.reserved(&t, &w.next("src/a"), what);
    }
}

/// Hours of silence, a quiet push or an escalation free the slot for other work (PR 87), but they
/// never prove an end: for a day the files stay with the session.
#[test]
fn silent_web_sessions_keep_only_their_files() {
    let silent: [(&str, fn(&World, &Thread)); 5] = [
        ("silent for hours with the branch read just now", |w, t| w.read(t, None, 0)),
        ("silent for hours after a push", |w, t| w.push(t, "x", None, 9 * HOUR)),
        ("silent for hours after a cut-off send", |w, t| {
            w.send(t, "sending", 9 * HOUR);
            w.read(t, None, 0);
        }),
        ("a quiet checkpoint", |w, t| {
            w.push(t, "x", None, 4 * HOUR);
            w.action(t, "x", "quiet", HOUR);
        }),
        ("reviewed and escalated", |w, t| {
            w.push(t, "x", None, 2 * HOUR);
            w.verdict(t, "x", false);
            w.action(t, "x", "escalate", HOUR);
        }),
    ];
    for (what, change) in silent {
        let w = world(1);
        let t = w.web("src/a", 12 * HOUR);
        change(&w, &t);
        w.files_only(&t, what);
        // A day after its last sign it holds nothing, whether or not it ever finished.
        w.ages(&t, 24 * HOUR);
        assert_eq!(w.hold(&w.next("src/a")), None, "{what}");
        // A message to it is work again.
        w.send(&t, "sent", 0);
        w.reserved(&t, &w.next("src/a"), what);
    }
}

/// Dec 26 2026: 0 of 3 slots in use, and T438, which declared no files, kept four queued workers
/// waiting for days. It had pushed three files, then got messages without a number.
#[test]
fn silent_work_never_holds_the_whole_project() {
    for (passed, declared) in [(None, json!({})), (Some(true), json!({})), (Some(false), json!({})), (None, json!({"files": ["."]}))] {
        let w = world(3);
        let t = w.web("-", 6 * HOUR);
        w.declares(&t, declared);
        w.message(&t, "sent", 6 * HOUR - MIN);
        w.push(&t, "x", Some(0), 5 * HOUR);
        if let Some(p) = passed { w.verdict(&t, "x", p); }
        let (same, other, folder) = (w.next("pilot/rust_cases.py"), w.next("scripts/proof.py"), w.next("pilot"));
        let whole = w.next("-");
        w.declares(&whole, json!({"risk": "routine"}));
        // Not listed yet: nothing says what it wrote.
        for n in [&same, &other, &folder, &whole] {
            assert_eq!(w.hold(n), None, "{passed:?}");
        }
        w.changed(&t, "x", &["pilot/rust_cases.py", "pilot/evidence/rust.json"]);
        assert_eq!(w.hold(&same).as_deref(), Some("file_conflict"));
        assert_eq!(w.hold(&folder).as_deref(), Some("file_conflict"));
        assert_eq!(w.block(&same)["capacity"]["owner_state"], "files_only");
        // Unrelated work goes on, and so does work that can't say what it writes.
        assert_eq!((w.hold(&other), w.hold(&whole)), (None, None));
        w.ages(&t, 24 * HOUR);
        assert_eq!((w.hold(&same), w.hold(&folder)), (None, None), "{passed:?}");
        // While it works, it holds the project again: nobody knows what it writes next.
        w.send(&t, "sent", 0);
        for n in [&same, &other, &whole] {
            assert_eq!(w.hold(n).as_deref(), Some("file_conflict"));
        }
    }
}

/// What the branch really changed counts, not what was declared, and only at the newest head.
#[test]
fn silent_work_holds_what_its_branch_changed() {
    let w = world(3);
    let t = w.web("src", 9 * HOUR);
    w.push(&t, "x", None, 8 * HOUR);
    let (a, b) = (w.next("src/a.rs"), w.next("src/b.rs"));
    let held = || (w.hold(&a).is_some(), w.hold(&b).is_some());
    assert_eq!(held(), (true, true), "not listed: what it declared");
    w.changed(&t, "x", &["src/a.rs"]);
    assert_eq!(held(), (true, false));
    w.push(&t, "y", None, 7 * HOUR);
    assert_eq!(held(), (true, true), "a newer head that is not listed yet");
    w.changed(&t, "y", &["src/b.rs"]);
    assert_eq!(held(), (false, true));
}

/// Work that Council can take for running keeps everything it reserved, and the conflict says
/// which side left its files out.
#[test]
fn running_work_keeps_the_project_and_the_conflict_says_why() {
    let w = world(3);
    let t = w.web("-", HOUR);
    w.declares(&t, json!({}));
    w.push(&t, "x", None, HOUR / 2);
    w.changed(&t, "x", &["src/a.rs"]);
    let next = w.next("docs");
    let b = w.block(&next);
    assert_eq!((&b["reason"], &b["capacity"]["owner_state"]), (&json!("file_conflict"), &json!("uncertain")));
    assert!(b["capacity"]["action"].as_str().unwrap().contains("reserves the whole project"), "{b}");
    w.declares(&t, json!({"files": ["src"]}));
    assert_eq!(w.hold(&next), None);
    w.declares(&next, json!({"risk": "routine"}));
    let b = w.block(&next);
    assert!(b["capacity"]["action"].as_str().unwrap().contains("This worker declared no files"), "{b}");
}

/// When every slot is genuinely reserved the block says so, without anything private in it.
#[test]
fn a_full_project_explains_its_reservations() {
    let w = world(14);
    let mut numbers: Vec<_> = (0..13).map(|n| w.web(&format!("secret/{n}"), HOUR).number).collect();
    numbers.sort_unstable();
    numbers.truncate(LISTED);
    w.worker(&w.project, "codex", true, "working", "secret/codex");
    w.finished("secret/finished");
    let next = w.next("next");
    let b = w.block(&next);
    let c = &b["capacity"];
    assert_eq!((&b["reason"], &c["limit"], &c["max_parallel"]), (&json!("parallel_limit"), &json!("project_cap"), &json!(14)));
    assert_eq!((&c["confirmed"], &c["uncertain"], &c["released_finished"]), (&json!(1), &json!(13), &json!(1)));
    assert_eq!(c["uncertain_workers"], json!(numbers));
    assert!(c["action"].as_str().unwrap().contains("mark_worker_done"));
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
}

/// A provider's limit is explained by that provider's own work and cap.
#[test]
fn a_provider_limit_counts_only_that_provider() {
    let w = world(5);
    w.policy(json!({"max_parallel": 5, "provider_caps": {"claude": 1, "codex": 3}}));
    let claude = w.next("next");
    // An uncertain Codex turn doesn't explain a Claude limit met by visible work.
    let t = w.worker(&w.project, "codex", true, "working", "src/codex");
    w.interrupt(&t);
    assert_eq!(w.hold(&claude), None);
    w.worker(&w.project, "claude", false, "working", "src/a");
    let b = w.block(&claude);
    let c = &b["capacity"];
    assert_eq!((&b["reason"], &c["limit"], &c["provider"], &c["provider_cap"]), (&json!("provider_limit"), &json!("provider_cap"), &json!("claude"), &json!(1)));
    assert_eq!((&c["confirmed"], &c["uncertain"], &c["uncertain_workers"]), (&json!(1), &json!(0), &json!([])));
    assert_eq!(c["action"], "Wait for a running worker to finish.");
    // The plan's own summary still covers the whole project.
    assert_eq!(w.plan(&claude)["capacity"]["uncertain"], 1);
    // Its own uncertain work does.
    let w = world(5);
    w.policy(json!({"max_parallel": 5, "provider_caps": {"claude": 1, "codex": 3}}));
    let t = w.web("src/a", HOUR);
    let c = &w.block(&w.next("next"))["capacity"];
    assert_eq!((&c["uncertain_workers"], &c["limit"]), (&json!([t.number]), &json!("provider_cap")));
    assert!(c["action"].as_str().unwrap().contains("mark_worker_done"));
    // No slots at all, set or left out of the map: nothing to wait for, whatever else runs.
    for caps in [json!({"claude": 0, "codex": 3}), json!({"codex": 3})] {
        for busy in [false, true] {
            let w = world(5);
            w.policy(json!({"max_parallel": 5, "provider_caps": caps}));
            if busy {
                w.worker(&w.project, "codex", true, "working", "src/codex");
                w.web("src/a", HOUR);
            }
            let b = w.block(&w.next("next"));
            let c = &b["capacity"];
            assert_eq!((&b["reason"], &c["limit"], &c["provider_cap"]), (&json!("provider_limit"), &json!("provider_paused"), &json!(0)));
            assert!(c["action"].as_str().unwrap().contains("waiting won't start it"));
        }
    }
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
    w.interrupt(&t);
    let b = w.block(&w.next("next"));
    assert_eq!((&b["capacity"]["uncertain"], &b["capacity"]["confirmed"]), (&json!(1), &json!(0)));
}

/// A Codex turn whose stream was lost never reports an end. After 45 silent minutes it gives up its
/// slot, in the project and on its account, but nobody else gets its files.
#[test]
fn a_lost_codex_turn_keeps_only_its_files_after_a_while() {
    use crate::projects::cloud_capacity;
    let lost = |w: &World, t: &Thread, ago: i64, progress: i64, state: &str| {
        let (at, last) = (w.now - ago, w.now - progress);
        let monitor = json!({"state":state,"since":last,"last_activity":last,"last_event":last,"transport_error":at,"disconnected":true,
            "disconnect":{"cause":"launcher_exit","at":at,"exit_code":1}});
        w.st.store.conn().execute("UPDATE threads SET cloud_phase='sent',session_id='s',generation=1,started_at=?2,
            branch='codex/x',base='main',reserved_repo='org/demo',cloud_monitor=?3 WHERE id=?1", params![t.id, last, monitor.to_string()]).unwrap();
    };
    for profile in ["edit_in_worktree", "read_only"] {
        let w = world(1);
        let t = w.worker(&w.project, "codex", true, "working", "src/a");
        w.st.store.conn().execute("UPDATE threads SET profile=?2,created_by='autopilot' WHERE id=?1", params![t.id, profile]).unwrap();
        // Recent progress or a recent loss: it may well still run.
        for (ago, progress) in [(MIN, 2 * MIN), (44 * MIN, 3 * HOUR)] {
            lost(&w, &t, ago, progress, "unknown");
            w.reserved(&t, &w.next("src/a/b"), "recently lost");
            assert_eq!(cloud_capacity::running(&w.st, &w.codex), 1);
        }
        lost(&w, &t, 46 * MIN, 50 * MIN, "unknown");
        assert_eq!(cloud_capacity::running(&w.st, &w.codex), 0);
        w.files_only(&t, profile);
        // A follow-up on its way is work again.
        let item = w.message(&t, "cloud_sending", 0);
        assert_eq!(cloud_capacity::running(&w.st, &w.codex), 1);
        assert_eq!(w.hold(&w.next("elsewhere")).as_deref(), Some("parallel_limit"));
        // Cut off by a restart, it may have arrived: the earlier loss doesn't free the slot.
        w.st.store.conn().execute("UPDATE thread_items SET status='cloud_uncertain' WHERE id=?1", [&item.id]).unwrap();
        assert_eq!(cloud_capacity::running(&w.st, &w.codex), 1);
        assert_eq!(w.hold(&w.next("elsewhere")).as_deref(), Some("parallel_limit"));
        w.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![item.id, w.now - 46 * MIN]).unwrap();
        w.files_only(&t, profile);
        // Nothing for a day: it holds no files either, however the monitor was restored.
        w.st.store.conn().execute("UPDATE thread_items SET created_at=?2 WHERE id=?1", params![item.id, w.now - 25 * HOUR]).unwrap();
        lost(&w, &t, 24 * HOUR, 25 * HOUR, "unknown");
        w.files_only(&t, profile);
        lost(&w, &t, 25 * HOUR, 26 * HOUR, "unknown");
        assert_eq!(w.hold(&w.next("src/a/b")), None);
    }
    // A live stream that is only silent still counts: Council will see it end.
    let w = world(1);
    let t = w.worker(&w.project, "codex", true, "working", "src/a");
    let at = w.now - 3 * HOUR;
    let live = json!({"state":"live","since":at,"last_activity":at,"last_event":at,"stream_generation":1,"disconnected":false});
    w.st.store.conn().execute("UPDATE threads SET cloud_phase='sent',session_id='s',generation=1,started_at=?2,cloud_monitor=?3 WHERE id=?1",
        params![t.id, at, live.to_string()]).unwrap();
    assert_eq!(cloud_capacity::running(&w.st, &w.codex), 1);
    assert_eq!(w.hold(&w.next("elsewhere")).as_deref(), Some("parallel_limit"));
}

/// Letting go of files says nothing about the work being finished.
#[test]
fn dependents_never_start_on_silence() {
    for age in [6, 23, 25, 24 * 30] {
        for files in [json!({}), json!({"files":["src/a"]})] {
            let w = world(3);
            let t = w.web("-", age * HOUR);
            w.declares(&t, files.clone());
            w.push(&t, "x", None, (age - 1) * HOUR);
            for changed in [false, true] {
                if changed { w.changed(&t, "x", &["src/a"]); }
                for dep in [json!({"dependencies":[t.id]}), json!({"dependencies":[t.id],"files":["docs"]}), json!({"dependencies":[t.id],"files":["src/a"]})] {
                    let n = w.next("-");
                    w.declares(&n, dep.clone());
                    assert_eq!(w.hold(&n).as_deref(), Some("dependencies"), "{age} {files} {dep}");
                    // transitive
                    let m = w.next("-");
                    w.declares(&m, json!({"dependencies":[n.id],"files":["zzz"]}));
                    assert_eq!(w.hold(&m).as_deref(), Some("dependencies"));
                }
            }
        }
    }
    // Codex: failed/stopped/working with a lost stream.
    for status in ["failed", "stopped", "working"] {
        for ago in [1, 26, 100] {
            let w = world(3);
            let t = w.worker(&w.project, "codex", true, status, "src/a");
            let m = json!({"state":"unknown","since":w.now-ago*HOUR,"disconnected":true,"disconnect":{"cause":"launcher_exit","at":w.now-ago*HOUR}});
            w.st.store.conn().execute("UPDATE threads SET session_id='s',cloud_phase='sent',cloud_monitor=?2 WHERE id=?1", params![t.id, m.to_string()]).unwrap();
            let n = w.next("-");
            w.declares(&n, json!({"dependencies":[t.id]}));
            assert_eq!(w.hold(&n).as_deref(), Some("dependencies"), "{status} {ago}");
            if status == "working" {
                let same = w.next("src/a");
                assert_eq!(w.hold(&same).is_some(), ago < 24, "{status} {ago}");
            }
        }
    }
}

impl World {
    /// The Codex cloud turn `t` of an accepted task, with this monitor.
    fn monitored(&self, t: &Thread, monitor: Value) {
        self.st.store.conn().execute("UPDATE threads SET cloud_phase='sent',session_id='s',generation=1,started_at=?2,
            branch='codex/x',base='main',reserved_repo='org/demo',cloud_monitor=?3 WHERE id=?1",
            params![t.id, self.now - 48 * HOUR, monitor.to_string()]).unwrap();
    }

    fn on_account(&self) -> usize {
        crate::projects::cloud_capacity::running(&self.st, &self.codex)
    }

    /// Council put another review in the place of `reviewer`, `ago` before now.
    fn replaced(&self, target: &Thread, reviewer: &Thread, ago: i64) {
        autopilot::web_session_read(&self.st.store, &target.id, None).unwrap();
        self.action(target, "x", &format!("lost:{}", reviewer.id), ago);
    }
}

/// Every way a monitor loses sight of its turn ends its slot at some point, not only a stream loss
/// with a recorded cause. Main kept each of these for good.
#[test]
fn every_lost_monitor_lets_go_of_its_slot() {
    type Lose = fn(&World, &Thread, i64);
    let cases: [(&str, Lose); 3] = [
        ("refused as busy", |w, t, at| w.monitored(t, json!({"state":"unknown","since":at,"last_activity":at,"last_busy":at,"disconnected":true}))),
        ("lost before causes were recorded", |w, t, at| w.monitored(t, json!({"state":"unknown","since":at,"last_event":at,"transport_error":at,"disconnected":true}))),
        // "Resume after a restart" is off, so nothing ever restores the monitor.
        ("cut off by a restart and not restored", |w, t, at| {
            w.monitored(t, json!({"state":"live","since":at,"last_activity":at,"last_event":at,"stream_generation":1,"disconnected":false}));
            w.st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?1", [&t.id]).unwrap();
            w.st.store.mark_threads_interrupted().unwrap();
            assert!(w.st.store.thread(&t.id).unwrap().codex_interrupted());
        }),
    ];
    for (what, lose) in cases {
        let w = world(1);
        let t = w.worker(&w.project, "codex", true, "working", "src/a");
        lose(&w, &t, w.now - 44 * MIN);
        assert_eq!(w.on_account(), 1, "{what}: it may well still run");
        w.reserved(&t, &w.next("src/a/b"), what);
        lose(&w, &t, w.now - 46 * MIN);
        assert_eq!(w.on_account(), 0, "{what}");
        w.files_only(&t, what);
        // A follow-up on its way is work again, whatever was lost before.
        let sent = w.message(&t, "cloud_sending", 0);
        assert_eq!((w.on_account(), w.hold(&w.next("elsewhere")).as_deref()), (1, Some("parallel_limit")), "{what}");
        w.st.store.conn().execute("DELETE FROM thread_items WHERE id=?1", [&sent.id]).unwrap();
        // Never an end: its dependents wait, and its files stay for a day.
        let after = w.next("-");
        w.declares(&after, json!({"dependencies":[t.id],"files":["docs"]}));
        assert_eq!(w.hold(&after).as_deref(), Some("dependencies"), "{what}");
        lose(&w, &t, w.now - 23 * HOUR);
        w.files_only(&t, what);
        lose(&w, &t, w.now - 25 * HOUR);
        assert_eq!(w.hold(&w.next("src/a/b")), None, "{what}");
    }
}

/// Resuming only the local monitor of a task that ended or was lost long ago is no work. The
/// project never counted it, but its account did, for good.
#[test]
fn a_resumed_monitor_is_not_a_running_task_for_good() {
    let w = world(1);
    let t = w.worker(&w.project, "codex", true, "working", "src/a");
    let watch = |ago: i64| w.monitored(&t, json!({"state":"unknown","since":w.now-ago,"last_event":w.now-ago,"passive":true,"disconnected":true}));
    watch(44 * MIN);
    assert_eq!(w.on_account(), 1, "it was heard from just now");
    watch(46 * MIN);
    assert_eq!(w.on_account(), 0);
    w.message(&t, "cloud_queued", 0);
    assert_eq!(w.on_account(), 1, "a message is on its way");
}

/// Council's own process still follows these: it will see them end, so silence frees nothing.
#[test]
fn turns_that_council_follows_keep_their_slot() {
    let w = world(1);
    let t = w.worker(&w.project, "codex", true, "working", "src/a");
    let at = w.now - 3 * HOUR;
    for monitor in [
        json!({"state":"live","since":at,"last_activity":at,"last_event":at,"stream_generation":1,"disconnected":false}),
        json!({"state":"connecting","since":at,"last_check":at,"disconnected":true}),
        // The first turn, without any sign yet.
        json!({"state":"stale","since":at,"last_check":at,"disconnected":true,"warned":true}),
        // A recovery that is still under way.
        json!({"state":"unknown","since":at,"disconnected":true,"recovery":{"deadline_ms":w.now+20_000,"timed_out":false,"manual":false,"generation":1,"session":"s","account":w.codex,"env":null}}),
    ] {
        w.monitored(&t, monitor.clone());
        assert_eq!(w.on_account(), 1, "{monitor}");
        assert_eq!(w.hold(&w.next("elsewhere")).as_deref(), Some("parallel_limit"), "{monitor}");
    }
}

/// A restart stops Council's monitors, not Codex. The account's running-task limit keeps counting
/// them until they have been silent for a while, as it does without a restart.
#[test]
fn a_restart_does_not_empty_the_account() {
    let w = world(3);
    w.st.settings.write().unwrap().cloud_task_limit = 2;
    for n in 0..2 {
        let t = w.worker(&w.project, "codex", true, "working", &format!("src/{n}"));
        w.monitored(&t, json!({"state":"live","since":w.now-MIN,"last_activity":w.now-MIN,"last_event":w.now-MIN,"stream_generation":1}));
    }
    let next = w.worker(&w.project, "codex", true, "queued", "next");
    let hold = || crate::projects::cloud_capacity::hold(&w.st, &next);
    assert!(hold().is_some_and(|r| r.contains("limit 2")));
    let ids = w.st.store.mark_threads_interrupted().unwrap();
    assert_eq!(ids.len(), 2);
    assert!(hold().is_some_and(|r| r.contains("limit 2")), "{:?}", hold());
    // Restored, and given up on at the deadline: still unknown.
    let restored = w.st.store.begin_codex_recovery(&w.st.store.thread(&ids[0]).unwrap(), w.now).unwrap();
    let (stopped, _) = w.st.store.expire_codex_recovery(&restored, w.now + 30_000).unwrap().unwrap();
    assert_eq!((stopped.status.as_str(), w.on_account()), ("stopped", 2));
    // The user settles one of them.
    w.st.store.conn().execute("UPDATE threads SET status='done' WHERE id=?1", [&ids[1]]).unwrap();
    assert_eq!((w.on_account(), hold()), (1, None));
    // Another account is never affected.
    let other = w.st.store.add_account(BackendKind::Codex, "c", Some(&w._dir.path().join("c"))).unwrap().id;
    assert_eq!(crate::projects::cloud_capacity::running(&w.st, &other), 0);
}

/// Incident of 26 Dec 2026: Council asks a lost review for its verdict, the launcher exits with
/// code 1 seconds later, and each of those exits is a fresh loss. Once Council has put another review in its
/// place, the lost one only stands in the way of that review and of unrelated work.
#[test]
fn a_replaced_review_keeps_no_project_slot() {
    let w = world(1);
    let target = w.worker(&w.project, "codex", true, "idle", "src/a");
    let review = w.worker(&w.project, "codex", true, "working", "-");
    w.st.store.conn().execute("UPDATE threads SET profile='read_only',created_by='autopilot' WHERE id=?1", [&review.id]).unwrap();
    w.declares(&review, json!({"review_of":target.id,"task_kind":"review"}));
    let exit = |ago: i64, item: &crate::store::Item| {
        let at = w.now - ago;
        w.monitored(&review, json!({"state":"unknown","since":at-MIN,"last_activity":at-MIN,"last_event":at-MIN,"transport_error":at,
            "disconnected":true,"disconnect":{"cause":"launcher_exit","at":at,"exit_code":1,"turn":format!("turn-{}", item.id),"item":item.id}}));
    };
    let next = w.next("docs");
    let question = |status: &str, ago: i64| w.asks(&review, status, ago);
    let asked = question("cloud_uncertain", 2 * MIN);
    exit(MIN, &asked);
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"), "nobody has taken its place");
    w.replaced(&target, &review, MIN / 2);
    assert_eq!(w.hold(&next), None);
    // Codex may still run it: the account's own limit goes on counting it.
    assert_eq!(w.on_account(), 1);
    // The limit itself stands.
    let other = w.worker(&w.project, "claude", false, "working", "src/b");
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"));
    w.st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&other.id]).unwrap();
    // Council's next question is on its way, then lost again. The lost one is settled first.
    w.st.store.conn().execute("UPDATE thread_items SET status='cloud_sent' WHERE id=?1", [&asked.id]).unwrap();
    let again = question("cloud_sending", 0);
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"));
    w.st.store.conn().execute("UPDATE thread_items SET status='cloud_uncertain' WHERE id=?1", [&again.id]).unwrap();
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"), "the exit on record is another message's");
    exit(0, &again);
    assert_eq!(w.hold(&next), None);
    // Someone gave it new work since: that isn't what was replaced.
    let item = w.st.store.add_item(&review.id, "user", "Coordinator", "Look at the tests too", None, Some("cloud_sent"), None).unwrap();
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"));
    w.st.store.conn().execute("DELETE FROM thread_items WHERE id=?1", [&item.id]).unwrap();
    // A stream that came back is seen to its end, and that end is the last word.
    w.monitored(&review, json!({"state":"live","since":w.now,"last_activity":w.now,"last_event":w.now,"stream_generation":1,"disconnected":false}));
    assert_eq!(w.hold(&next).as_deref(), Some("parallel_limit"));
    w.monitored(&review, json!({"state":"completed","since":w.now,"last_event":w.now,"disconnected":true}));
    w.st.store.conn().execute("UPDATE threads SET status='idle' WHERE id=?1", [&review.id]).unwrap();
    assert_eq!((w.hold(&next), w.on_account()), (None, 0));
}

/// Only a review gives up its place that way. A writer may still push.
#[test]
fn a_lost_writer_is_never_taken_for_a_replaced_review() {
    let w = world(1);
    let t = w.worker(&w.project, "codex", true, "working", "src/a");
    let at = w.now - MIN;
    w.monitored(&t, json!({"state":"unknown","since":at,"transport_error":at,"disconnected":true,"disconnect":{"cause":"launcher_exit","at":at,"exit_code":1}}));
    w.replaced(&t, &t, 0);
    w.reserved(&t, &w.next("src/a"), "a writer");
}

impl World {
    /// Council closed and opened its database again. What it was running counts as interrupted.
    fn reopened(self) -> World {
        let World { _dir, st, project, claude, codex, now } = self;
        let settings = st.settings();
        drop(st);
        let store = Store::open(&_dir.path().join("saved.db")).unwrap();
        store.mark_threads_interrupted().unwrap();
        let st = AppState::new(Paths::under(_dir.path()), store, settings);
        World { _dir, st, project, claude, codex, now }
    }

    /// A cloud review by Codex of `target`, at work.
    fn review_of(&self, target: &Thread) -> Thread {
        let r = self.worker(&self.project, "codex", true, "working", "-");
        self.st.store.conn().execute("UPDATE threads SET profile='read_only',created_by='autopilot' WHERE id=?1", [&r.id]).unwrap();
        self.declares(&r, json!({"review_of":target.id,"task_kind":"review"}));
        self.st.store.thread(&r.id).unwrap()
    }

    fn says(&self, t: &Thread, label: &str, status: &str, ago: i64) -> crate::store::Item {
        let i = self.message(t, status, ago);
        self.st.store.conn().execute("UPDATE thread_items SET label=?2 WHERE id=?1", params![i.id, label]).unwrap();
        i
    }

    /// Council's own question to a lost review.
    fn asks(&self, t: &Thread, status: &str, ago: i64) -> crate::store::Item {
        let i = self.message(t, status, ago);
        self.st.store.conn().execute("UPDATE thread_items SET text=?2 WHERE id=?1", params![i.id, autopilot::ASK_VERDICT]).unwrap();
        i
    }

    fn exited(&self, ago: i64, turn: &str, item: Option<&str>) -> Value {
        let at = self.now - ago;
        json!({"state":"unknown","since":at-MIN,"last_check":at-1000,"last_event":at-MIN,"transport_error":at,"disconnected":true,
            "disconnect":{"cause":"launcher_exit","at":at,"exit_code":1,"turn":turn,"item":item}})
    }
}

/// Review finding: a busy refusal is news of the turn that was lost before it, because only a
/// running turn refuses. The old loss alone took the account, the slot and the files away.
#[test]
fn a_fresh_refusal_keeps_what_an_older_loss_would_release() {
    let busy = |w: &World, ago: i64| {
        let mut m = w.exited(3 * HOUR, "old", None);
        m["last_check"] = json!(w.now - ago - 1000);
        m["last_busy"] = json!(w.now - ago);
        m
    };
    for rejected in [true, false] {
        let mut w = saved_world(1);
        let t = w.worker(&w.project, "codex", true, "working", "src/a");
        w.monitored(&t, w.exited(3 * HOUR, "old", None));
        assert_eq!(w.on_account(), 0, "only the old loss");
        w.files_only(&t, "only the old loss");
        if rejected { w.message(&t, "cloud_rejected", 2 * HOUR); }
        w.monitored(&t, busy(&w, MIN));
        for when in ["now", "after a restart"] {
            assert_eq!(w.on_account(), 1, "{when}");
            w.reserved(&t, &w.next("src/a/b"), when);
            w = w.reopened();
        }
        // It is no reservation for good either.
        w.monitored(&t, busy(&w, 46 * MIN));
        assert_eq!(w.on_account(), 0);
        w.files_only(&t, "the refusal is old too");
    }
}

/// The same for a message that was cut off without an outcome of its own. It may have waited for
/// hours before Council sent it, so its age says nothing, and the loss on record is another turn's.
#[test]
fn a_follow_up_cut_off_just_now_counts_from_when_it_was_sent() {
    let w = saved_world(1);
    let t = w.worker(&w.project, "codex", true, "working", "src/a");
    w.says(&t, "Coordinator", "cloud_sending", 5 * HOUR);
    let mut m = w.exited(6 * HOUR, "old", None);
    m["state"] = json!("connecting");
    m["last_check"] = json!(w.now - MIN);
    w.monitored(&t, m);
    let w = w.reopened();
    assert_eq!(w.st.store.cloud_head(&t.id).unwrap().unwrap().status.as_deref(), Some("cloud_uncertain"));
    assert_eq!(w.on_account(), 1);
    w.reserved(&t, &w.next("src/a/b"), "sent a minute ago");
}

/// Review finding: Council can replace a review that it lost while the review's launcher still runs,
/// and that turn can still go on here. Only a recorded exit shows that the launcher is gone.
#[test]
fn a_replaced_review_keeps_its_slot_while_its_launcher_is_attached() {
    let w = saved_world(1);
    let target = w.worker(&w.project, "codex", true, "idle", "src/a");
    let review = w.review_of(&target);
    w.replaced(&target, &review, MIN);
    let held = |w: &World, what: &str| assert_eq!(w.hold(&w.next("docs")).as_deref(), Some("parallel_limit"), "{what}");
    let with = |mut m: Value, more: Value| {
        for (k, v) in more.as_object().unwrap() { m[k] = v.clone(); }
        m
    };
    let exited = w.exited(2 * MIN, "one", None);
    // The stream broke inside the turn, and the launcher is still being read.
    let mut broken = exited.clone();
    broken["disconnect"] = json!({"cause":"stream_error","at":w.now-2*MIN,"turn":"one"});
    // Its first turn, before any sign.
    let first = json!({"state":"connecting","since":w.now-HOUR,"last_check":w.now-HOUR,"disconnected":true});
    for (what, m) in [
        ("a broken stream", broken.clone()),
        ("no sign yet", first.clone()),
        ("no sign yet, silent for long", with(first, json!({"state":"stale","warned":true}))),
        // The exit on record belongs to an earlier turn than the one under way.
        ("connecting again", with(exited.clone(), json!({"state":"connecting"}))),
        ("a newer attempt", with(exited.clone(), json!({"last_check":w.now-MIN}))),
        ("a newer receipt", with(exited.clone(), json!({"receipt_turn":"two"}))),
        // Codex refused a message as busy since, so the review is still at work.
        ("a fresh refusal", with(exited.clone(), json!({"last_busy":w.now-MIN}))),
    ] {
        w.monitored(&review, m);
        held(&w, what);
        assert_eq!(w.on_account(), 1, "{what}");
    }
    w.monitored(&review, exited.clone());
    assert_eq!((w.hold(&w.next("docs")), w.on_account()), (None, 1), "its launcher exited");

    // Opened again and with its monitor restored, each says what it said before.
    for (m, free) in [(broken, false), (exited, true)] {
        let w = saved_world(1);
        let target = w.worker(&w.project, "codex", true, "idle", "src/a");
        let review = w.review_of(&target);
        w.replaced(&target, &review, MIN);
        w.monitored(&review, m);
        let w = w.reopened();
        w.st.store.begin_codex_recovery(&w.st.store.thread(&review.id).unwrap(), w.now).unwrap();
        assert_eq!((w.hold(&w.next("docs")).is_none(), w.on_account()), (free, 1));
    }
}

/// Review finding: a coordinator's message can wait from before the replacement and reach the review
/// after it. What counts is whose turn was lost and which message came last, not when it was written.
#[test]
fn a_replaced_review_that_got_new_work_keeps_its_slot() {
    const ASKED: &str = "Council's own question";
    // The messages in their order, by who sent them, all older than the replacement, and which one's turn was lost.
    type Messages = &'static [(&'static str, &'static str)];
    let cases: [(&str, Messages, Option<usize>, bool); 11] = [
        ("the first turn", &[], None, true),
        ("Council's question", &[(ASKED, "cloud_uncertain")], Some(0), true),
        ("work that ended before the question", &[("Coordinator", "cloud_sent"), (ASKED, "cloud_uncertain")], Some(1), true),
        ("the coordinator's turn", &[(ASKED, "cloud_acknowledged"), ("Coordinator", "cloud_uncertain")], Some(1), false),
        ("the coordinator's turn, settled by hand", &[("Coordinator", "cloud_acknowledged")], Some(0), false),
        ("a question after the coordinator's turn", &[("Coordinator", "cloud_acknowledged"), (ASKED, "cloud_uncertain")], Some(1), false),
        ("the exit is an older turn's", &[(ASKED, "cloud_acknowledged"), ("Coordinator", "cloud_sent")], Some(0), false),
        // The user can be named Council too. That is a name on a message, not where it came from.
        ("the turn of a user named Council", &[("Council", "cloud_uncertain")], Some(0), false),
        ("the same, settled by hand", &[("Council", "cloud_acknowledged")], Some(0), false),
        ("a question after that user's turn", &[("Council", "cloud_acknowledged"), (ASKED, "cloud_uncertain")], Some(1), false),
        ("that user's work ended before the question", &[("Council", "cloud_sent"), (ASKED, "cloud_uncertain")], Some(1), true),
    ];
    for (what, messages, lost, free) in cases {
        let mut w = saved_world(1);
        let target = w.worker(&w.project, "codex", true, "idle", "src/a");
        let review = w.review_of(&target);
        let sent: Vec<_> = messages.iter().map(|(from, status)| if *from == ASKED { w.asks(&review, status, HOUR) } else { w.says(&review, from, status, HOUR) }).collect();
        w.replaced(&target, &review, 10 * MIN);
        w.monitored(&review, w.exited(MIN, "last", lost.map(|n| sent[n].id.as_str())));
        assert_eq!((w.hold(&w.next("docs")).is_none(), w.on_account()), (free, 1), "{what}");
        w = w.reopened();
        w.st.store.begin_codex_recovery(&w.st.store.thread(&review.id).unwrap(), w.now).unwrap();
        assert_eq!((w.hold(&w.next("docs")).is_none(), w.on_account()), (free, 1), "{what}, after a restart");
    }
}
