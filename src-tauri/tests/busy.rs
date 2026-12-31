//! Council on a project as large and busy as a real one, through the ways the app itself uses: a coordinator that
//! calls its tools through `council mcp`, the worker queue, cloud launches and the heartbeat. All of it is made up.
//!
//! Speed-ups were tested on small, new projects, and each then met a limit that only a large one reaches. So this
//! test is about size and overlap: when something new depends on how much there is, add that much of it to [`BUSY`],
//! never less. It has a limit of its own for each step, well above what the step takes and below what people noticed.
//!
//! `cargo test --test busy -- --nocapture` shows how long each step took.

use council_lib::backends::BackendKind;
use council_lib::chats::Sink;
use council_lib::paths::Paths;
use council_lib::projects::{self, coordinator, git::git, heartbeat};
use council_lib::settings::Settings;
use council_lib::state::AppState;
use council_lib::store::{Project, ProjectInput, Store, Thread};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How much there is. The first six are what a real project had on December 30, 2026 (1,159 workers).
struct Size {
    /// Codex cloud workers, nearly all done, and the saved events of each.
    codex: usize,
    events: usize,
    event_bytes: usize,
    /// Codex cloud workers that wait for a free place on their account.
    queued: usize,
    /// Local workers whose worktree is still there, and other finished ones.
    worktrees: usize,
    finished: usize,
    /// Finished workers whose queue entry was never closed. There were 256 in all, which was the limit.
    open_entries: usize,
    /// Files in the repository.
    files: usize,
}

const BUSY: Size = Size { codex: 485, events: 150, event_bytes: 2_000, queued: 33, worktrees: 143, finished: 498, open_entries: 300, files: 1_500 };

/// Cloud workers that the coordinator starts at the same moment.
const LAUNCHES: usize = 4;

/// A coordinator doesn't wait longer than this for its list of workers.
const LIST: Duration = Duration::from_secs(5);
/// All of [`LAUNCHES`]. Below the minute after which a failed launch is tried again.
const START: Duration = Duration::from_secs(45);
/// One full pass of the heartbeat, which comes every 30 seconds. It took 16 to 24 in Council 0.7.0.
const PASS: Duration = Duration::from_secs(15);

fn fake(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes").join(name)
}

struct Busy {
    dir: tempfile::TempDir,
    st: Arc<AppState>,
    sink: Sink,
    project: Project,
}

