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

/// A usage limit used to end a worker's work until someone noticed: nothing moved it to another
/// account, and nothing continued it after the reset.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_at_its_usage_limit_goes_on_with_another_account() {
    let mut r = rig(3, 2);
    let reset = crate::store::now_ms() / 1000 + 86_400;
    std::fs::write(r.control().join("reset"), reset.to_string()).unwrap();
    let a = r.spawn("Parser", "Implement the parser. [limit]", &[]).await;
    until("the limit", LIMIT, || (r.status(&a) == "usage_limit").then_some(())).await;
    // The request named its account. Only a pinned one keeps the worker there.
    let pin = |on: bool| {
        let changed = r.st().store.conn().execute(
            "UPDATE orchestration_policy SET body=json_set(body,'$.pinned',json(?2)) WHERE scope=json_array('agent',?1,'') AND json_extract(body,'$.account_id') IS NOT NULL",
            rusqlite::params![a, if on { "true" } else { "false" }]).unwrap();
        assert_eq!(changed, 1);
    };
    pin(true);
    let sink = r.st().sink();
    heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(r.status(&a), "usage_limit");
    pin(false);
    let log = Mutex::new(vec![]);
    r.drive("the moved work to finish", true, &mut pass, &log, |r| r.status(&a) == "done").await;
    let t = r.st().store.thread(&a).unwrap();
    assert_ne!(t.account_id.as_deref(), Some(r.author.id.as_str()));
    assert_eq!(r.launches_in(&a), 2, "one launch, one move");
    let log = log.lock().unwrap();
    assert!(log.iter().all(|e| Some(e.account.as_str()) != t.account_id.as_deref()), "reviewed by another account");
    r.assert_everything_kept();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_at_its_usage_limit_continues_by_itself_after_the_reset() {
    let mut r = rig(3, 1);
    let reset = crate::store::now_ms() / 1000 + 4;
    std::fs::write(r.control().join("reset"), reset.to_string()).unwrap();
    let a = r.spawn("Parser", "Implement the parser. [limit]", &[]).await;
    until("the limit", LIMIT, || (r.status(&a) == "usage_limit").then_some(())).await;
    let sink = r.st().sink();
    heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
    assert_eq!(r.status(&a), "usage_limit", "a reset this close is waited out");
    let log = Mutex::new(vec![]);
    r.drive("the continued work to finish", true, &mut pass, &log, |r| r.status(&a) == "done").await;
    assert!(crate::store::now_ms() / 1000 >= reset);
    assert_eq!(r.st().store.thread(&a).unwrap().account_id.as_deref(), Some(r.author.id.as_str()));
    let limited = r.actions(&a).iter().filter(|x| x.starts_with("limit:")).count();
    assert_eq!(limited, 1, "continued once");
    r.assert_everything_kept();
}

const GONE: &str = "No internet route";

/// A drop longer than the crash budget used to stop a worker for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_cut_off_by_lost_connections_goes_on_whenever_they_are_back() {
    let mut r = rig(3, 1);
    let sink = r.st().sink();
    let offline = r.control().join("offline");
    std::fs::write(&offline, "").unwrap();
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let tries = |r: &Rig| r.actions(&a).iter().filter(|x| x.starts_with("reconnect:")).count();
    let failed = |r: &Rig, n: usize| tries(r) == n && r.status(&a) == "failed"
        && r.st().store.items(&a, None).unwrap().iter().filter(|i| i.kind == "error" && i.text.contains(GONE)).count() == n + 1;
    // The connection comes back for a moment, again and again.
    for n in 1..=5 {
        until("the drop", LIMIT, || failed(&r, n).then_some(())).await;
        net::seen(r.st(), &sink, false).await;
        heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
        assert!(failed(&r, n), "known to be away: nothing is tried");
        if n == 5 {
            std::fs::remove_file(&offline).unwrap();
        }
        net::seen(r.st(), &sink, true).await;
    }
    let log = Mutex::new(vec![]);
    r.drive("the continued work to finish", true, &mut pass, &log, |r| r.status(&a) == "done").await;
    let actions = r.actions(&a);
    assert!(!actions.iter().any(|x| x == "escalate" || x.starts_with("resume:")), "{actions:?}");
    assert_eq!((r.launches_in(&a), tries(&r), r.reviewers_of(&a).len()), (1, 6, 1), "the same session, once per drop");
    let attempts: i64 = r.st().store.conn().query_row("SELECT attempts FROM orchestration_tasks WHERE id=?", [&a], |x| x.get(0)).unwrap();
    assert_eq!(attempts, 0, "a drop is no failed attempt");
    r.assert_everything_kept();
}

/// Its review used to be given to another reviewer, and after that to nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_cut_off_by_a_lost_connection_goes_on_and_is_not_replaced() {
    let mut r = rig(3, 2);
    let sink = r.st().sink();
    let offline = r.control().join("offline");
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let reviewer = until("the review", LIMIT, || r.reviewers_of(&a).into_iter().find(|t| t.status == "working")).await;
    let errors = |r: &Rig| r.st().store.items(&reviewer.id, None).unwrap().iter().filter(|i| i.kind == "error" && i.text.contains(GONE)).count();
    until("the reviewer's turn", LIMIT, || std::fs::read_dir(r.control()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().starts_with("ready.")).then_some(())).await;
    std::fs::write(&offline, "").unwrap();
    until("the drop and one more try", LIMIT, || (errors(&r) == 2 && r.status(&reviewer.id) == "failed").then_some(())).await;
    net::seen(r.st(), &sink, false).await;
    for _ in 0..3 {
        heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
    }
    assert_eq!((r.reviewers_of(&a).len(), errors(&r)), (1, 2), "it waits, and nobody else reviews");
    std::fs::remove_file(&offline).unwrap();
    net::seen(r.st(), &sink, true).await;
    let log = Mutex::new(vec![]);
    r.drive("the review", true, &mut pass, &log, |r| r.status(&a) == "done").await;
    assert_eq!((r.reviewers_of(&a).len(), r.launches_in(&reviewer.id)), (1, 1), "the same review");
    r.assert_everything_kept();
}

/// A worker that lost its connection twice (Council tried it again once) and still has none.
async fn cut_off_worker(r: &mut Rig, title: &str) -> String {
    std::fs::write(r.control().join("offline"), "").unwrap();
    let id = r.spawn(title, "Implement it.", &[]).await;
    until("the drop and one more try", LIMIT, || (drops(r, &id) == 2 && r.status(&id) == "failed").then_some(())).await;
    id
}

fn drops(r: &Rig, id: &str) -> usize {
    r.st().store.items(id, None).unwrap().iter().filter(|i| i.kind == "error" && i.text.contains(GONE)).count()
}

