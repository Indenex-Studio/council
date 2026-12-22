//! Autonomous orchestration under failure, end to end with real worker processes (a fake Claude
//! CLI, `tests/fakes/fake_lifecycle_claude.py`), real Git worktrees, the real MCP tools and the
//! real queue, plus a measured throughput baseline.
//!
//! Each scenario checks two things: the work still finishes (or stops safely and says so), and
//! nothing runs twice. The approval answer setting stays exactly as configured throughout.
use super::autopilot_tests::{host, until, Host};
use super::*;
use crate::mcp::{Grant, Owner};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(60);

struct Rig {
    _root: tempfile::TempDir,
    h: Host,
    project: crate::store::Project,
    author: Account,
    reviewers: Vec<Account>,
    token: String,
    /// Prerequisites of each spawned worker.
    deps: HashMap<String, Vec<String>>,
}

/// What a reviewer does when its turn comes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Pass,
    Fail,
    /// End the turn without recording a verdict.
    Silent,
    /// The reviewer process dies mid-turn.
    Crash,
}

fn rig(max_workers: u32, reviewer_accounts: usize) -> Rig {
    rig_with(max_workers, reviewer_accounts, true)
}

fn rig_with(max_workers: u32, reviewer_accounts: usize, github: bool) -> Rig {
    let root = tempfile::tempdir().unwrap();
    let control = root.path().join("control");
    std::fs::create_dir_all(&control).unwrap();
    let fake = root.path().join("claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nexec python3 -B {}/tests/fakes/fake_lifecycle_claude.py {} \"$@\"\n",
            env!("CARGO_MANIFEST_DIR"),
            control.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h = host(root.path(), &root.path().join("council.db"), &fake);
    {
        let mut s = h.st.settings.write().unwrap();
        s.max_workers = max_workers;
        // Everything, as the owner runs Council. No scenario may change it.
        s.auto_approve = "all".into();
    }
    let author = h.st.store.add_account(BackendKind::Claude, "author", Some(&root.path().join("acct-author"))).unwrap();
    let reviewers = (0..reviewer_accounts)
        .map(|n| h.st.store.add_account(BackendKind::Claude, &format!("reviewer-{n}"), Some(&root.path().join(format!("acct-r{n}")))).unwrap())
        .collect();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git::git(&repo, &["init", "-q", "-b", "main"]).unwrap();
    git::git(&repo, &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "base"]).unwrap();
    if github {
        git::git(&repo, &["remote", "add", "origin", "https://github.com/example/failures.git"]).unwrap();
    }
    let project = h
        .st
        .store
        .create_project(&crate::store::ProjectInput {
            name: "Failures".into(),
            short: "fl".into(),
            repo_path: Some(repo.display().to_string()),
            base_branch: Some("main".into()),
            // Like the owner's projects. `rig_with(.., false)` leaves it out.
            github_repo: github.then(|| "example/failures".into()),
            ..Default::default()
        })
        .unwrap();
    let token = h.st.grants.issue(Grant { owner: Owner::Coordinator, project_id: project.id.clone(), thread_id: "planner".into() });
    Rig { _root: root, h, project, author, reviewers, token, deps: HashMap::new() }
}

impl Rig {
    fn st(&self) -> &Arc<AppState> {
        &self.h.st
    }

    fn control(&self) -> PathBuf {
        self.h.control.clone()
    }