impl Busy {
    /// A new project with a running coordinator. The programs are stand-ins, the rest is the app's own.
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::env::set_var("FAKE_BUSY", root);
        std::fs::write(root.join("patience"), LIST.as_secs().to_string()).unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"]] {
            git(&repo, args).unwrap();
        }
        for n in 0..BUSY.files {
            let folder = repo.join(format!("src/{}", n / 50));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("{n}.txt")), format!("{n}\n")).unwrap();
        }
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-qm", "init"]).unwrap();
        // GitHub and Claude's cloud are one program, which keeps what it is asked beside itself.
        let cloud = root.join("cloud");
        std::fs::copy(fake("fake_claude_cloud.py"), &cloud).unwrap();
        std::fs::set_permissions(&cloud, std::fs::Permissions::from_mode(0o700)).unwrap();

        let paths = Paths::under(root);
        paths.ensure().unwrap();
        let settings = Settings {
            claude_path: cloud.display().to_string(),
            gh_path: cloud.display().to_string(),
            codex_path: fake("fake_busy_coordinator.py").display().to_string(),
            github_enabled: true,
            notifications: false,
            ..Default::default()
        };
        let store = Store::open(&root.join("council.db")).unwrap();
        store.add_account(BackendKind::Claude, "Claude", None).unwrap();
        let seat = store.add_account(BackendKind::Codex, "Coordinator", None).unwrap();
        store.add_account(BackendKind::Codex, "Codex", Some(&root.join("codex-account"))).unwrap();
        let mut state = AppState::new(paths, store, settings);
        state.mcp_helper = Some(env!("CARGO_BIN_EXE_council").into());
        let st = Arc::new(state);
        let sink: Sink = Arc::new(|_, _| {});
        let _ = st.sink_cell.set(sink.clone());
        council_lib::mcp::serve(st.clone()).unwrap();
        projects::start_supervisor(st.clone());
        let project = projects::create_project(&st, ProjectInput {
            name: "Busy".into(), short: "bs".into(), repo_path: Some(repo.display().to_string()), base_branch: Some("main".into()),
            github_repo: Some("org/demo".into()), coordinator_backend: Some("codex".into()), coordinator_account_id: Some(seat.id), ..Default::default()
        }).unwrap();
        // As many as in the real project. The default is lower, and then the old workers that still run hold the new ones.
        council_lib::orchestration::ipc::set_state(&st, json!({"scope": "project", "project_id": project.id, "policy": {"max_parallel": 20}})).unwrap();
        Busy { dir, st, sink, project }
    }

    fn db(&self) -> Connection {
        let db = Connection::open(self.dir.path().join("council.db")).unwrap();
        db.busy_timeout(Duration::from_secs(10)).unwrap();
        db
    }

    fn coordinator(&self) -> Thread {
        self.st.store.seat_thread(&self.project.id, "coordinator").unwrap().unwrap()
    }

    fn lines(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// Starts `n` cloud workers at the same moment through the coordinator's own tool, and returns their ids.
    async fn start(&self, title: &str, n: usize) -> Vec<String> {
        let calls: Vec<_> = (0..n).map(|i| {
            let grant = council_lib::mcp::launch_for(&self.st, council_lib::mcp::Owner::Coordinator, &self.project.id, &self.coordinator().id).unwrap();
            let args = json!({"title": format!("{title} {i}"), "task": "Do it.", "backend": "claude", "cloud": true, "files": [format!("{title}/{i}")]});
            tokio::task::spawn_blocking(move || tool(&grant.env, "spawn_worker", args))
        }).collect();
        let mut answers = vec![];
        for call in calls {
            answers.push(call.await.unwrap());
        }
        // The answer to a launch that failed has no id, but its worker says why.
        let ids: Vec<String> = self.st.store.threads(Some(&self.project.id)).unwrap().into_iter().filter(|t| t.title.starts_with(title)).map(|t| t.id).collect();
        assert_eq!(ids.len(), n, "{answers:?}");
        ids
    }

    /// Why these workers aren't running in the cloud, by title. Empty when they all are.
    fn not_launched(&self, ids: &[String]) -> Vec<String> {
        ids.iter().map(|id| self.st.store.thread(id).unwrap()).filter(|t| t.status != "cloud_pending").map(|t| {
            let said = self.st.store.items(&t.id, None).unwrap().into_iter().rev().find(|i| i.kind == "system").map(|i| i.text);
            format!("{} is {}: {}", t.title, t.status, t.error.or(said).unwrap_or_default())
        }).collect()
    }

    /// The project's past, written straight into the database as the app would have left it.
    fn grow(&self, launched: &str) {
        let repo = self.dir.path().join("repo");
        let accounts = self.st.store.accounts().unwrap();
        let account = |name: &str| accounts.iter().find(|a| a.name == name).unwrap().id.clone();
        let (claude, codex) = (account("Claude"), account("Codex"));
        let make = |title: String, backend: &str, account: &str, profile: &str| {
            self.st.store.create_thread(&self.project.id, &title, "-", backend, account, None, profile, "coordinator").unwrap().id
        };
        let old: Vec<String> = (0..BUSY.codex).map(|n| make(format!("Codex {n}"), "codex", &codex, "edit_in_worktree")).collect();
        let queued: Vec<String> = (0..BUSY.queued).map(|n| make(format!("Queued {n}"), "codex", &codex, "edit_in_worktree")).collect();
        let local: Vec<String> = (0..BUSY.worktrees).map(|n| make(format!("Local {n}"), "claude", &claude, "edit_in_worktree")).collect();
        let finished: Vec<String> = (0..BUSY.finished).map(|n| make(format!("Reader {n}"), "claude", &claude, "read_only")).collect();
        let mut db = self.db();
        let tx = db.transaction().unwrap();
        // As the app writes it: whose it is, its own files and, once it was sent, its launch.
        // Not its `input_revision`, which stays the first launch's: Council would refuse to start one of these. A step
        // that needs one to start has to let the app queue it.
        let entry = |id: &str, (provider, account): (&str, &str), phase: &str, starts: i64| {
            assert_eq!(tx.execute(
                "INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
                 SELECT project,?1,json_set(definition,'$.id',?1,'$.owner',?5,'$.facts.provider',?6,'$.facts.files',json_array('old/'||?1)),?3,?2,?3
                 FROM optimization_work_queue WHERE id=?4",
                params![id, phase, starts, launched, account, provider]).unwrap(), 1, "the first launch left a queue entry to copy");
            if starts > 0 {
                assert_eq!(tx.execute(
                    "INSERT INTO optimization_dispatch(id,project,revision,attempt,generation)
                     SELECT id,project,json_extract(definition,'$.input_revision'),generation,1 FROM optimization_work_queue WHERE id=?1", [id]).unwrap(), 1);
            }
        };
        // Each said which files are its own. Without that, one that still runs reserves the whole project.
        for id in old.iter().chain(&queued).chain(&local) {
            tx.execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", params![id, json!({"files": [format!("old/{id}")]}).to_string()]).unwrap();
        }
        let pad = "x".repeat(BUSY.event_bytes);
        for (n, id) in old.iter().enumerate() {
            let status = match n % 40 { 0 => "working", 1 => "idle", 2 => "stopped", 3 => "failed", _ => "done" };
            tx.execute("UPDATE threads SET status=?2, cloud=1, session_id='session-'||?1, generation=1, cloud_phase='sent', started_at=1, updated_at=?3 WHERE id=?1", params![id, status, now()]).unwrap();
            let mut add = tx.prepare_cached("INSERT INTO events(owner_kind,owner_id,seq,ts,raw) VALUES('thread',?1,?2,?3,?4)").unwrap();
            add.execute(params![id, 1, now(), json!({"type": "thread.started", "thread_id": format!("session-{id}")}).to_string()]).unwrap();
            for seq in 2..=BUSY.events {
                add.execute(params![id, seq, now(), json!({"type": "item.completed", "item": {"id": seq, "type": "command_execution", "text": pad}}).to_string()]).unwrap();
            }
        }
        for id in &queued {
            tx.execute("UPDATE threads SET status='queued', cloud=1 WHERE id=?1", [id]).unwrap();
            entry(id, ("codex", &codex), "queued", 0);
        }
        for (n, id) in local.iter().enumerate() {
            let (branch, wt) = (format!("claude/old-{n}"), self.dir.path().join(format!("wt/{n}")));
            git(&repo, &["worktree", "add", "-q", "-b", &branch, wt.to_str().unwrap(), "main"]).unwrap();
            let status = match n % 20 { 0 => "idle", 1 => "stopped", _ => "done" };
            tx.execute("UPDATE threads SET status=?2, branch=?3, base='main', worktree_path=?4, started_at=1 WHERE id=?1", params![id, status, branch, wt.to_str()]).unwrap();
        }
        for (n, id) in finished.iter().enumerate() {
            let open = n < BUSY.open_entries;
            tx.execute("UPDATE threads SET status='done', cloud=?2, session_id='old-'||?1, cloud_phase=CASE WHEN ?2 THEN 'sent' ELSE cloud_phase END, generation=1, started_at=1 WHERE id=?1", params![id, open]).unwrap();
            if open {
                entry(id, ("claude", &claude), "running", 1);
            }
        }
        tx.commit().unwrap();
    }

    /// The `n`th answer the coordinator got about its workers.
    async fn lists(&self, n: usize) -> Value {
        until(Duration::from_secs(180), "the coordinator's list of workers", || self.lines("lists").len() >= n).await;
        self.lines("lists").remove(n - 1)
    }

    /// A coordinator that has ended its turn rests. One that doesn't is started again, so that the next step can run.
    async fn rests(&self) -> Result<(), String> {
        // Time for a wrong status to arrive.
        tokio::time::sleep(Duration::from_secs(1)).await;
        if within(Duration::from_secs(5), || self.coordinator().status == "idle").await.is_ok() {
            return Ok(());
        }
        let stuck = format!("the coordinator stayed \"{}\" although its turn had ended, so nothing would reach it.", self.coordinator().status);
        projects::stop(&self.st, &self.coordinator().id).await.unwrap();
        for _ in 0..200 {
            if !projects::is_running(&self.st, &self.coordinator().id).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(stuck)
    }

    fn say(&self, text: &str) -> impl std::future::Future<Output = ()> {
        let (st, sink, project, text) = (self.st.clone(), self.sink.clone(), self.project.id.clone(), text.to_string());
        async move { coordinator::chat_send(st, sink, &project, &text).await.unwrap() }
    }

    /// The next thing that happens reaches a resting coordinator.
    async fn hears(&self, what: &str) -> Result<(), String> {
        self.rests().await?;
        coordinator::note(&self.st, &self.sink, &self.project.id, format!("[Council] {what}")).await;
        within(Duration::from_secs(10), || self.lines("heard").iter().any(|h| h.as_str().unwrap().contains(what))).await
            .map_err(|_| format!("the coordinator never heard: {what}"))?;
        self.rests().await
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// One tool call through a `council mcp` process of its own, and what it answered.
fn tool(env: &[(String, String)], name: &str, args: Value) -> String {
    let mut helper = Command::new(env!("CARGO_BIN_EXE_council")).arg("mcp").envs(env.iter().cloned()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut stdin, mut out) = (helper.stdin.take().unwrap(), BufReader::new(helper.stdout.take().unwrap()));
    let mut call = |id: u64, method: &str, params: Value| -> Value {
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    call(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "busy", "version": "0"}}));
    let answer = call(2, "tools/call", json!({"name": name, "arguments": args}));
    drop(stdin);
    helper.wait().unwrap();
    answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

/// Whether it came true in time.
async fn within(limit: Duration, done: impl Fn() -> bool) -> Result<(), ()> {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() > end {
            return Err(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// For what the rest of the test can't do without.
async fn until(limit: Duration, what: &str, done: impl Fn() -> bool) {
    assert!(within(limit, done).await.is_ok(), "waited {} s for {what}", limit.as_secs());
}

/// Every step runs, so that one run names everything that is wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_busy_project_keeps_moving() {
    let mut wrong: Vec<String> = vec![];
    let began = Instant::now();
    let step = |what: &str, took: Duration| eprintln!("{what:<44} {:>6.2} s", took.as_secs_f64());

    let b = Busy::new().await;
    b.say("Hello").await;
    until(Duration::from_secs(20), "the coordinator's first answer", || b.coordinator().status == "idle").await;
    // Two at once, so that one of them goes through the queue.
    let first = b.start("First", 2).await;
    until(START, "the first launches", || b.not_launched(&first).is_empty()).await;
    let queued: String = b.db().query_row("SELECT id FROM optimization_work_queue ORDER BY seq LIMIT 1", [], |r| r.get(0)).unwrap();
    b.grow(&queued);
    step("made the project", began.elapsed());

    // The coordinator asks for its workers, and gives up on a slow answer as Codex does.
    b.say("Please list the workers.").await;
    let list = b.lists(1).await;
    let took = Duration::from_secs_f64(list["seconds"].as_f64().unwrap());
    step("list of workers", took);
    if took > LIST {
        wrong.push(format!("The coordinator's list of workers took {:.1} s with {} workers. It has {} s.", took.as_secs_f64(), b.st.store.threads(None).unwrap().len(), LIST.as_secs()));
    }

    if let Err(e) = b.rests().await {
        wrong.push(format!("After its list of workers, {e}"));
    }

    // Several launches at once, while something is merged during the first download and the coordinator looks again.
    let old_queue: i64 = b.db().query_row("SELECT count(*) FROM optimization_work_queue WHERE phase NOT IN ('queued','done')", [], |r| r.get(0)).unwrap();
    assert!(old_queue >= BUSY.open_entries as i64, "the queue holds the finished work's entries");
    std::fs::write(b.dir.path().join("main-moves"), "1").unwrap();
    let at = Instant::now();
    let (ids, ()) = tokio::join!(b.start("Overlap", LAUNCHES), b.say("Please list the workers and end your turn."));
    let _ = within(START, || b.not_launched(&ids).is_empty()).await;
    step("launches at once, one merge meanwhile", at.elapsed());
    wrong.extend(b.not_launched(&ids).into_iter().map(|w| format!("{LAUNCHES} workers were started at once. After {} s, {w}", START.as_secs())));
    if std::fs::read_to_string(b.dir.path().join("main-moves")).unwrap() != "0" {
        wrong.push("None of those launches got as far as downloading the repository.".into());
    }

    // That answer came after the turn had ended. The coordinator has to rest and hear what happens next.
    let late = b.lists(2).await;
    assert_eq!(late["late"], true, "the answer came after the turn");
    let at = Instant::now();
    match b.hears("A worker finished.").await {
        Ok(()) => step("the coordinator hears a note after it", at.elapsed()),
        Err(e) => wrong.push(format!("After an answer that came when its turn had ended, {e}")),
    }

    // The heartbeat goes through all of it.
    let at = Instant::now();
    let done = tokio::time::timeout(PASS * 4, heartbeat::tick(&b.st, &b.sink, now(), true)).await.is_ok();
    step("one full heartbeat", at.elapsed());
    if !done || at.elapsed() > PASS {
        wrong.push(format!("One pass of the heartbeat took {:.0} s{}. It has {} s.", at.elapsed().as_secs_f64(), if done { "" } else { " and wasn't done" }, PASS.as_secs()));
    }

    step("total", began.elapsed());
    assert!(wrong.is_empty(), "\n\n- {}\n", wrong.join("\n- "));
}