fn told_to_go_on(r: &Rig, id: &str) -> usize {
    r.st().store.items(id, None).unwrap().iter().filter(|i| i.text == net::GO_ON).count()
}

async fn ticks(r: &Rig, n: usize) {
    for _ in 0..n {
        heartbeat::tick(r.st(), &r.st().sink(), crate::store::now_ms(), false).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The message is saved before the status changes. A pass in between took the drop for a crash.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_that_is_about_to_go_on_gets_no_second_message() {
    let mut r = rig(6, 1);
    let sink = r.st().sink();
    let a = cut_off_worker(&mut r, "Parser").await;
    net::seen(r.st(), &sink, false).await;
    r.st().store.add_item(&a, "user", "Council", net::GO_ON, None, Some("sending"), None).unwrap();
    autopilot::advance(r.st(), &sink, &a).await;
    ticks(&r, 2).await;
    assert_eq!((told_to_go_on(&r, &a), r.status(&a).as_str()), (2, "failed"));
    // Council was closed before it arrived: it is sent after a while.
    let old = 6 * 60_000;
    r.st().store.conn().execute("UPDATE threads SET updated_at=updated_at-?1", [old]).unwrap();
    r.st().store.conn().execute("UPDATE thread_items SET created_at=created_at-?1", [old]).unwrap();
    net::seen(r.st(), &sink, true).await;
    ticks(&r, 1).await;
    until("the next drop", LIMIT, || (drops(&r, &a) == 3 && r.status(&a) == "failed").then_some(())).await;
    assert_eq!(told_to_go_on(&r, &a), 3);

    // The connection's return, other passes and a heartbeat at the same moment.
    let b = cut_off_worker(&mut r, "Lexer").await;
    for n in 3..=5 {
        net::seen(r.st(), &sink, false).await;
        net::seen(r.st(), &sink, true).await;
        for _ in 0..4 {
            autopilot::spawn_advance(r.st().clone(), sink.clone(), b.clone());
        }
        ticks(&r, 1).await;
        until("the next drop", LIMIT, || (drops(&r, &b) == n && r.status(&b) == "failed").then_some(())).await;
        assert_eq!(told_to_go_on(&r, &b), n - 1, "one message per drop");
    }
    for id in [&a, &b] {
        let actions = r.actions(id);
        assert!(!actions.iter().any(|x| x.starts_with("crash:") || x.starts_with("resume:")), "{actions:?}");
    }
}

/// The message is saved between two looks of the same pass, which then sees neither a lost
/// connection nor a message under way. It counted the drop as a crash.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_that_a_message_overtakes_counts_no_crash() {
    let mut r = rig(6, 1);
    let sink = r.st().sink();
    let a = cut_off_worker(&mut r, "Parser").await;
    net::seen(r.st(), &sink, false).await;
    let seen = r.st().store.thread(&a).unwrap();
    r.st().store.add_item(&a, "user", "Council", net::GO_ON, None, Some("sending"), None).unwrap();
    autopilot::advance_worker(r.st(), &sink, &seen).await.unwrap();
    let actions = r.actions(&a);
    assert!(!actions.iter().any(|x| x.starts_with("crash:") || x.starts_with("resume:")), "{actions:?}");
}

/// The planner refuses the ones too many. That is a wait, not a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn more_workers_than_places_go_on_one_after_another() {
    let mut r = rig(6, 1);
    let sink = r.st().sink();
    let mut ids = vec![];
    for n in 0..5 {
        ids.push(cut_off_worker(&mut r, &format!("W{n}")).await);
    }
    net::seen(r.st(), &sink, false).await;
    std::fs::remove_file(r.control().join("offline")).unwrap();
    net::seen(r.st(), &sink, true).await;
    let log = Mutex::new(vec![]);
    r.drive("all to finish", true, &mut pass, &log, |r| ids.iter().all(|a| r.status(a) == "done")).await;
    for id in &ids {
        let texts: Vec<String> = r.st().store.items(id, None).unwrap().into_iter().map(|i| i.text).collect();
        assert!(!texts.iter().any(|x| x.contains("could not continue")), "{texts:?}");
        let sends = r.actions(id).iter().filter(|x| x.starts_with("reconnect:")).count();
        assert_eq!(sends, 2, "one per drop");
    }
}

/// Offline over a weekend, with Council closed or the computer asleep.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_cut_off_for_days_still_goes_on() {
    let mut r = rig(3, 1);
    let sink = r.st().sink();
    let a = cut_off_worker(&mut r, "Parser").await;
    until("Council to take it on", LIMIT, || (r.actions(&a).iter().filter(|x| x.starts_with("drop:")).count() == 2).then_some(())).await;
    {
        let (c, ms) = (r.st().store.conn(), 60 * 60 * 60_000_i64);
        c.execute("UPDATE threads SET updated_at=updated_at-?1", [ms]).unwrap();
        c.execute("UPDATE thread_items SET created_at=created_at-?1", [ms]).unwrap();
        c.execute("UPDATE autopilot_actions SET created_at=created_at-?1", [ms]).unwrap();
    }
    std::fs::remove_file(r.control().join("offline")).unwrap();
    net::seen(r.st(), &sink, false).await;
    net::seen(r.st(), &sink, true).await;
    let log = Mutex::new(vec![]);
    r.drive("the continued work to finish", true, &mut pass, &log, |r| r.status(&a) == "done").await;
    assert_eq!(r.launches_in(&a), 1);
}

/// What a person stopped or closed stays so, and real failures still use up the retries.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_worker_that_waits_for_the_connection_goes_on() {
    let mut r = rig(4, 1);
    let sink = r.st().sink();
    let mut ids = vec![];
    for title in ["Parser", "Lexer", "Docs"] {
        ids.push(cut_off_worker(&mut r, title).await);
    }
    net::seen(r.st(), &sink, false).await;
    super::stop(r.st(), &ids[0]).await.unwrap();
    until("the stop", LIMIT, || (r.status(&ids[0]) == "stopped").then_some(())).await;
    r.st().store.set_thread_status(&ids[1], "done", None).unwrap();
    // Three real failures before this drop, with max_retries at 2.
    r.st().store.conn().execute("UPDATE orchestration_tasks SET attempts=4 WHERE id=?", [&ids[2]]).unwrap();
    net::seen(r.st(), &sink, true).await;
    ticks(&r, 5).await;
    assert!(ids.iter().all(|id| told_to_go_on(&r, id) == 1), "{:?}", r.summary());
    assert!(r.actions(&ids[2]).iter().any(|x| x == "escalate"));
}