    /// Start a worker through the coordinator's MCP tool. Each declares its own files, so
    /// independent work may run side by side (undeclared work reserves the whole repository).
    async fn spawn(&mut self, title: &str, task: &str, deps: &[&str]) -> String {
        let files = [format!("src/{}", title.to_lowercase())];
        let args = json!({"title":title,"task":task,"account":self.author.id,"cloud":false,"device":"this","dependencies":deps,"files":files});
        let line = json!({"token":self.token,"msg":{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"spawn_worker","arguments":args}}});
        let response = crate::mcp::handle_line(self.st(), &line.to_string()).await;
        assert_eq!(response["result"]["isError"], false, "{response}");
        let v: Value = serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let id = v["id"].as_str().unwrap().to_string();
        self.deps.insert(id.clone(), deps.iter().map(|d| d.to_string()).collect());
        id
    }

    fn status(&self, id: &str) -> String {
        self.st().store.thread(id).unwrap().status
    }

    fn threads(&self) -> Vec<Thread> {
        self.st().store.threads(Some(&self.project.id)).unwrap()
    }

    fn reviewers_of(&self, id: &str) -> Vec<Thread> {
        self.threads().into_iter().filter(|t| autopilot::review_target(self.st(), t).as_deref() == Some(id)).collect()
    }

    fn summary(&self) -> Vec<(String, String, String)> {
        self.threads()
            .into_iter()
            .map(|t| {
                let why = match t.status.as_str() {
                    "queued" => format!("{:?}", crate::orchestration::dispatch::hold(self.st(), &t)),
                    _ => t.error.clone().unwrap_or_default(),
                };
                (t.title, t.status, why)
            })
            .collect()
    }

    /// Launches the fake CLI recorded for a worktree (a relaunch after a crash adds one).
    fn launches_in(&self, id: &str) -> usize {
        let wt = self.st().store.thread(id).unwrap().worktree_path.unwrap();
        let log = std::fs::read_to_string(self.control().join("launches.log")).unwrap_or_default();
        log.lines().filter(|l| l.split_once(' ').map(|(_, cwd)| cwd) == Some(wt.as_str())).count()
    }

    /// Act on every reviewer turn that is waiting. Returns how many were handled.
    async fn review(&self, policy: &mut dyn FnMut(&Thread, usize) -> Act, log: &Mutex<Vec<ReviewEvent>>) -> usize {
        let mut handled = 0;
        let control = self.control();
        for entry in std::fs::read_dir(&control).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(pid) = name.strip_prefix("ready.") else { continue };
            let release = control.join(format!("release.{pid}"));
            let crash = control.join(format!("crash.{pid}"));
            if release.exists() || crash.exists() {
                continue;
            }
            let text = std::fs::read_to_string(entry.path()).unwrap();
            let Some(reviewer) = self
                .threads()
                .into_iter()
                .find(|t| autopilot::is_reviewer(t) && text.contains(&t.task) && t.status == "working")
            else {
                continue;
            };
            let target_id = autopilot::review_target(self.st(), &reviewer).expect("the reviewer's target");
            let target = self.st().store.thread(&target_id).unwrap();
            let sha = current_head(self.st(), &target).await.unwrap();
            assert!(text.contains(&sha), "the reviewer is bound to the exact head");
            let earlier = log.lock().unwrap().iter().filter(|e| e.target == target_id).count();
            let act = policy(&target, earlier);
            match act {
                Act::Pass | Act::Fail => {
                    let passed = act == Act::Pass;
                    let grant = Grant { owner: Owner::Worker, project_id: target.project_id.clone(), thread_id: reviewer.id.clone() };
                    let summary = if passed { "Checked the diff; looks right." } else { "Empty input panics in parse(); handle it and add a regression test." };
                    crate::mcp::tools::call(self.st(), &grant, "record_review", &json!({"id": target.id, "expected_sha": sha, "passed": passed, "summary": summary}))
                        .await
                        .unwrap();
                    std::fs::write(&release, "").unwrap();
                }
                Act::Silent => std::fs::write(&release, "").unwrap(),
                Act::Crash => std::fs::write(&crash, "").unwrap(),
            }
            log.lock().unwrap().push(ReviewEvent {
                target: target_id,
                title: target.title.clone(),
                reviewer: reviewer.id.clone(),
                account: reviewer.account_id.clone().unwrap_or_default(),
                sha,
                act,
                at: Instant::now(),
            });
            handled += 1;
        }
        handled
    }

    /// Drive reviews (and, with `tick`, heartbeat reconcile passes) until `done` holds.
    async fn drive(&self, what: &str, tick: bool, policy: &mut dyn FnMut(&Thread, usize) -> Act, log: &Mutex<Vec<ReviewEvent>>, mut done: impl FnMut(&Rig) -> bool) {
        let sink = self.st().sink();
        let deadline = Instant::now() + LIMIT;
        let mut last_tick = Instant::now();
        loop {
            self.review(policy, log).await;
            if done(self) {
                return;
            }
            if tick && last_tick.elapsed() >= Duration::from_millis(200) {
                heartbeat::tick(self.st(), &sink, crate::store::now_ms(), false).await;
                last_tick = Instant::now();
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?}", self.summary());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn actions(&self, id: &str) -> Vec<String> {
        autopilot::history(self.st(), id).unwrap().into_iter().map(|c| c.action).collect()
    }

    /// The owner's Everything setting, unchanged.
    fn assert_everything_kept(&self) {
        assert_eq!(self.st().settings().auto_approve, "all", "Everything stays exactly as configured");
    }
}

#[derive(Clone, Debug)]
struct ReviewEvent {
    target: String,
    title: String,
    reviewer: String,
    account: String,
    sha: String,
    act: Act,
    at: Instant,
}

