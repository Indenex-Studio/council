//! `list_workers` in a project with a long history.
use super::*;
use crate::mcp::{tools, Grant, Owner};
use rusqlite::params;
use std::time::{Duration, Instant};

/// How a made-up project is laid out. [`HEARTHWOOD`] has the numbers of a real one.
struct Shape {
    codex: usize,
    queued: usize,
    /// Local workers whose worktree is still there, and those whose worktree is gone.
    worktrees: usize,
    gone: usize,
    other: usize,
    events: usize,
    event_bytes: usize,
    files: usize,
}

const HEARTHWOOD: Shape = Shape { codex: 485, queued: 33, worktrees: 143, gone: 71, other: 427, events: 150, event_bytes: 2_000, files: 1_500 };

struct Big {
    st: Arc<AppState>,
    project: Project,
    _dir: tempfile::TempDir,
}

fn big(shape: &Shape) -> Big {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| git::git(&repo, args).unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    for n in 0..shape.files {
        let folder = repo.join(format!("src/{}", n / 50));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{n}.txt")), format!("{n}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    let store = Store::open(&dir.path().join("big.db")).unwrap();
    let account = store.add_account(BackendKind::Codex, "Codex", None).unwrap();
    let project = store.create_project(&ProjectInput { name: "Big".into(), short: "big".into(), repo_path: Some(repo.to_string_lossy().into_owned()), base_branch: Some("main".into()), ..Default::default() }).unwrap();
    let make = |title: &str, backend: &str, profile: &str, by: &str| store.create_thread(&project.id, title, "-", backend, &account.id, None, profile, by).unwrap().id;
    let set = |id: &str, status: &str, cloud: bool, session: Option<&str>| {
        store.conn().execute(
            "UPDATE threads SET status=?2, cloud=?3, session_id=?4, generation=?5, cloud_phase=CASE WHEN ?4 IS NULL THEN cloud_phase ELSE 'sent' END, started_at=CASE WHEN ?2='queued' THEN NULL ELSE 1 END WHERE id=?1",
            params![id, status, cloud, session, session.is_some() as i64]).unwrap();
    };
    let pad = "x".repeat(shape.event_bytes);
    for n in 0..shape.codex {
        let id = make(&format!("Codex {n}"), "codex", "edit_in_worktree", "coordinator");
        let session = format!("session-{n}");
        set(&id, match n % 40 { 0 => "working", 1 => "idle", 2 => "stopped", 3 => "failed", _ => "done" }, true, Some(&session));
        let mut lines = vec![json!({"type": "thread.started", "thread_id": session}).to_string()];
        lines.extend((1..shape.events).map(|i| json!({"type": "item.completed", "item": {"id": i, "type": "command_execution", "text": pad}}).to_string()));
        store.add_events("thread", &id, &lines).unwrap();
    }
    for n in 0..shape.queued {
        let id = make(&format!("Queued {n}"), "codex", "edit_in_worktree", "coordinator");
        set(&id, "queued", true, None);
        store.conn().execute("INSERT INTO deliveries(thread_id,created_at) VALUES(?1,1)", [&id]).unwrap();
    }
    for n in 0..shape.worktrees + shape.gone {
        let id = make(&format!("Local {n}"), "claude", "edit_in_worktree", "coordinator");
        set(&id, match n % 20 { 0 => "idle", 1 => "stopped", _ => "done" }, false, None);
        let (branch, wt) = (format!("claude/big-{n}"), dir.path().join(format!("wt/{n}")));
        if n < shape.worktrees {
            git(&["worktree", "add", "-q", "-b", &branch, wt.to_str().unwrap(), "main"]);
        }
        store.conn().execute("UPDATE threads SET branch=?2, base='main', worktree_path=?3 WHERE id=?1", params![id, branch, wt.to_str()]).unwrap();
    }
    for n in 0..shape.other {
        let id = make(&format!("Reader {n}"), "claude", "read_only", "coordinator");
        set(&id, "done", false, None);
    }
    let st = Arc::new(AppState::new(Paths::under(dir.path()), store, Settings::default()));
    Big { st, project, _dir: dir }
}

impl Big {
    async fn list(&self, args: serde_json::Value) -> String {
        let grant = Grant { owner: Owner::Coordinator, project_id: self.project.id.clone(), thread_id: "fixture".into() };
        tools::call(&self.st, &grant, "list_workers", &args).await.unwrap()
    }
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

fn numbers(list: &serde_json::Value) -> Vec<i64> {
    list["workers"].as_array().unwrap().iter().map(|w| w["number"].as_i64().unwrap()).collect()
}

/// Codex 1 to 41 (all done but 1 to 4 and 41), queued 42, local 43 (idle) to 46.
const SMALL: Shape = Shape { codex: 41, queued: 1, worktrees: 3, gone: 1, other: 0, events: 3, event_bytes: 10, files: 1 };

#[tokio::test(flavor = "multi_thread")]
async fn the_plain_list_leaves_finished_workers_out_and_says_how_to_find_them() {
    let b = big(&SMALL);
    let list = json(&b.list(json!({})).await);
    assert_eq!(numbers(&list), [1, 2, 3, 4, 41, 42, 43, 44]);
    assert_eq!(list["left_out"]["finished"], 38);
    assert!(list["left_out"]["how"].as_str().unwrap().contains("finished=true"));
    // What each worker says is unchanged.
    let worker = |n: i64| list["workers"].as_array().unwrap().iter().find(|w| w["number"] == n).unwrap().clone();
    assert_eq!(worker(43)["delivery"], json!({"uncommitted": false, "commits": 0, "unpushed": 0, "pushed": false, "summary": null}));
    assert_eq!((&worker(1)["delivery"], &worker(1)["cloud_task"]), (&json!(null), &json!("session-0")));
    assert!(worker(42)["deliverable"].is_object());

    // Every finished worker turns up once, newest first.
    let (mut seen, mut args) = (vec![], json!({"finished": true, "limit": 15}));
    loop {
        let page = json(&b.list(args.clone()).await);
        seen.extend(numbers(&page));
        assert_eq!(page["left_out"]["older"].as_i64().unwrap_or(0), 38 - seen.len() as i64);
        if page["left_out"].is_null() { break; }
        args["before"] = json!(seen.last());
    }
    let expected: Vec<i64> = (45..=46).rev().chain((5..=40).rev()).collect();
    assert_eq!(seen, expected);

    // One of them by its number, or by words from its title or branch. "T4" isn't T43 or big-t4x.
    for (search, found) in [("T4", vec![4]), ("t45", vec![45]), ("claude/BIG-2", vec![45]), ("codex 39", vec![40, 39]), ("local", vec![46, 45, 44, 43]), ("nothing like it", vec![])] {
        assert_eq!(numbers(&json(&b.list(json!({"search": search})).await)), found, "{search}");
    }
    assert_eq!(numbers(&json(&b.list(json!({"search": "local", "finished": true})).await)), [46, 45]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_worktree_does_not_hold_up_the_list_or_pass_for_clean() {
    use std::os::unix::ffi::OsStrExt;
    let b = big(&Shape { codex: 0, queued: 0, worktrees: 1, gone: 0, other: 0, ..SMALL });
    let t = b.st.store.threads(Some(&b.project.id)).unwrap().remove(0);
    // Git waits for whoever writes to this pipe, which nobody does.
    let pipe = b._dir.path().join("excludes");
    let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let repo = b._dir.path().join("repo");
    git::git(&repo, &["config", "core.excludesFile", pipe.to_str().unwrap()]).unwrap();
    let at = Instant::now();
    let states = crate::mcp::worker_list::git_states(std::slice::from_ref(&t), Duration::from_millis(300)).await;
    assert!(at.elapsed() < Duration::from_secs(10));
    let row = crate::mcp::worker_list::row(&b.st, &t, &None, states.get(&t.id));
    assert!(row["delivery"]["unknown"].as_str().unwrap().contains("in time"), "{row}");
    // Let git end: from now on it opens an ordinary file.
    use std::os::unix::fs::OpenOptionsExt;
    let old = b._dir.path().join("old");
    std::fs::rename(&pipe, &old).unwrap();
    std::fs::write(&pipe, "").unwrap();
    let _ = std::fs::File::options().write(true).custom_flags(libc::O_NONBLOCK).open(&old);
}

/// This computer's workers are read while another one hangs, also when the list is asked for again.
#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_hangs_does_not_keep_the_others_from_being_read() {
    use std::os::unix::fs::PermissionsExt;
    let b = big(&Shape { codex: 0, queued: 0, worktrees: 8, gone: 0, other: 0, ..SMALL });
    let here = b.st.store.threads(Some(&b.project.id)).unwrap();
    let away = (0..8).map(|n| Thread { id: format!("away-{n}"), worktree_path: Some("@hung:~/wt".into()), ..here[0].clone() });
    let all: Vec<Thread> = away.chain(here.iter().cloned()).collect();
    let (ssh, end) = (b._dir.path().join("ssh"), b._dir.path().join("end"));
    std::fs::write(&ssh, format!("#!/bin/sh\nwhile [ -e '{}' ] && [ ! -e '{}' ]; do sleep 0.1; done\nexit 1\n", ssh.display(), end.display())).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("COUNCIL_SSH", &ssh);
    crate::devices::add(crate::devices::DeviceConfig { name: "hung".into(), host: "hung".into(), ..Default::default() });
    let at = Instant::now();
    let mut read = vec![];
    for _ in 0..2 {
        let states = crate::mcp::worker_list::git_states(&all, Duration::from_secs(4)).await;
        read.push((here.iter().filter(|t| matches!(states.get(&t.id), Some(Some(_)))).count(), states.values().flatten().count()));
    }
    std::fs::write(&end, "").unwrap();
    assert!(at.elapsed() >= Duration::from_secs(8), "the other computer did hang");
    assert_eq!(read, [(8, 8), (8, 8)]);
}

/// The plain list doesn't show it, so it has to say that done work may still be only here.
#[tokio::test(flavor = "multi_thread")]
async fn finished_work_that_was_never_pushed_can_be_found() {
    let b = big(&Shape { codex: 0, queued: 0, worktrees: 3, gone: 0, other: 0, ..SMALL });
    let wt = b._dir.path().join("wt/2");
    git::git(&wt, &["commit", "--allow-empty", "-qm", "work"]).unwrap();
    let plain = json(&b.list(json!({})).await);
    assert_eq!(numbers(&plain), [1, 2]);
    assert!(plain["left_out"]["how"].as_str().unwrap().contains("never pushed"));
    assert!(coordinator::prompt(&b.st, &b.project, "coordinator").contains("Done doesn't mean pushed"));
    for args in [json!({"finished": true}), json!({"search": "T3"})] {
        assert_eq!(json(&b.list(args).await)["workers"][0]["delivery"]["summary"], "1 commit, branch never pushed");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn search_takes_numbers_as_people_write_them() {
    let b = big(&SMALL);
    let id = b.st.store.threads(Some(&b.project.id)).unwrap()[9].id.clone();
    b.st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/o/r/pull/184', issue=77 WHERE id=?1", [&id]).unwrap();
    for search in ["184", "#184", "PR 184", "PR #184", "pull request 184", "pull/184", "https://github.com/o/r/pull/184", "#77", "issue 77", "T10", "T10,", "(T10)", "\"T10\".", "thread 10", "Thread T10", "worker #10", &id] {
        let found = json(&b.list(json!({"search": search})).await);
        assert_eq!((numbers(&found), &found["left_out"]), (vec![10], &json!(null)), "{search}");
    }
    // Without a number they are words like any other.
    let titles = ["Fix the pull request link", "Open pull requests faster", "Improve the pull request page", "Issue list and worker thread", "Save fix (replaces T12)"];
    let made: Vec<i64> = titles.iter().map(|title| b.st.store.create_thread(&b.project.id, title, "-", "claude", "a", None, "edit_in_worktree", "coordinator").unwrap().number).collect();
    for (title, number) in titles.iter().zip(&made) {
        assert_eq!(numbers(&json(&b.list(json!({"search": title})).await)), [*number], "{title}");
    }
    for (search, found) in [("pull request", vec![made[2], made[1], made[0]]), ("pull request link", vec![made[0]]), ("worker thread", vec![made[3]]), ("issue", vec![made[3]])] {
        assert_eq!(numbers(&json(&b.list(json!({"search": search})).await)), found, "{search}");
    }
    // A named kind of number is that kind only.
    for search in ["PR 10", "issue 184", "thread 184", "T184", "...", "no such work"] {
        let found = json(&b.list(json!({"search": search})).await);
        assert_eq!((numbers(&found), &found["left_out"]["searched"]), (vec![], &json!(51)), "{search}");
        assert!(found["left_out"]["how"].as_str().unwrap().contains("doesn't prove"));
    }
    assert_eq!(numbers(&json(&b.list(json!({"finished": true, "before": "T9", "limit": 2})).await)), [8, 7]);
    let grant = Grant { owner: Owner::Coordinator, project_id: b.project.id.clone(), thread_id: "fixture".into() };
    assert!(tools::call(&b.st, &grant, "list_workers", &json!({"finished": true, "before": "last week"})).await.unwrap_err().to_string().contains("before"));
}

/// The count of a saved stream goes on from the last read, and comes to the same as a fresh one.
#[test]
fn a_saved_stream_is_counted_on_from_the_last_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.db");
    let s = Store::open(&path).unwrap();
    let p = s.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
    let t = s.create_thread(&p.id, "T", "-", "codex", "a", None, "edit_in_worktree", "coordinator").unwrap();
    let session = |id: &str| s.conn().execute("UPDATE threads SET cloud=1, status='idle', cloud_phase='sent', generation=1, session_id=?2 WHERE id=?1", params![t.id, id]).unwrap();
    let state = || {
        let now = s.thread(&t.id).unwrap().cloud_monitor.map(|m| m.state);
        assert_eq!(now, s.threads(None).unwrap()[0].cloud_monitor.as_ref().map(|m| m.state.clone()));
        assert_eq!(now, Store::open(&path).unwrap().thread(&t.id).unwrap().cloud_monitor.map(|m| m.state), "as read for the first time");
        now
    };
    let add = |lines: &[serde_json::Value]| s.add_events("thread", &t.id, &lines.iter().map(|l| l.to_string()).collect::<Vec<_>>()).unwrap();
    session("one");
    assert_eq!(state().as_deref(), Some("unknown"));
    add(&[json!({"type": "thread.started", "thread_id": "one"})]);
    assert_eq!(state().as_deref(), Some("unknown"));
    add(&[json!({"type": "turn.completed"})]);
    assert_eq!(state().as_deref(), Some("completed"));
    // Another session's event makes all of it doubtful, also for a stream that was read before.
    add(&[json!({"type": "thread.started", "thread_id": "two"})]);
    assert_eq!(state(), None);
    session("two");
    assert_eq!(state(), None);
}

/// Passes that run every 30 seconds ask about every worker with a pull request or a review.
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_over_all_workers_reads_no_whole_timeline() {
    let b = big(&Shape { codex: 0, queued: 0, worktrees: 3, gone: 2, other: 0, ..SMALL });
    let sha = "a".repeat(40);
    for t in b.st.store.threads(None).unwrap() {
        b.st.store.conn().execute("UPDATE threads SET pr_url='https://github.com/o/r/pull/'||number WHERE id=?1", [&t.id]).unwrap();
        let data = json!({"commit": sha, "expected_sha": sha, "passed": true, "by_thread": "r", "by_account": "a", "branch": t.branch});
        b.st.store.add_item(&t.id, "review", "R", "fine", Some(&data), Some("passed"), None).unwrap();
        b.st.store.add_item(&t.id, "signoff", "You", "", None, Some("approved"), None).unwrap();
        b.st.store.add_item(&t.id, "assistant", "W", "done", None, None, None).unwrap();
    }
    {
        let mut s = b.st.settings.write().unwrap();
        (s.github_enabled, s.github_confirm_writes) = (true, true);
    }
    let sink = b.st.sink();
    let whole = || b.st.store.whole.swap(0, std::sync::atomic::Ordering::Relaxed);
    whole();
    clear_sweep::run(&b.st, &sink).await;
    auto_publish::run(&b.st, &sink).await;
    assert_eq!(whole(), 0);
    let t = b.st.store.threads(None).unwrap().remove(0);
    let (evidence, commit) = clear_sweep::reviewed(&b.st, &t).unwrap();
    let id = |kind| b.st.store.items(&t.id, None).unwrap().into_iter().find(|i| i.kind == kind).unwrap().id;
    assert_eq!((evidence, commit), (format!("{}:{}", id("review"), id("signoff")), sha));
}

/// `cargo test --lib worker_list_tests::measure -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, not a check"]
async fn measure() {
    let at = Instant::now();
    let b = big(&HEARTHWOOD);
    eprintln!("made in {:?}", at.elapsed());
    // Settle the disk first: making this wrote a lot.
    unsafe { libc::sync() };
    let time = |what: &str, f: &dyn Fn()| {
        let at = Instant::now();
        f();
        eprintln!("{what:<44} {:>8.2} s", at.elapsed().as_secs_f64());
    };
    let threads = b.st.store.threads(Some(&b.project.id)).unwrap();
    for _ in 0..2 { time("Store::threads, once", &|| { b.st.store.threads(None).unwrap(); }); }
    time("git state of every local worker", &|| threads.iter().for_each(|t| { delivery_of(t); }));
    time("why each queued worker waits", &|| threads.iter().filter(|t| t.status == "queued").for_each(|t| { queue::waiting_for(&b.st, t); }));
    time("publication state of every worker", &|| threads.iter().for_each(|t| { auto_publish::state(&b.st, t, &None); }));
    for room in [false, true] {
        // With room on the account, the planner looks at every queued worker.
        if room { b.st.settings.write().unwrap().cloud_task_limit = 1_000; }
        let at = Instant::now();
        let out = b.list(json!({})).await;
        eprintln!("{:<44} {:>8.2} s, {} KB", if room { "list_workers, account has room" } else { "list_workers" }, at.elapsed().as_secs_f64(), out.len() / 1024);
    }
}

/// The window reads this list again at every change of a worker. In a project of 2,200 workers their tasks made up
/// most of it.
#[tokio::test]
async fn the_windows_list_leaves_out_tasks_which_their_own_pages_still_get() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("list.db")).unwrap();
    let account = store.add_account(BackendKind::Claude, "Claude", None).unwrap();
    let project = store.create_project(&ProjectInput { name: "List".into(), short: "li".into(), ..Default::default() }).unwrap();
    let task = "Rebuild the dock. ".repeat(500);
    let ids: Vec<String> = (0..300).map(|n| store.create_thread(&project.id, &format!("Worker {n}"), &task, "claude", &account.id, None, "edit_in_worktree", "coordinator").unwrap().id).collect();
    let st = AppState::new(Paths::under(dir.path()), store, Settings::default());
    let rows = workers(&st).await.unwrap();
    assert_eq!(rows.len(), ids.len());
    assert!(rows.iter().all(|r| r.thread.task.is_empty() && r.thread.title.starts_with("Worker ")));
    let size = serde_json::to_string(&rows).unwrap().len() / rows.len();
    assert!(size < 1_500, "{size} bytes for each worker");
    assert_eq!(st.store.thread(&ids[0]).unwrap().task.trim(), task.trim(), "the task itself stays");
}