/// A crashed worker that found no free slot within ten minutes used to be forgotten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_that_waits_long_for_a_slot_is_still_resumed() {
    let mut r = rig(1, 1);
    let a = r.spawn("Parser", "Implement the parser. [crash-once]", &[]).await;
    let b = r.spawn("Lexer", "Write the lexer. [hang]", &[]).await;
    until("the crash", LIMIT, || (r.status(&a) == "failed").then_some(())).await;
    let sink = r.st().sink();
    until("the only slot to be taken", LIMIT, || (r.status(&b) == "working").then_some(())).await;
    until("the crash to be seen", LIMIT, || r.actions(&a).iter().any(|x| x.starts_with("crash:")).then_some(())).await;
    heartbeat::tick(r.st(), &sink, crate::store::now_ms(), false).await;
    assert_eq!(r.status(&a), "failed");
    // Twenty minutes pass.
    {
        let c = r.st().store.conn();
        let was: i64 = c.query_row("SELECT updated_at FROM threads WHERE id=?1", [&a], |x| x.get(0)).unwrap();
        let old = was - 20 * MINUTE;
        c.execute("UPDATE threads SET updated_at=?2 WHERE id=?1", rusqlite::params![a, old]).unwrap();
        c.execute("UPDATE autopilot_actions SET action=?2 WHERE thread_id=?1 AND action=?3", rusqlite::params![a, format!("crash:{old}"), format!("crash:{was}")]).unwrap();
    }
    std::fs::write(r.control().join("unhang"), "").unwrap();
    let log = Mutex::new(vec![]);
    r.drive("both to finish", true, &mut pass, &log, |r| r.status(&a) == "done" && r.status(&b) == "done").await;
    r.assert_everything_kept();
}

const MINUTE: i64 = 60_000;

/// A finished worker whose head waits for a Codex cloud reviewer. The provider is only a stored
/// monitor record: nothing here launches a cloud task. An earlier review of this head was replaced
/// already, so this one is only reported (see [`CloudReview::first`]).
struct CloudReview {
    r: Rig,
    worker: String,
    head: String,
    reviewer: String,
}

impl CloudReview {
    async fn new() -> Self {
        let mut r = rig(3, 1);
        r.st().settings.write().unwrap().cloud_first = false;
        // A seat nobody has used yet: its notes stay in the store, where the test reads them.
        r.st().store.create_thread_kind(&r.project.id, "Coordinator", "Project chat", "claude", &r.author.id, None, "read_only", "user", "coordinator").unwrap();
        r.st().settings.write().unwrap().autonomous_handoffs = false;
        let worker = r.spawn("Parser", "Implement the parser.", &[]).await;
        until("the worker to finish", LIMIT, || (r.status(&worker) == "idle").then_some(())).await;
        let head = current_head(r.st(), &r.st().store.thread(&worker).unwrap()).await.unwrap();
        let codex = r.st().store.add_account(BackendKind::Codex, "codex", Some(&r._root.path().join("acct-codex"))).unwrap();
        let review = r.st().store.insert_thread(&r.project.id, "Review: Parser", "Review it.", "codex", &codex.id, None, "read_only", autopilot::ORIGIN, "worker", true).unwrap();
        // The store steps of a real cloud launch, up to the acknowledged session.
        r.st().store.reserve_branch(&review.id, &r.project, "codex/review", "main").unwrap();
        r.st().store.set_thread_cloud(&review.id, None, "codex/review", "main").unwrap();
        r.st().store.set_thread_started(&review.id).unwrap();
        r.st().store.begin_cloud_dispatch(&review.id).unwrap();
        r.st().store.pin_codex_session(&review.id, 0, "cloud-review-1").unwrap();
        r.st().settings.write().unwrap().autonomous_handoffs = true;
        autopilot::sync_enabled(r.st());
        autopilot::history(r.st(), &worker).unwrap();
        let old = crate::store::now_ms() - 200 * MINUTE;
        {
            let c = r.st().store.conn();
            c.execute("UPDATE autopilot_actions SET created_at=?1 WHERE action='enabled_since'", [old]).unwrap();
            c.execute(
                "INSERT INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,'review:1',?3,?4,1)",
                rusqlite::params![worker, head, review.id, old],
            )
            .unwrap();
            c.execute(
                "INSERT INTO autopilot_actions(thread_id,sha,action,created_at,completed) VALUES(?1,?2,'lost:earlier',?3,1)",
                rusqlite::params![worker, head, old],
            )
            .unwrap();
            c.execute(
                "UPDATE threads SET generation=1,started_at=?2,updated_at=?2 WHERE id=?1",
                rusqlite::params![review.id, old],
            )
            .unwrap();
            c.execute(
                "INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)",
                rusqlite::params![review.id, json!({"task_kind":"review","review_of":worker}).to_string()],
            )
            .unwrap();
        }
        let f = CloudReview { r, worker, head, reviewer: review.id };
        f.lost(1, 60);
        f
    }

    /// The first lost review of this head.
    async fn first() -> Self {
        let f = Self::new().await;
        f.r.st().store.conn().execute("DELETE FROM autopilot_actions WHERE action='lost:earlier'", []).unwrap();
        f
    }

    fn set(&self, status: &str, generation: i64, monitor: Value) {
        let c = self.r.st().store.conn();
        c.execute(
            "UPDATE threads SET status=?2,generation=?3,cloud_monitor=?4 WHERE id=?1",
            rusqlite::params![self.reviewer, status, generation, monitor.to_string()],
        )
        .unwrap();
    }

    /// T497: acknowledged and locally working, but the stream dropped `minutes` ago.
    fn lost(&self, generation: i64, minutes: i64) {
        let at = crate::store::now_ms() - minutes * MINUTE;
        self.set("working", generation, json!({"state":"unknown","disconnected":true,"since":at,"last_event":at,
            "last_activity":at,"last_check":at,"transport_error":at}));
    }

    async fn tick(&self) {
        heartbeat::tick(self.r.st(), &self.r.st().sink(), crate::store::now_ms(), false).await;
    }

    /// What the coordinator was told about lost reviews.
    fn told(&self) -> Vec<String> {
        self.r.st().store.coordinator_notes().unwrap().into_iter().map(|n| n.text).filter(|t| t.contains("Its outcome is unknown")).collect()
    }

    fn lost_actions(&self) -> Vec<(String, String)> {
        let all = autopilot::history(self.r.st(), &self.worker).unwrap();
        all.into_iter().filter(|c| c.action.starts_with("lost-review:")).map(|c| (c.sha, c.action)).collect()
    }