fn pass(_: &Thread, _: usize) -> Act {
    Act::Pass
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_that_crashes_mid_turn_is_resumed_by_itself_then_finishes() {
    let mut r = rig(3, 1);
    let a = r.spawn("Parser", "Implement the parser. [crash-once]", &[]).await;
    let b = r.spawn("CLI", "Wire the parser into the CLI.", &[&a]).await;
    until("the crash", LIMIT, || (r.status(&a) == "failed").then_some(())).await;

    // Partial work from a crashed turn is never reviewed, done or released.
    let wt = r.st().store.thread(&a).unwrap().worktree_path.unwrap();
    assert!(git::is_dirty(Path::new(&wt)).unwrap(), "the crash left partial, uncommitted work");
    assert!(r.reviewers_of(&a).is_empty(), "no review of a crashed turn");
    assert_eq!(r.status(&b), "queued", "its dependent stays held");

    // Nobody resumes it: Council does, once, after its backoff. Heartbeat passes run throughout
    // and must not add a second resume.
    let log = Mutex::new(vec![]);
    r.drive("the resumed work to finish", true, &mut pass, &log, |r| r.status(&b) == "done").await;

    assert_eq!(r.status(&a), "done");
    assert_eq!(r.launches_in(&a), 2, "one launch, one automatic resume");
    let actions = r.actions(&a);
    assert_eq!(actions.iter().filter(|a| a.starts_with("resume:")).count(), 1, "{actions:?}");
    assert!(!actions.iter().any(|a| a == "escalate"), "a recovered crash needs no decision: {actions:?}");
    assert_eq!(r.reviewers_of(&a).len(), 1, "the resumed work was reviewed once");
    let head = current_head(r.st(), &r.st().store.thread(&a).unwrap()).await.unwrap();
    assert_eq!(log.lock().unwrap().iter().find(|e| e.target == a).unwrap().sha, head);
    r.assert_everything_kept();
}

/// Regression: a correction, reminder or reviewer starts outside the queue lock, so it can take the
/// last slot between a new worker's capacity check and its registration. That spawn used to fail
/// with "Planner held worker … parallel_limit" (about 1 run in 6 in the baseline). It must queue
/// and start once the slot frees, exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_spawn_that_loses_its_slot_to_a_concurrent_start_waits_in_the_queue() {
    let mut r = rig(1, 1);
    // Another worker in this project, idle now. It stands in for the worker a correction or
    // reviewer start wakes up without the queue lock.
    let peer = r.st().store.create_thread(&r.project.id, "Peer", "Earlier work.", "claude", &r.author.id, None, "read_only", "user").unwrap();
    r.st().store.set_thread_status(&peer.id, "stopped", None).unwrap();
    let (st, id) = (r.st().clone(), peer.id.clone());
    super::test_hooks::on_admitted(&r.project.id, move || {
        st.store.set_thread_status(&id, "working", None).unwrap();
    });

    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let t = r.st().store.thread(&a).unwrap();
    assert_eq!(t.status, "queued", "queued instead of failed: {:?}", t.error);
    assert!(t.error.is_none());
    assert!(r.st().store.items(&a, None).unwrap().iter().any(|i| i.text.starts_with("Queued:")));

    // The concurrent turn ends and releases the slot; the queue starts the worker.
    r.st().store.set_thread_status(&peer.id, "stopped", None).unwrap();
    queue::start_queued(r.st(), &r.st().sink()).await;
    let log = Mutex::new(vec![]);
    r.drive("the queued worker to finish", false, &mut pass, &log, |r| r.status(&a) == "done").await;
    assert_eq!(r.launches_in(&a), 1, "started exactly once");
    assert!(r.st().store.thread(&a).unwrap().error.is_none());
    r.assert_everything_kept();
}