    /// The remote task was neither messaged, resumed, retired nor replaced, and the worker kept
    /// everything it holds.
    fn assert_untouched(&self) {
        let store = &self.r.st().store;
        assert_eq!(self.r.reviewers_of(&self.worker).len(), 1, "no second reviewer");
        assert!(store.items(&self.reviewer, None).unwrap().is_empty(), "nothing was sent to the reviewer");
        assert!(self.r.actions(&self.reviewer).is_empty(), "{:?}", self.r.actions(&self.reviewer));
        assert_ne!(self.r.status(&self.reviewer), "done");
        let worker = store.thread(&self.worker).unwrap();
        assert_eq!(worker.status, "idle", "unknown is not a pass");
        assert!(worker.branch.is_some() && Path::new(worker.worktree_path.as_deref().unwrap()).exists());
        assert!(!store.items(&self.worker, None).unwrap().iter().any(|i| i.kind == "review"));
        let actions = self.r.actions(&self.worker);
        assert!(!actions.iter().any(|a| matches!(a.as_str(), "escalate" | "done" | "correct")), "{actions:?}");
        assert!(autopilot::web_session_active(store, &worker).unwrap(), "a report never ends the worker's own hold");
        self.r.assert_everything_kept();
    }

    /// The reviewer's turn is verified as completed with this verdict line.
    async fn completes(&self, verdict: &str) {
        let now = crate::store::now_ms();
        self.r.st().store.add_item(&self.reviewer, "assistant", "Codex", &format!("Checked it.\nCOUNCIL_VERDICT: {verdict} {}", self.head), None, None, None).unwrap();
        self.set("idle", 1, json!({"state":"completed","disconnected":true,"since":now,"last_event":now,"last_activity":now}));
        autopilot::advance(self.r.st(), &self.r.st().sink(), &self.reviewer).await;
    }
}

/// A lost review never leaves its worker waiting for someone: another one takes its place, here
/// without a Claude web account, and also when Council (0.1.63 or this version) was closed since.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_review_is_replaced_wherever_one_can_run() {
    for restarted in [false, true] {
        let f = CloudReview::first().await;
        f.lost(1, 40);
        f.tick().await;
        assert_eq!(f.r.reviewers_of(&f.worker).len(), 1, "still within its time");
        f.lost(1, 60);
        if restarted {
            f.r.st().store.mark_threads_interrupted().unwrap();
        }
        tokio::join!(f.tick(), f.tick());
        f.r.drive("the other review to pass", false, &mut |_, _| Act::Pass, &Mutex::new(vec![]), |r| r.status(&f.worker) == "done").await;
        assert_eq!(f.r.reviewers_of(&f.worker).len(), 2, "restarted={restarted}");
        assert!(f.told().is_empty(), "nobody has to decide anything: {:?}", f.told());
        assert!(f.r.st().store.items(&f.reviewer, None).unwrap().is_empty(), "the lost one is left alone");
    }
}

/// Regression (T497): a reviewer whose stream dropped left its worker waiting forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_cloud_review_is_reported_once_and_a_late_pass_still_counts() {
    let f = CloudReview::new().await;
    f.lost(1, 40);
    f.tick().await;
    assert!(f.told().is_empty(), "still within its time");

    f.lost(1, 46);
    // Concurrent passes and later ticks add nothing.
    tokio::join!(f.tick(), f.tick());
    f.tick().await;
    let told = f.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(&f.head[..8]) && told[0].contains("cloud-review-1") && told[0].contains("neither a pass nor a fail"), "{told:?}");
    assert_eq!(f.lost_actions(), [(f.head.clone(), format!("lost-review:{}:1", f.reviewer))]);
    f.assert_untouched();

    f.completes("PASS").await;
    until("the worker to be done", LIMIT, || (f.r.status(&f.worker) == "done").then_some(())).await;
    assert_eq!(f.r.status(&f.reviewer), "done");
    assert_eq!(f.told().len(), 1);
    assert_eq!(f.r.reviewers_of(&f.worker).len(), 1);
}

/// A late failure takes the ordinary correction path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_failure_of_a_reported_review_is_sent_back() {
    let f = CloudReview::new().await;
    f.tick().await;
    assert_eq!(f.told().len(), 1);
    f.completes("FAIL").await;
    until("the correction", LIMIT, || f.r.actions(&f.worker).contains(&"correct".to_string()).then_some(())).await;
    assert_ne!(f.r.status(&f.worker), "done");
}

/// A restart stops the local monitor and restoring it starts a new generation, but it is still the
/// same lost turn: no second report, no message to it and no replacement. Losing a later attempt is new.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_neither_repeats_the_report_nor_disturbs_the_lost_review() {
    let f = CloudReview::new().await;
    f.tick().await;
    assert_eq!(f.told().len(), 1);

    // Council exits: its status loop ends, and a fresh process opens the same database.
    *f.r.st().status_tx.lock().unwrap() = None;
    let root = f.r._root.path();
    let h2 = host(root, &root.join("council.db"), &root.join("claude"));
    h2.st.settings.write().unwrap().cloud_first = false;
    h2.st.store.mark_threads_interrupted().unwrap();
    assert_eq!(f.r.status(&f.reviewer), "stopped");
    for _ in 0..2 {
        heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    }
    assert_eq!(f.told().len(), 1);
    f.assert_untouched();
    let codex = h2.st.store.thread(&f.reviewer).unwrap();
    let restored = h2.st.store.begin_codex_run(&f.reviewer, codex.account_id.as_deref().unwrap(), 1, false).unwrap();
    assert_eq!(restored.generation, 2);
    heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(f.told().len(), 1, "the same lost turn under a new monitor");
    f.assert_untouched();

    // The report is an hour old when someone's follow-up to the task is lost as well.
    h2.st.store.conn().execute("UPDATE autopilot_actions SET created_at=created_at-?1 WHERE action LIKE 'lost-review:%'", [60 * MINUTE]).unwrap();
    f.lost(2, 46);
    heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    assert_eq!(f.told().len(), 2);
    assert_eq!(f.lost_actions().len(), 2);
    f.assert_untouched();
}

/// Council was closed when the bound passed: the first pass after the restart reports it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_lost_while_council_was_closed_is_reported_after_the_restart() {
    let f = CloudReview::new().await;
    f.lost(1, 10);
    f.r.st().store.mark_threads_interrupted().unwrap();
    f.tick().await;
    assert!(f.told().is_empty());
    f.assert_untouched();
    f.lost(1, 46);
    f.r.st().store.mark_threads_interrupted().unwrap();
    f.tick().await;
    f.tick().await;
    assert_eq!(f.told().len(), 1);
    f.assert_untouched();
}

/// An exit while a lost review is being reported leaves either the whole report or none of it, so
/// the pass after a restart neither repeats nor loses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_report_is_completed_or_absent_never_repeated() {
    let f = CloudReview::new().await;
    let store = &f.r.st().store;
    let said = || store.items(&f.worker, None).unwrap().iter().filter(|i| i.text.contains("Its outcome is unknown")).count();
    // Cut off at each write in turn.
    for table in ["thread_items", "coordinator_notes"] {
        store.conn().execute_batch(&format!("CREATE TRIGGER cut AFTER INSERT ON {table} WHEN NEW.text LIKE '%outcome is unknown%' BEGIN SELECT RAISE(ABORT,'exit'); END")).unwrap();
        f.tick().await;
        assert_eq!((f.told().len(), said(), f.lost_actions().len()), (0, 0, 0), "{table}");
        store.conn().execute_batch("DROP TRIGGER cut").unwrap();
    }
    f.tick().await;
    assert_eq!((f.told().len(), said()), (1, 1));
    let waiting = |st: &AppState| st.pending_notes.lock().unwrap().get(&f.r.project.id).map_or(0, |n| n.iter().filter(|n| n.text().contains("Its outcome is unknown")).count());
    assert_eq!(waiting(f.r.st()), 1, "the running coordinator gets it without a restart");

    // Even a claim left looking unfinished and long stale is not taken over.
    store.conn().execute("UPDATE autopilot_actions SET completed=0,created_at=created_at-?1 WHERE action LIKE 'lost-review:%'", [30 * MINUTE]).unwrap();
    f.lost(1, 80);
    *f.r.st().status_tx.lock().unwrap() = None;
    let root = f.r._root.path();
    let h2 = host(root, &root.join("council.db"), &root.join("claude"));
    h2.st.settings.write().unwrap().cloud_first = false;
    for _ in 0..2 {
        heartbeat::tick(&h2.st, &h2.st.sink(), crate::store::now_ms(), false).await;
    }
    assert_eq!((f.told().len(), said(), waiting(&h2.st)), (1, 1, 1));
    f.assert_untouched();
}

/// Only the local monitor failed: the remote review may still be running, so it isn't replaced
/// until its outcome is known.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_local_monitor_does_not_start_a_second_review() {
    let f = CloudReview::new().await;
    let failed = |state: &str, minutes: i64| {
        let at = crate::store::now_ms() - minutes * MINUTE;
        f.set("failed", 1, json!({"state":state,"disconnected":true,"since":at,"last_event":at}));
    };
    failed("unknown", 5);
    f.tick().await;
    f.assert_untouched();
    assert!(f.told().is_empty());
    failed("unknown", 46);
    f.tick().await;
    f.tick().await;
    f.assert_untouched();
    assert_eq!(f.told().len(), 1);

    // The provider reports that the turn failed: now it is replaced, once.
    failed("failed", 0);
    let log = Mutex::new(vec![]);
    f.r.drive("the replacement to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
    assert_eq!(f.r.reviewers_of(&f.worker).len(), 2);
}

/// Council exited, or lost Codex's answer, after it asked for the review: the task may exist. It is
/// reported once and never started a second time by itself. A request that never went out, or that
/// Codex refused, is replaced as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_launch_without_a_task_id_is_never_repeated() {
    let fail = |f: &CloudReview, phase: &str, error: &str| {
        f.set("failed", 1, Value::Null);
        f.r.st().store.conn().execute("UPDATE threads SET cloud_phase=?2,session_id=NULL,cloud_monitor=NULL,error=?3 WHERE id=?1",
            rusqlite::params![f.reviewer, phase, error]).unwrap();
    };
    let f = CloudReview::new().await;
    fail(&f, "sent", "Cloud launch interrupted. Check the provider manually. No automatic retry.");
    for _ in 0..3 {
        f.tick().await;
    }
    f.assert_untouched();
    let told = || f.r.st().store.coordinator_notes().unwrap().into_iter().filter(|n| n.text.contains("never got a task it can trust")).count();
    assert_eq!(told(), 1);
    // The user looked and found nothing running.
    mark_done(f.r.st(), &f.r.st().sink(), &f.reviewer).await.unwrap();
    let log = Mutex::new(vec![]);
    f.r.drive("the replacement to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
    assert_eq!(f.r.reviewers_of(&f.worker).len(), 2);
    assert_eq!(told(), 1);

    for (phase, error) in [("configured", "Cloud launch interrupted."), ("sent", "Codex did not accept the cloud task: rate limit"), ("sent", "Could not prepare the cloud launcher. No prompt sent.")] {
        let f = CloudReview::new().await;
        fail(&f, phase, error);
        let log = Mutex::new(vec![]);
        f.r.drive("the replacement to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
        assert_eq!(f.r.reviewers_of(&f.worker).len(), 2, "{phase}: {error}");
    }
}

/// The alert is said once, so it must reach a coordinator that is opened only afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_review_is_kept_for_a_coordinator_that_is_opened_later() {
    let f = CloudReview::new().await;
    f.r.st().store.conn().execute("DELETE FROM threads WHERE kind='coordinator'", []).unwrap();
    f.tick().await;
    f.tick().await;
    assert_eq!(f.told().len(), 1);
    let waiting = f.r.st().pending_notes.lock().unwrap().get(&f.r.project.id).map_or(0, Vec::len);
    assert_eq!(waiting, 1);
}

/// Council's own restart and recovery window say nothing about the review, so they don't put off
/// the report. A stop by the user does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_stop_by_the_user_restarts_the_lost_review_clock() {
    let f = CloudReview::new().await;
    f.lost(1, 60);
    let store = &f.r.st().store;
    store.mark_threads_interrupted().unwrap();
    let t = store.thread(&f.reviewer).unwrap();
    let begun = crate::store::now_ms() - 40_000;
    let restored = store.begin_codex_recovery(&t, begun).unwrap();
    store.expire_codex_recovery(&restored, begun + 30_000).unwrap().unwrap();
    f.tick().await;
    assert_eq!(f.told().len(), 1);
    assert_eq!(f.r.reviewers_of(&f.worker).len(), 1);

    let f = CloudReview::new().await;
    f.set("stopped", 1, json!({"state":"unknown","disconnected":true,"since":1,"last_event":1}));
    f.r.st().store.conn().execute("UPDATE threads SET updated_at=?2,error=NULL WHERE id=?1", rusqlite::params![f.reviewer, crate::store::now_ms() - MINUTE]).unwrap();
    f.tick().await;
    assert!(f.told().is_empty());
}