/// The same race when the queue picks a waiting worker: it must stay queued, keep its place for
/// the next slot release, and start once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_worker_that_loses_its_slot_to_a_concurrent_start_stays_queued() {
    let mut r = rig(1, 1);
    let peer = r.st().store.create_thread(&r.project.id, "Peer", "Earlier work.", "claude", &r.author.id, None, "read_only", "user").unwrap();
    r.st().store.set_thread_status(&peer.id, "working", None).unwrap();
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    assert_eq!(r.status(&a), "queued", "the pool is full");

    // The slot frees, and the queue picks the worker; a correction takes the slot first.
    r.st().store.set_thread_status(&peer.id, "stopped", None).unwrap();
    let (st, id) = (r.st().clone(), peer.id.clone());
    super::test_hooks::on_admitted(&r.project.id, move || {
        st.store.set_thread_status(&id, "working", None).unwrap();
    });
    queue::start_queued(r.st(), &r.st().sink()).await;
    let t = r.st().store.thread(&a).unwrap();
    assert_eq!(t.status, "queued", "still queued, not failed: {:?}", t.error);
    assert!(t.error.is_none());

    r.st().store.set_thread_status(&peer.id, "stopped", None).unwrap();
    queue::start_queued(r.st(), &r.st().sink()).await;
    let log = Mutex::new(vec![]);
    r.drive("the queued worker to finish", false, &mut pass, &log, |r| r.status(&a) == "done").await;
    assert_eq!(r.launches_in(&a), 1, "started exactly once");
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_that_keeps_crashing_is_resumed_a_bounded_number_of_times_then_escalates_once() {
    let mut r = rig(3, 1);
    let a = r.spawn("Lexer", "Implement the lexer. [crash-always]", &[]).await;
    let b = r.spawn("Docs", "Document the lexer.", &[&a]).await;
    let log = Mutex::new(vec![]);
    r.drive("the escalation", true, &mut pass, &log, |r| r.actions(&a).iter().any(|x| x == "escalate")).await;

    // Extra passes after the escalation change nothing: no further resume, no second note.
    let sink = r.st().sink();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    for _ in 0..5 {
        heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    // The default ("balanced") planner profile allows one retry after a failure, below Council's
    // own cap of `CRASH_RESUMES` per commit. The resume never meets a refused start.
    let actions = r.actions(&a);
    let resumes = actions.iter().filter(|x| x.starts_with("resume:")).count();
    assert_eq!(resumes, 1, "{actions:?}");
    assert!(resumes <= autopilot::CRASH_RESUMES as usize);
    assert_eq!(actions.iter().filter(|x| *x == "escalate").count(), 1, "{actions:?}");
    assert_eq!(r.launches_in(&a), 1 + resumes, "one launch plus each resume");
    let items = r.st().store.items(&a, None).unwrap();
    assert!(!items.iter().any(|i| i.text.contains("could not resume")), "no refused start");
    assert_eq!(r.status(&a), "failed");
    let notes = r.st().store.items(&a, None).unwrap().into_iter().filter(|i| i.text.contains("Council stopped handing off")).count();
    assert_eq!(notes, 1, "one escalation note");
    assert!(r.reviewers_of(&a).is_empty(), "crashed work is never reviewed");
    assert_eq!(r.status(&b), "queued", "its dependent stays held");
    r.assert_everything_kept();
}

/// Council's own turns respect `max_workers` but go ahead of new work. With both slots taken (a
/// long-running worker and a reviewer still in its turn), a correction that comes due waits
/// instead of starting a third process. When the reviewer's slot frees, the correction runs before
/// work that was spawned while it waited.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_correction_waits_for_a_slot_and_goes_ahead_of_new_work() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let mut r = rig(2, 1);
    let peak = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    {
        let (st, peak, stop) = (r.st().clone(), peak.clone(), stop.clone());
        tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                // Registered worker processes in a turn. A new thread reads "starting" before its
                // admission check, so the status alone would count workers that never launched.
                let ids: Vec<String> = st.workers.lock().await.keys().cloned().collect();
                let n = ids.iter().filter(|id| st.store.thread(id).is_ok_and(|t| {
                    t.kind == "worker" && !t.cloud && status::RUNNING.contains(&t.status.as_str())
                })).count();
                peak.fetch_max(n, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
    }
    // One slot stays busy until the test lets it go.
    let c = r.spawn("Lexer", "Write the lexer. [hang]", &[]).await;
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let reviewer = until("the parser's reviewer to start its turn", LIMIT, || {
        let rv = r.reviewers_of(&a).into_iter().find(|x| x.status == "working")?;
        let ready = std::fs::read_dir(r.control()).unwrap().flatten().find(|e| {
            e.file_name().to_string_lossy().starts_with("ready.") && std::fs::read_to_string(e.path()).unwrap_or_default().contains(&rv.task)
        })?;
        Some((rv, ready.file_name().to_string_lossy().trim_start_matches("ready.").to_string()))
    })
    .await;
    let (rv, pid) = reviewer;

    // The reviewer fails the work but is still in its turn: both slots are taken.
    let target = r.st().store.thread(&a).unwrap();
    let sha = current_head(r.st(), &target).await.unwrap();
    let grant = Grant { owner: Owner::Worker, project_id: r.project.id.clone(), thread_id: rv.id.clone() };
    crate::mcp::tools::call(r.st(), &grant, "record_review", &json!({"id": a, "expected_sha": sha, "passed": false, "summary": "Empty input panics in parse()."}))
        .await
        .unwrap();
    until("the correction to wait for a slot", LIMIT, || {
        r.st().store.items(&a, None).unwrap().iter().any(|i| i.text.contains("Every local worker slot is busy")).then_some(())
    })
    .await;
    assert_eq!(r.status(&a), "idle", "the correction did not start a third process");
    // The step is claimed before it asks for a slot and given back just after the note; a sent one stays.
    until("the unsent correction to be given back", LIMIT, || (!r.actions(&a).contains(&"correct".to_string())).then_some(())).await;

    // New work spawned meanwhile waits behind the correction, even once a slot frees.
    let d = r.spawn("Docs", "Write the docs.", &[]).await;
    assert_eq!(r.status(&d), "queued");
    std::fs::write(r.control().join(format!("release.{pid}")), "").unwrap();
    until("the correction to be sent", LIMIT, || r.actions(&a).contains(&"correct".to_string()).then_some(())).await;
    assert_eq!(r.status(&d), "queued", "the correction took the freed slot ahead of new work");

    std::fs::write(r.control().join("unhang"), "").unwrap();
    let log = Mutex::new(vec![]);
    r.drive("everything to finish", false, &mut pass, &log, |r| [&a, &c, &d].iter().all(|id| r.status(id) == "done")).await;
    stop.store(true, Ordering::Relaxed);
    assert!(peak.load(Ordering::Relaxed) <= 2, "running workers peaked at {} of 2", peak.load(Ordering::Relaxed));
    assert_eq!(r.launches_in(&a), 1, "the correction reused the worker's process");
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uncommitted_work_is_committed_once_before_review() {
    let mut r = rig(3, 1);
    let a = r.spawn("Docs", "Write the docs. [dirty]", &[]).await;
    let log = Mutex::new(vec![]);
    r.drive("the docs to be done", true, &mut pass, &log, |r| r.status(&a) == "done").await;

    let actions = r.actions(&a);
    assert_eq!(actions.iter().filter(|a| *a == "commit").count(), 1, "one commit request: {actions:?}");
    assert_eq!(actions.iter().filter(|a| a.starts_with("review")).count(), 1, "{actions:?}");
    let t = r.st().store.thread(&a).unwrap();
    let reviewed = &log.lock().unwrap()[0].sha;
    let repo = r.project.repo_path.clone().unwrap();
    let message = git::git(Path::new(&repo), &["log", "-1", "--format=%s", reviewed]).unwrap();
    assert!(message.contains("commit the finished work"), "the review saw the committed work, not the dirty tree: {message}");
    assert!(t.branch.is_some());
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_answers_a_workers_approval_without_waiting_for_anyone() {
    let mut r = rig(3, 1);
    let a = r.spawn("Tests", "Run the test suite, then commit. [approve]", &[]).await;
    let log = Mutex::new(vec![]);
    r.drive("the approved work to be done", false, &mut pass, &log, |r| r.status(&a) == "done").await;

    let control = r.control();
    let answers: Vec<Value> = std::fs::read_dir(&control)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("approval."))
        .map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap())
        .collect();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["behavior"], "allow");
    let items = r.st().store.items(&a, None).unwrap();
    let card = items.iter().find(|i| i.kind == "approval").expect("the request was recorded");
    assert_ne!(card.status.as_deref(), Some("open"), "the request was answered");
    assert!(matches!(card.status.as_deref(), Some("approved" | "allowed")), "answered yes: {:?}", card.status);
    assert!(r.st().store.open_approvals().unwrap().is_empty(), "nothing waits for the user");
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_reviewer_is_reminded_then_replaced_by_another_account() {
    let mut r = rig(3, 2);
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let log = Mutex::new(vec![]);
    // The first reviewer ends its turn (and its reminder turn) without a verdict.
    let mut policy = |_: &Thread, n: usize| if n == 0 { Act::Silent } else { Act::Pass };
    r.drive("the parser to be done", true, &mut policy, &log, |r| r.status(&a) == "done").await;

    let reviewers = r.reviewers_of(&a);
    assert_eq!(reviewers.len(), 2, "one replacement, no more");
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert_ne!(log[0].account, log[1].account, "the replacement used another account");
    assert_ne!(log[1].account, r.author.id, "never the author's account while another is free");
    let silent = r.actions(&log[0].reviewer);
    assert!(silent.contains(&"remind".to_string()) && silent.contains(&"silent".to_string()), "{silent:?}");
    assert_eq!(r.status(&log[0].reviewer), "done");
    let actions = r.actions(&a);
    assert_eq!(actions.iter().filter(|a| a.starts_with("review")).count(), 2, "{actions:?}");
    r.assert_everything_kept();
}

/// Council exited after its retirement of a silent reviewer stopped the reviewer, but before it
/// was marked done. After the restart, Council finishes the retirement instead of resuming the
/// review, and the worker gets its replacement reviewer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_reviewer_cut_off_mid_retirement_is_retired_not_resumed() {
    let mut r = rig(3, 2);
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let first = until("the first reviewer", LIMIT, || r.reviewers_of(&a).into_iter().find(|t| t.status == "working")).await;
    // Its process is in its turn. ("working" is set before the launch, and a stop that lands
    // during the launch would let the process start afterwards and review after all.)
    until("the first reviewer's turn", LIMIT, || {
        std::fs::read_dir(r.control()).unwrap().flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with("ready.") && std::fs::read_to_string(e.path()).is_ok_and(|text| text.contains(&first.task))
        })
        .then_some(())
    })
    .await;
    // Its reminder went unanswered and the retirement step began (stale now: Council exited).
    let cut_off = crate::store::now_ms() - 6 * 60_000;
    r.st()
        .store
        .conn()
        .execute(
            "INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,'','remind',?2,1),(?1,'','silent',?2,0)",
            rusqlite::params![first.id, cut_off],
        )
        .unwrap();
    stop(r.st(), &first.id).await.unwrap();
    until("the reviewer to stop", LIMIT, || (r.status(&first.id) == "stopped").then_some(())).await;
    // Its process is gone. Its turn marker carries the same task text as its replacement's, so
    // remove it, or the replacement's review would be counted twice.
    for e in std::fs::read_dir(r.control()).unwrap().flatten() {
        if e.file_name().to_string_lossy().starts_with("ready.") && std::fs::read_to_string(e.path()).is_ok_and(|text| text.contains(&first.task)) {
            std::fs::remove_file(e.path()).unwrap();
        }
    }

    let log = Mutex::new(vec![]);
    r.drive("the parser to be done", true, &mut pass, &log, |r| r.status(&a) == "done").await;
    assert_eq!(r.status(&first.id), "done", "the retirement finished");
    let actions = r.actions(&first.id);
    assert!(!actions.contains(&"resume".to_string()), "a retiring reviewer is never resumed: {actions:?}");
    assert_eq!(r.reviewers_of(&a).len(), 2, "one replacement, no more");
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert_ne!(log[0].account, first.account_id.clone().unwrap_or_default(), "the replacement used another account");
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reviewer_that_crashes_is_replaced_on_the_next_reconcile() {
    let mut r = rig(3, 2);
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let log = Mutex::new(vec![]);
    let mut policy = |_: &Thread, n: usize| if n == 0 { Act::Crash } else { Act::Pass };
    // Without heartbeat passes nothing notices the crash: the worker is already idle.
    r.drive("the first reviewer to crash", false, &mut policy, &log, |r| {
        r.reviewers_of(&a).iter().any(|t| t.status == "failed")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(r.reviewers_of(&a).len(), 1, "no replacement without a reconcile pass");
    let crashed_at = Instant::now();
    r.drive("the parser to be done", true, &mut policy, &log, |r| r.status(&a) == "done").await;
    eprintln!("crashed reviewer replaced and work done {:?} after reconcile resumed", crashed_at.elapsed());

    assert_eq!(r.reviewers_of(&a).len(), 2);
    let log = log.lock().unwrap();
    assert_eq!(log.iter().map(|e| e.act).collect::<Vec<_>>(), vec![Act::Crash, Act::Pass]);
    assert_ne!(log[0].account, log[1].account);
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_worker_holds_only_its_own_dependents() {
    let mut r = rig(2, 1);
    let stalled = r.spawn("Indexer", "Build the index. [hang]", &[]).await;
    let after_stalled = r.spawn("Search", "Search the index.", &[&stalled]).await;
    let free = r.spawn("Parser", "Implement the parser.", &[]).await;
    let after_free = r.spawn("CLI", "Wire the parser into the CLI.", &[&free]).await;
    let log = Mutex::new(vec![]);
    r.drive("independent work to finish", true, &mut pass, &log, |r| r.status(&after_free) == "done").await;

    assert_eq!(r.status(&stalled), "working", "still stalled");
    assert_eq!(r.status(&after_stalled), "queued", "its dependent waits");
    assert_eq!(r.status(&free), "done");
    // Council reports the stall (to a coordinator, when one runs) without any model.
    let now = crate::store::now_ms();
    let t = r.st().store.thread(&stalled).unwrap();
    assert_eq!(heartbeat::findings(&[(t, now - 25 * 60_000)], now, 20).len(), 1);

    std::fs::write(r.control().join("unhang"), "").unwrap();
    r.drive("the stalled branch to finish", true, &mut pass, &log, |r| r.status(&after_stalled) == "done").await;
    for id in [&stalled, &after_stalled, &free, &after_free] {
        assert_eq!(r.reviewers_of(id).len(), 1, "one review each");
    }
    r.assert_everything_kept();
}

/// A correction that finds every worker slot taken is sent on the next slot release, not left
/// for the 30-second heartbeat. Heartbeat reconcile stays off here, so only status events can
/// carry it; before the fix the Parser stayed idle and its dependent queued until the heartbeat.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_correction_held_by_a_full_pool_is_sent_when_a_slot_frees() {
    let mut r = rig(2, 1);
    // One slot stays busy the whole time.
    let stalled = r.spawn("Indexer", "Build the index. [hang]", &[]).await;
    let parser = r.spawn("Parser", "Implement the parser.", &[]).await;
    let cli = r.spawn("CLI", "Wire the parser into the CLI.", &[&parser]).await;
    until("the Parser's reviewer to start", LIMIT, || r.reviewers_of(&parser).iter().any(|t| t.status == "working").then_some(())).await;
    // The pool is full (the stalled Indexer and the reviewer), so this waits in the queue and
    // takes the reviewer's slot the moment it frees: the correction finds no slot either time.
    let late = r.spawn("Docs", "Write the docs.", &[]).await;
    assert_eq!(r.status(&late), "queued");
    let log = Mutex::new(vec![]);
    let mut policy = |t: &Thread, n: usize| if t.title == "Parser" && n == 0 { Act::Fail } else { Act::Pass };
    r.drive("the corrected Parser and its dependent", false, &mut policy, &log, |r| r.status(&cli) == "done").await;
    let actions = r.actions(&parser);
    assert_eq!(actions.iter().filter(|a| *a == "correct").count(), 1, "one correction: {actions:?}");
    assert_eq!(r.reviewers_of(&parser).len(), 2, "reviewed before and after the correction");
    assert_eq!(r.status(&late), "done");
    assert_eq!(r.status(&stalled), "working", "the busy slot never freed");
    std::fs::write(r.control().join("unhang"), "").unwrap();
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_failures_escalate_once_and_keep_dependents_held() {
    let mut r = rig(3, 1);
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let b = r.spawn("CLI", "Wire the parser into the CLI.", &[&a]).await;
    let log = Mutex::new(vec![]);
    let mut fail = |_: &Thread, _: usize| Act::Fail;
    r.drive("the escalation", true, &mut fail, &log, |r| r.actions(&a).contains(&"escalate".to_string())).await;
    // More reconcile passes change nothing.
    let sink = r.st().sink();
    for _ in 0..5 {
        heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let actions = r.actions(&a);
    assert_eq!(actions.iter().filter(|a| *a == "correct").count(), autopilot::DEFAULT_CORRECTIONS as usize, "{actions:?}");
    assert_eq!(actions.iter().filter(|a| *a == "escalate").count(), 1, "{actions:?}");
    assert_eq!(r.reviewers_of(&a).len(), autopilot::DEFAULT_CORRECTIONS as usize + 1);
    assert_ne!(r.status(&a), "done");
    assert_eq!(r.status(&b), "queued", "a dependent of failing work never starts");
    let notes = r.st().store.items(&a, None).unwrap().into_iter().filter(|i| i.text.contains("needs a decision")).count();
    assert_eq!(notes, 1, "the user is told once");
    r.assert_everything_kept();
}

/// In a project without a GitHub repository, work the queue started proves completion on local
/// review evidence (there is no publication gate to pass), so its dependents start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_only_project_releases_dependents_of_queued_work() {
    let mut r = rig_with(1, 1, false);
    r.st().settings.write().unwrap().max_workers = 0;
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let b = r.spawn("CLI", "Wire the parser into the CLI.", &[&a]).await;
    r.st().settings.write().unwrap().max_workers = 2;
    queue::start_queued(r.st(), &r.st().sink()).await;
    let log = Mutex::new(vec![]);
    r.drive("the dependent to be done", true, &mut pass, &log, |r| r.status(&b) == "done").await;
    assert_eq!(r.status(&a), "done");
    for id in [&a, &b] {
        assert_eq!(r.reviewers_of(id).len(), 1, "one review each");
        assert!(crate::optimization::completion::satisfied(&r.st().store, &r.st().store.thread(id).unwrap()).unwrap(), "the queue recorded the result");
    }
    r.assert_everything_kept();
}

/// One sample of every thread's status.
struct Sample {
    at: Duration,
    threads: Vec<(String, String, bool)>,
}

fn sampler(st: Arc<AppState>, project: String, started: Instant) -> (Arc<Mutex<Vec<Sample>>>, Arc<std::sync::atomic::AtomicBool>) {
    let samples = Arc::new(Mutex::new(vec![]));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s, x) = (samples.clone(), stop.clone());
    tokio::spawn(async move {
        while !x.load(std::sync::atomic::Ordering::Relaxed) {
            let registered: std::collections::HashSet<String> = st.workers.lock().await.keys().cloned().collect();
            if let Ok(threads) = st.store.threads(Some(&project)) {
                // A new thread reads "starting" from creation until its admission check queues or
                // launches it. Without a registered process it isn't running anything yet.
                let status = |t: &Thread| {
                    if !t.cloud && status::RUNNING.contains(&t.status.as_str()) && !registered.contains(&t.id) {
                        "unlaunched".to_string()
                    } else {
                        t.status.clone()
                    }
                };
                let threads = threads.into_iter().map(|t| (t.id.clone(), status(&t), autopilot::is_reviewer(&t))).collect();
                s.lock().unwrap().push(Sample { at: started.elapsed(), threads });
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    (samples, stop)
}

fn peak_rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
        .unwrap_or(0)
}

/// The measured baseline: a graph of independent and dependent work with one failed review,
/// recorded as numbers (see docs/orchestration-baseline.md). Set COUNCIL_BASELINE_OUT to a path
/// to write them as JSON.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn baseline_throughput_and_handoff_latency() {
    let max = 3usize;
    let mut r = rig(max as u32, 2);
    // Submit the whole graph first, then open the slots: the queue starts the work. (Spawning into
    // a running pool can fail a start outright, see docs/orchestration-baseline.md.)
    r.st().settings.write().unwrap().max_workers = 0;
    let mut roots = vec![];
    for name in ["Parser", "Lexer", "Docs", "Config", "Logging", "Metrics"] {
        roots.push(r.spawn(name, &format!("Implement {name}."), &[]).await);
    }
    let mut leaves = vec![];
    for (name, dep) in [("CLI", 0), ("Highlighter", 1), ("Site", 2)] {
        let d = roots[dep].clone();
        leaves.push(r.spawn(name, &format!("Build {name}."), &[&d]).await);
    }
    let all: Vec<String> = roots.iter().chain(&leaves).cloned().collect();
    let started = Instant::now();
    let (samples, stop) = sampler(r.st().clone(), r.project.id.clone(), started);
    r.st().settings.write().unwrap().max_workers = max as u32;
    queue::start_queued(r.st(), &r.st().sink()).await;
    let log = Mutex::new(vec![]);
    let mut policy = |t: &Thread, n: usize| if t.title == "Parser" && n == 0 { Act::Fail } else { Act::Pass };
    // The heartbeat runs every 30 s in Council; reconcile here stays off so the numbers measure
    // the event-driven path alone.
    r.drive("every task to be done", false, &mut policy, &log, |r| all.iter().all(|id| r.status(id) == "done")).await;
    let makespan = started.elapsed();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let samples = samples.lock().unwrap();

    // Slot use: running local workers (implementers and reviewers) over the limit.
    let running = |s: &Sample| s.threads.iter().filter(|(_, st, _)| status::RUNNING.contains(&st.as_str())).count();
    let done_at = |id: &str| samples.iter().find(|s| s.threads.iter().any(|(t, st, _)| t == id && st == "done")).map(|s| s.at);
    let first_not_queued = |id: &str| samples.iter().find(|s| s.threads.iter().any(|(t, st, _)| t == id && st != "queued")).map(|s| s.at);
    let mut busy = 0.0;
    let mut idle_with_work = Duration::ZERO;
    let mut span = Duration::ZERO;
    for w in samples.windows(2) {
        let dt = w[1].at - w[0].at;
        span += dt;
        let n = running(&w[0]);
        busy += n.min(max) as f64 * dt.as_secs_f64();
        // A free slot while a task whose prerequisites are all done still waits in the queue.
        let ready = w[0].threads.iter().any(|(id, st, _)| {
            st == "queued"
                && r.deps.get(id).is_some_and(|d| d.iter().all(|p| w[0].threads.iter().any(|(t, s, _)| t == p && s == "done")))
        });
        if n < max && ready {
            idle_with_work += dt;
        }
    }
    let utilization = busy / (max as f64 * span.as_secs_f64().max(1e-9));
    let peak = samples.iter().map(running).max().unwrap_or(0);
    let titles: HashMap<String, String> = r.threads().into_iter().map(|t| (t.id, t.title)).collect();
    let mut over_limit = Duration::ZERO;
    let mut over_limit_threads = std::collections::BTreeSet::new();
    for w in samples.windows(2) {
        if running(&w[0]) > max {
            over_limit += w[1].at - w[0].at;
            for (id, st, _) in &w[0].threads {
                if status::RUNNING.contains(&st.as_str()) {
                    over_limit_threads.insert(titles[id].clone());
                }
            }
        }
    }
    let handoffs: Vec<f64> = leaves
        .iter()
        .map(|id| {
            let prereq = done_at(&r.deps[id][0]).unwrap();
            first_not_queued(id).unwrap().saturating_sub(prereq).as_secs_f64() * 1000.0
        })
        .collect();
    // Review turnaround: verdict recorded -> the worker's next state (done or correcting).
    let log = log.lock().unwrap();
    let mut verdict_to_done = vec![];
    for e in log.iter().filter(|e| e.act == Act::Pass) {
        if let Some(d) = done_at(&e.target) {
            verdict_to_done.push(d.saturating_sub(e.at.saturating_duration_since(started)).as_secs_f64() * 1000.0);
        }
    }
    // Reviewer start latency: worker turn ends -> its reviewer exists.
    let mut review_start = vec![];
    for id in &all {
        let reviewers: Vec<String> = r.reviewers_of(id).into_iter().map(|t| t.id).collect();
        let mut prev_running = false;
        let mut idle_since = None;
        for s in samples.iter() {
            let st = s.threads.iter().find(|(t, _, _)| t == id).map(|(_, st, _)| st.as_str()).unwrap_or("");
            let run = status::RUNNING.contains(&st);
            if prev_running && st == "idle" {
                idle_since = Some(s.at);
            }
            prev_running = run;
            if let Some(since) = idle_since {
                if s.threads.iter().any(|(t, _, _)| reviewers.contains(t) && s.at >= since) && s.threads.iter().filter(|(t, _, _)| reviewers.contains(t)).count() > review_start.iter().filter(|(i, _)| i == id).count() {
                    review_start.push((id.clone(), (s.at - since).as_secs_f64() * 1000.0));
                    idle_since = None;
                }
            }
        }
    }
    let review_start: Vec<f64> = review_start.into_iter().map(|(_, ms)| ms).collect();
    let reviewers = r.threads().into_iter().filter(autopilot::is_reviewer).count();
    let launches = std::fs::read_to_string(r.control().join("launches.log")).unwrap_or_default().lines().count();
    let mean = |v: &[f64]| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 };
    let maxf = |v: &[f64]| v.iter().cloned().fold(0.0, f64::max);
    let report = json!({
        "scenario": "6 independent + 3 dependent tasks, 1 failed review, max_workers 3, 2 reviewer accounts",
        "tasks": all.len(),
        "makespan_ms": makespan.as_millis(),
        "slot_utilization": (utilization * 1000.0).round() / 1000.0,
        "peak_running": peak,
        "over_limit_ms": over_limit.as_millis(),
        "running_while_over_limit": over_limit_threads,
        "idle_slot_ms_with_ready_work": idle_with_work.as_millis(),
        "handoff_latency_ms": {"mean": mean(&handoffs).round(), "max": maxf(&handoffs).round()},
        "review_start_latency_ms": {"mean": mean(&review_start).round(), "max": maxf(&review_start).round(), "n": review_start.len()},
        "pass_to_done_ms": {"mean": mean(&verdict_to_done).round(), "max": maxf(&verdict_to_done).round()},
        "reviews": reviewers,
        "reviews_needed": all.len() + 1,
        "cli_launches": launches,
        "cli_launches_needed": all.len() + all.len() + 1,
        "peak_rss_mib": peak_rss_kib() / 1024,
    });
    eprintln!("baseline: {report}");
    if let Ok(path) = std::env::var("COUNCIL_BASELINE_OUT") {
        std::fs::write(path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    }
    assert_eq!(reviewers, all.len() + 1, "one review per task plus the corrected Parser, nothing duplicated");
    r.assert_everything_kept();
}