/// Someone gave the reviewer another turn while Council was reading the branch on GitHub. What it
/// decided about the old turn must not stop, finish or prompt the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decision_about_an_older_turn_never_touches_a_newer_one() {
    let done = |at: i64| json!({"state":"completed","disconnected":true,"since":at,"last_event":at,"last_activity":at});
    let now = crate::store::now_ms();
    type Change = fn(&CloudReview, Value);
    let newer: [(&str, Change); 3] = [
        ("restored in a new run", |f, m| f.set("idle", 2, m)),
        ("another turn in the same run", |f, _| {
            let at = crate::store::now_ms();
            f.set("idle", 1, json!({"state":"completed","disconnected":true,"since":at,"last_event":at,"last_activity":at}));
        }),
        ("a follow-up on its way", |f, m| {
            f.set("idle", 1, m);
            let t = f.r.st().store.thread(&f.reviewer).unwrap();
            f.r.st().store.enqueue_codex_followup(&t, "User", "Look again").unwrap();
        }),
    ];
    for (what, change) in newer {
        let f = CloudReview::new().await;
        f.set("idle", 1, done(now - MINUTE));
        let seen = f.r.st().store.thread(&f.reviewer).unwrap();
        change(&f, done(now - MINUTE));
        // The worker moved on, so the old turn's review is obsolete and would be finished.
        f.r.st().store.conn().execute("UPDATE autopilot_actions SET sha=?2 WHERE thread_id=?1 AND action='review:1'", rusqlite::params![f.worker, "a".repeat(40)]).unwrap();
        autopilot::reviewer_finished(f.r.st(), &f.r.st().sink(), &seen, &f.worker).await;
        assert!(!mark_done_if(f.r.st(), &f.r.st().sink(), &seen).await.unwrap(), "{what}");
        assert_eq!(f.r.status(&f.reviewer), "idle", "{what}");
        assert!(f.r.actions(&f.reviewer).is_empty(), "{what}: {:?}", f.r.actions(&f.reviewer));
    }
    // The same turn is finished.
    let f = CloudReview::new().await;
    f.set("idle", 1, done(now - MINUTE));
    let seen = f.r.st().store.thread(&f.reviewer).unwrap();
    assert!(mark_done_if(f.r.st(), &f.r.st().sink(), &seen).await.unwrap());
    assert_eq!(f.r.status(&f.reviewer), "done");
}

/// Marking the lost reviewer done by hand is the explicit go-ahead for a replacement.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_review_marked_done_by_hand_is_replaced_once() {
    let f = CloudReview::new().await;
    f.tick().await;
    f.assert_untouched();
    mark_done(f.r.st(), &f.r.st().sink(), &f.reviewer).await.unwrap();
    let log = Mutex::new(vec![]);
    f.r.drive("the replacement to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
    assert_eq!(f.r.reviewers_of(&f.worker).len(), 2);
}

/// The branch moved on before the lost review answered. Its verdict counts for nothing, and the
/// obsolete reviewer is finished without another prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_verdict_for_a_superseded_head_is_never_followed_up() {
    for verdict in ["PASS", "FAIL"] {
        let f = CloudReview::new().await;
        f.tick().await;
        let wt = f.r.st().store.thread(&f.worker).unwrap().worktree_path.unwrap();
        git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "more"]).unwrap();
        f.completes(verdict).await;
        f.tick().await;
        let sent: Vec<_> = f.r.st().store.items(&f.reviewer, None).unwrap().into_iter().filter(|i| i.kind != "assistant").collect();
        assert!(sent.is_empty(), "{verdict}: {sent:?}");
        assert!(!f.r.actions(&f.reviewer).iter().any(|a| matches!(a.as_str(), "remind" | "resume")), "{verdict}");
        assert_eq!(f.r.status(&f.reviewer), "done", "{verdict}");

        let log = Mutex::new(vec![]);
        f.r.drive("the new head to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 1, "{verdict}: only the new head is reviewed");
        assert_ne!(log[0].sha, f.head);
        assert!(!f.r.actions(&f.worker).contains(&"correct".to_string()), "{verdict}: an old finding is never sent back");
    }
}

/// A connected review may run for hours, and one hidden by the user or whose worker has moved on is
/// left alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn long_connected_hidden_and_superseded_reviews_are_not_reported() {
    let f = CloudReview::new().await;
    let now = crate::store::now_ms();
    f.set("working", 1, json!({"state":"live","disconnected":false,"stream_generation":1,"since":now - 180 * MINUTE,
        "last_event":now - 170 * MINUTE,"last_activity":now - 170 * MINUTE,"last_check":now - 180 * MINUTE}));
    f.tick().await;
    assert!(f.told().is_empty(), "a long turn on a live stream");
    f.assert_untouched();

    // Only a stopped review can be hidden; it stays hidden until it runs again.
    f.lost(1, 60);
    f.r.st().store.mark_threads_interrupted().unwrap();
    let hidden = [f.reviewer.clone()];
    let out = crate::orchestration::archive::archive(&f.r.st().store.conn(), &f.r.project.id, &hidden, "hidden", now).unwrap();
    assert_eq!(out.archived, hidden);
    f.tick().await;
    assert!(f.told().is_empty(), "hidden by the user");
    f.assert_untouched();

    // The worker is busy again (a user's message, say): its old head is no longer waiting. Busy
    // first, or a pass still under way could rightly report the review.
    f.r.st().store.set_thread_status(&f.worker, "working", None).unwrap();
    crate::orchestration::archive::restore(&f.r.st().store.conn(), &f.r.project.id, &hidden).unwrap();
    f.lost(1, 60);
    f.tick().await;
    assert!(f.told().is_empty());

    // Its new commit gets its own reviewer and passes, whatever became of the old review.
    let wt = f.r.st().store.thread(&f.worker).unwrap().worktree_path.unwrap();
    git::git(Path::new(&wt), &["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "--allow-empty", "-qm", "more"]).unwrap();
    f.r.st().store.set_thread_status(&f.worker, "idle", None).unwrap();
    let log = Mutex::new(vec![]);
    f.r.drive("the new head to pass", true, &mut pass, &log, |r| r.status(&f.worker) == "done").await;
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert_ne!(log[0].sha, f.head);
    assert!(f.told().is_empty() && f.lost_actions().is_empty(), "a superseded head is never reported: {:?} {:?}", f.lost_actions(), autopilot::history(f.r.st(), &f.worker));
    assert_eq!(f.r.status(&f.reviewer), "working", "the old review is left as it is");
}

/// Someone else's recorded pass for the same head finishes the worker without the lost review.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manual_review_finishes_a_worker_whose_cloud_review_was_lost() {
    let f = CloudReview::new().await;
    f.tick().await;
    assert_eq!(f.told().len(), 1);
    let st = f.r.st();
    let manual = st.store.create_thread(&f.r.project.id, "Manual review", "Review it.", "claude", &f.r.reviewers[0].id, None, "read_only", "user").unwrap();
    let grant = Grant { owner: Owner::Worker, project_id: f.r.project.id.clone(), thread_id: manual.id };
    crate::mcp::tools::call(st, &grant, "record_review", &json!({"id": f.worker, "expected_sha": f.head, "passed": true, "summary": "Checked by hand."})).await.unwrap();
    until("the worker to be done", LIMIT, || (f.r.status(&f.worker) == "done").then_some(())).await;
    assert_eq!(f.r.status(&f.reviewer), "working", "the lost review is left as it is");
    assert_eq!(f.told().len(), 1);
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

/// Regression: a pass that read the worker as idle, just before a correction started its next turn,
/// saw the half-done fix as uncommitted work and asked it to commit, mid-turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_with_an_outdated_worker_ignores_its_unfinished_turn() {
    // A free slot: without one, the commit request is withdrawn anyway.
    let mut r = rig(3, 1);
    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let seen = until("the first turn to end", LIMIT, || Some(r.st().store.thread(&a).unwrap()).filter(|t| t.status == "idle")).await;
    until("its review", LIMIT, || (!r.reviewers_of(&a).is_empty()).then_some(())).await;
    // Its next turn has begun and changed a file.
    tokio::time::sleep(Duration::from_millis(5)).await;
    r.st().store.set_thread_status(&a, "working", None).unwrap();
    std::fs::write(Path::new(seen.worktree_path.as_deref().unwrap()).join("work.txt"), "half a fix").unwrap();
    autopilot::advance_worker(r.st(), &r.st().sink(), &seen).await.unwrap();
    assert!(!r.actions(&a).contains(&"commit".to_string()), "{:?}", r.actions(&a));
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

// The accounts a project allows (see `worker_accounts`).

impl Rig {
    fn allow(&self, st: &AppState, accounts: &[&Account]) {
        let mut p = project_input(&st.store.project(&self.project.id).unwrap());
        p.default_worker_accounts = accounts.iter().map(|a| a.id.clone()).collect();
        st.store.update_project(&self.project.id, &p).unwrap();
    }

    fn codex(&self) -> Account {
        self.st().settings.write().unwrap().cloud_first = false;
        self.st().store.add_account(BackendKind::Codex, "codex", Some(&self._root.path().join("acct-codex"))).unwrap()
    }

    fn told(&self, text: &str) -> usize {
        self.st().store.coordinator_notes().unwrap().iter().filter(|n| n.text.contains(text)).count()
    }

    /// A worker that finished while handoffs were off, with every worker slot taken since: its
    /// review waits in the queue as soon as handoffs are on.
    async fn finished_and_full(&mut self) -> (String, String) {
        self.st().store.create_thread_kind(&self.project.id, "Coordinator", "Project chat", "claude", &self.author.id, None, "read_only", "user", "coordinator").unwrap();
        self.st().settings.write().unwrap().autonomous_handoffs = false;
        let a = self.spawn("Parser", "Implement the parser.", &[]).await;
        until("the worker to finish", LIMIT, || (self.status(&a) == "idle").then_some(())).await;
        let busy = self.st().store.insert_thread(&self.project.id, "Busy", "occupied", "claude", &self.author.id, None, "read_only", "user", "worker", false).unwrap();
        self.st().store.set_thread_status(&busy.id, "working", None).unwrap();
        self.st().settings.write().unwrap().autonomous_handoffs = true;
        autopilot::sync_enabled(self.st());
        autopilot::history(self.st(), &a).unwrap();
        self.st().store.conn().execute("UPDATE autopilot_actions SET created_at=1 WHERE action='enabled_since'", []).unwrap();
        (a, busy.id)
    }

    async fn ticks(&self, st: &Arc<AppState>, n: usize) {
        for _ in 0..n {
            heartbeat::tick(st, &st.sink(), crate::store::now_ms(), false).await;
        }
    }
}

/// The reported fault: a project with only Claude accounts ticked still had its reviews, and the
/// replacement of a silent one, go to Codex, which other-provider-first prefers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reviews_and_replacements_keep_to_the_projects_accounts() {
    let mut r = rig(3, 3);
    let codex = r.codex();
    let author = r.st().store.insert_thread(&r.project.id, "Author", "task", "claude", &r.author.id, None, "edit_in_worktree", "user", "worker", false).unwrap();
    let pick = |r: &Rig| autopilot::reviewer_accounts(r.st(), &r.st().store.project(&r.project.id).unwrap(), &author, 1, &[]).unwrap()[0].id.clone();
    assert_eq!(pick(&r), codex.id, "nothing ticked: as before");
    r.allow(r.st(), &[&r.author, &r.reviewers[0], &codex]);
    assert_eq!(pick(&r), codex.id, "mixed: another provider first, as before");
    r.st().store.delete_thread(&author.id).unwrap();
    r.allow(r.st(), &[&r.author, &r.reviewers[0], &r.reviewers[1]]);

    let a = r.spawn("Parser", "Implement the parser.", &[]).await;
    let log = Mutex::new(vec![]);
    let mut policy = |_: &Thread, n: usize| if n == 0 { Act::Silent } else { Act::Pass };
    r.drive("the parser to be done", true, &mut policy, &log, |r| r.status(&a) == "done").await;
    let mut used: Vec<_> = r.reviewers_of(&a).into_iter().filter_map(|t| t.account_id).collect();
    used.sort();
    let mut expected = vec![r.reviewers[0].id.clone(), r.reviewers[1].id.clone()];
    expected.sort();
    assert_eq!(used, expected);
    r.assert_everything_kept();
}

/// An account left out after its review was queued: the review is replaced before it starts, also
/// across a restart, and waits with the reason while nobody can take it. Never two at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_review_whose_account_is_left_out_never_starts_there() {
    let mut r = rig(1, 2);
    let (a, busy) = r.finished_and_full().await;
    r.ticks(r.st(), 1).await;
    let first = r.reviewers_of(&a).remove(0);
    assert_eq!(first.status, "queued", "{:?}", first.error);
    let (left_out, other) = if first.account_id.as_deref() == Some(r.reviewers[0].id.as_str()) { (0, 1) } else { (1, 0) };

    // Nobody left who may: only an account that was removed since is ticked.
    let mut p = project_input(&r.st().store.project(&r.project.id).unwrap());
    p.default_worker_accounts = vec!["removed".into()];
    r.st().store.update_project(&r.project.id, &p).unwrap();

    // Council exits, and a fresh process opens the same database with a free slot.
    *r.st().status_tx.lock().unwrap() = None;
    let root = r._root.path().to_path_buf();
    r.h = host(&root, &root.join("council.db"), &root.join("claude"));
    r.st().settings.write().unwrap().max_workers = 1;
    r.st().store.set_thread_status(&busy, "done", None).unwrap();
    r.ticks(r.st(), 3).await;
    let waiting = r.reviewers_of(&a);
    assert_eq!((waiting.len(), &waiting[0].id, waiting[0].status.as_str(), waiting[0].generation), (1, &first.id, "queued", 0));
    let why = queue::waiting_for(r.st(), &waiting[0]).unwrap()["reason"].as_str().unwrap().to_string();
    assert!(why.contains(&r.reviewers[left_out].name) && why.contains("no longer among this project's worker accounts"), "{why}");
    assert_eq!(r.told("none of them is set up any more"), 1, "said once");

    // Another account is allowed: one review there, and the old one is gone.
    r.allow(r.st(), &[&r.reviewers[other]]);
    r.ticks(r.st(), 2).await;
    let now = r.reviewers_of(&a);
    assert_eq!(now.len(), 1, "{:?} {:?} {:?}", r.summary(), autopilot::history(r.st(), &a), r.st().store.items(&a, None).unwrap().iter().map(|i| &i.text).collect::<Vec<_>>());
    assert_ne!(now[0].id, first.id);
    assert_eq!(now[0].account_id.as_deref(), Some(r.reviewers[other].id.as_str()));
    assert!(r.st().store.thread(&first.id).is_err());

    // Leaving its account out now changes nothing: it runs, and its verdict counts.
    until("the review to run", LIMIT, || (r.status(&now[0].id) == "working").then_some(())).await;
    r.allow(r.st(), &[&r.reviewers[left_out]]);
    r.drive("the review to count", true, &mut pass, &Mutex::new(vec![]), |r| r.status(&a) == "done").await;
    assert_eq!(r.reviewers_of(&a).len(), 1);
}

/// Critical work still needs two accounts other than its author's. With too few allowed it waits,
/// says once who can't and why, and starts nothing on the ones left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn critical_work_waits_for_two_allowed_reviewers() {
    let mut r = rig(1, 2);
    r.codex();
    let (a, _) = r.finished_and_full().await;
    r.st().store.conn().execute("INSERT OR REPLACE INTO orchestration_tasks(id,body) VALUES(?1,?2)", rusqlite::params![a, json!({"risk":"critical"}).to_string()]).unwrap();
    r.allow(r.st(), &[&r.author, &r.reviewers[0]]);
    r.ticks(r.st(), 3).await;
    assert!(r.reviewers_of(&a).is_empty(), "{:?}", r.summary());
    assert_eq!(r.told("critical work needs two accounts other than the author's"), 1);
    assert_eq!((r.told("author: wrote this work"), r.told("reviewer-0: available"), r.told("codex")), (1, 1, 0));
    assert_eq!(r.status(&a), "idle", "still pending");
    r.allow(r.st(), &[&r.author, &r.reviewers[0], &r.reviewers[1]]);
    let t = r.st().store.thread(&a).unwrap();
    let picked = autopilot::reviewer_accounts(r.st(), &r.st().store.project(&r.project.id).unwrap(), &t, 2, &[]).unwrap();
    let mut ids: Vec<_> = picked.into_iter().map(|a| a.id).collect();
    ids.sort();
    let mut two: Vec<_> = r.reviewers.iter().map(|a| a.id.clone()).collect();
    two.sort();
    assert_eq!(ids, two);
}

/// Pending work starts by itself once an account is allowed, without a second report.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_kept_back_starts_once_an_account_is_allowed() {
    let mut r = rig(1, 1);
    let (a, _) = r.finished_and_full().await;
    let mut p = project_input(&r.st().store.project(&r.project.id).unwrap());
    p.default_worker_accounts = vec!["removed".into()];
    r.st().store.update_project(&r.project.id, &p).unwrap();
    r.ticks(r.st(), 3).await;
    assert!(r.reviewers_of(&a).is_empty());
    assert_eq!((r.told("can't start the review"), r.told("It needs a decision")), (1, 0));
    r.allow(r.st(), &[&r.reviewers[0]]);
    r.ticks(r.st(), 3).await;
    assert_eq!(r.reviewers_of(&a).len(), 1);
}

/// Work at a usage limit moves only to an allowed account, and else waits and says so once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_at_a_usage_limit_moves_only_to_an_allowed_account() {
    let mut r = rig(3, 2);
    let reset = crate::store::now_ms() / 1000 + 86_400;
    std::fs::write(r.control().join("reset"), reset.to_string()).unwrap();
    r.allow(r.st(), &[&r.author]);
    let a = r.spawn("Parser", "Implement the parser. [limit]", &[]).await;
    until("the limit", LIMIT, || (r.status(&a) == "usage_limit").then_some(())).await;
    r.st().store.conn().execute("UPDATE orchestration_policy SET body=json_set(body,'$.pinned',json('false')) WHERE scope=json_array('agent',?1,'')", [&a]).unwrap();
    r.ticks(r.st(), 3).await;
    assert_eq!((r.status(&a).as_str(), r.launches_in(&a)), ("usage_limit", 1));
    let said = r.st().store.items(&a, None).unwrap().iter().filter(|i| i.text.contains("waits for the reset: no account among this project's worker accounts")).count();
    assert_eq!(said, 1);
    r.allow(r.st(), &[&r.author, &r.reviewers[1]]);
    r.ticks(r.st(), 1).await;
    until("the move", LIMIT, || (r.st().store.thread(&a).unwrap().account_id.as_deref() == Some(r.reviewers[1].id.as_str())).then_some(())).await;
}

/// One pass from the coordinator's review and one queued review of Council's own: repeated
/// heartbeats and a restart on the same database start no other one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_critical_review_stays_the_only_one_after_an_outside_pass() {
    use super::tests::worker_accounts_tests::{critical_on, outside_pass};
    let mut r = rig(1, 1);
    let first = r.codex();
    let second = r.st().store.add_account(BackendKind::Codex, "codex-2", Some(&r._root.path().join("acct-codex-2"))).unwrap();
    let third = r.st().store.add_account(BackendKind::Codex, "codex-3", Some(&r._root.path().join("acct-codex-3"))).unwrap();
    let (a, _) = r.finished_and_full().await;
    let t = r.st().store.thread(&a).unwrap();
    critical_on(r.st(), &t, &[&first, &second, &third], "local");
    outside_pass(r.st(), &t, &current_head(r.st(), &t).await.unwrap(), &first);
    r.ticks(r.st(), 3).await;
    let queued = r.reviewers_of(&a);
    assert_eq!(queued.len(), 1, "{:?}", r.summary());
    assert_eq!(queued[0].status, "queued");
    assert_ne!(queued[0].account_id.as_ref(), Some(&first.id));

    *r.st().status_tx.lock().unwrap() = None;
    let root = r._root.path().to_path_buf();
    r.h = host(&root, &root.join("council.db"), &root.join("claude"));
    {
        let mut s = r.st().settings.write().unwrap();
        (s.max_workers, s.cloud_first) = (1, false);
    }
    r.ticks(r.st(), 3).await;
    let now = r.reviewers_of(&a);
    assert_eq!((now.len(), &now[0].id, now[0].status.as_str()), (1, &queued[0].id, "queued"), "{:?}", r.summary());
}
