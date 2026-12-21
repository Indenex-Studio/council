use serde_json::json;
use super::command::{classify, parse, permitted, Lane};
use super::lanes::{Group, Lanes};
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};

fn words(s: &str) -> Vec<String> {
    parse(s).unwrap()
}

#[test]
fn commands_parse_without_a_shell() {
    assert_eq!(words("cargo test --lib  'a b' \"c\""), ["cargo", "test", "--lib", "a b", "c"]);
    for bad in ["cargo test && rm -rf x", "cargo test | tee x", "cargo test $HOME", "cargo test `x`", "cargo test > out", "cargo test\ncargo build", "cargo 'test", "", "cargo test ~/x", "cargo test *"] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn only_the_vocabulary_runs_and_heavy_work_is_classified() {
    let lane = |s: &str| classify(&words(s));
    assert_eq!(lane("cargo test --lib").unwrap(), Lane::Heavy);
    assert_eq!(lane("cargo clippy --all-targets").unwrap(), Lane::Heavy);
    assert_eq!(lane("cargo fmt --check").unwrap(), Lane::Light);
    assert_eq!(lane("npm test").unwrap(), Lane::Light);
    assert_eq!(lane("npm run check").unwrap(), Lane::Light);
    assert_eq!(lane("npm run build").unwrap(), Lane::Heavy);
    assert_eq!(lane("python3 -m pytest -q").unwrap(), Lane::Light);
    assert_eq!(lane("python3 -B -m unittest discover -s tests").unwrap(), Lane::Light);
    assert_eq!(lane("python3 -B scripts/orchestration-offline.py").unwrap(), Lane::Heavy);
    assert_eq!(lane("python tests/run.py --fast").unwrap(), Lane::Heavy);
    assert_eq!(lane("go test ./...").unwrap(), Lane::Heavy);
    for bad in [
        "cargo fmt",
        "cargo clippy --fix",
        "cargo install foo",
        "cargo test --manifest-path ../other/Cargo.toml",
        "cargo test --target-dir=/tmp/x",
        "cargo test -Zbuild-std",
        "cargo test --config net.offline=false",
        "cargo test /etc/passwd",
        "cargo test ../x",
        "npm install",
        "npm run 'a b'",
        "rm -rf target",
        "bash -c true",
        "python3 -c 'import os'",
        "python3 -m pip install x",
        "python3 -m http.server",
        "python3",
        "python3 -X importtime x.py",
        "python3 /tmp/x.py",
        "python3 ../other/x.py",
        "python3 scripts/run",
        "python3 -m unittest discover --start-directory=/home/user/council",
        "python3 -m unittest discover -s/home/user/x",
        "python3 -m unittest discover -s x -t=/home",
        "python3 -m pytest -p=/x",
        "python3 -m pytest --confcutdir=/x",
        "git push",
        "go test \"-exec=sh -c x\" ./...",
        "go test -exec \"sh -c x\" ./...",
        "go test --exec=sh ./...",
        "go build -toolexec=x ./...",
        "go vet -vettool=x ./...",
        "go test -overlay=o.json ./...",
        "go test -modfile=x.mod ./...",
        "npm test --script-shell=x",
        "npm run check --node-options=--require=x",
    ] {
        assert!(lane(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn permission_follows_the_users_allowed_commands_or_everything_mode() {
    let allow: Vec<String> = ["cargo test", "npm run lint"].map(String::from).to_vec();
    assert!(permitted(&words("cargo test --lib"), &allow, "routine"));
    assert!(permitted(&words("npm run lint"), &allow, ""));
    assert!(!permitted(&words("npm run lints"), &allow, ""));
    assert!(!permitted(&words("cargo build"), &allow, "routine"));
    assert!(permitted(&words("cargo build"), &allow, "all"));
    assert!(!permitted(&words("cargo build"), &[], ""));
}

#[test]
fn dirs_stay_inside_the_checkout() {
    assert_eq!(clean_dir("").unwrap(), "");
    assert_eq!(clean_dir("./").unwrap(), "");
    assert_eq!(clean_dir("src-tauri/").unwrap(), "src-tauri");
    for bad in ["/etc", "../x", "a/../../b", "a//b"] {
        assert!(clean_dir(bad).is_err(), "{bad}");
    }
}

#[test]
fn keys_bind_tree_folder_command_and_toolchain() {
    let a = key("p", "t1", "", &words("cargo test"), "rustc 1");
    assert_eq!(a, key("p", "t1", "", &words("cargo test"), "rustc 1"));
    assert_ne!(a, key("p", "t2", "", &words("cargo test"), "rustc 1"));
    assert_ne!(a, key("p", "t1", "src", &words("cargo test"), "rustc 1"));
    assert_ne!(a, key("p", "t1", "", &words("cargo test --lib"), "rustc 1"));
    assert_ne!(a, key("p", "t1", "", &words("cargo test"), "rustc 2"));
    assert_ne!(a, key("q", "t1", "", &words("cargo test"), "rustc 1"));
    // Argument boundaries matter.
    assert_ne!(key("p", "t", "", &words("cargo 'test x'"), ""), key("p", "t", "", &words("cargo test x"), ""));
}

#[tokio::test]
async fn the_heavy_lane_admits_one_and_prefers_the_same_tree() {
    let lanes = Lanes::new(1, 2);
    let g = |p: &str, t: &str| Group { project: p.into(), tree: t.into() };
    let first = lanes.acquire(Lane::Heavy, g("p", "A")).await;
    let order = Arc::new(Mutex::new(vec![]));
    let mut tasks = vec![];
    for (i, (p, t)) in [("q", "X"), ("p", "B"), ("p", "A")].into_iter().enumerate() {
        let (lanes, order, grp) = (lanes.clone(), order.clone(), g(p, t));
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10 * i as u64)).await;
            let _permit = lanes.acquire(Lane::Heavy, grp.clone()).await;
            order.lock().unwrap().push(grp.tree);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }));
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(lanes.load(Lane::Heavy), (1, 3));
    // Light work isn't held up by the heavy queue.
    let light = tokio::time::timeout(Duration::from_millis(100), lanes.acquire(Lane::Light, g("q", "X"))).await;
    assert!(light.is_ok());
    drop(light);
    drop(first);
    for t in tasks {
        t.await.unwrap();
    }
    // Same tree first, then the same project, then the oldest other project.
    assert_eq!(*order.lock().unwrap(), ["A", "B", "X"]);
}

#[tokio::test]
async fn a_caller_that_gives_up_leaves_the_queue() {
    let lanes = Lanes::new(1, 1);
    let g = Group { project: "p".into(), tree: "t".into() };
    let held = lanes.acquire(Lane::Heavy, g.clone()).await;
    assert!(tokio::time::timeout(Duration::from_millis(20), lanes.acquire(Lane::Heavy, g.clone())).await.is_err());
    assert_eq!(lanes.load(Lane::Heavy), (1, 0));
    drop(held);
    assert!(tokio::time::timeout(Duration::from_millis(100), lanes.acquire(Lane::Heavy, g)).await.is_ok());
}

struct Fixture {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    calls: PathBuf,
    svc: Arc<Service>,
    root: PathBuf,
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn sh(dir: &Path, args: &[&str]) -> String {
    git(dir, args, None).unwrap()
}

/// A git repository, and a fake `cargo` that logs each call and acts on its last word:
/// `fail` exits 1, `slow` sleeps, `touch` changes the checkout.
fn fixture(heavy: usize) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    sh(&repo, &["config", "user.email", "t@example.com"]);
    sh(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("src/lib.rs"), "fn a() {}\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "ignored/\n").unwrap();
    sh(&repo, &["add", "-A"]);
    sh(&repo, &["commit", "-qm", "one"]);
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = tmp.path().join("calls");
    let script = format!(
        "#!/bin/sh\necho \"start $* $(pwd) $CARGO_TARGET_DIR\" >> {calls}\necho running \"$@\"\nlast=\"\"\nfor a in \"$@\"; do last=\"$a\"; done\ncase \"$last\" in\n  fail) echo boom; echo \"end $*\" >> {calls}; exit 1 ;;\n  slow) sleep 0.4 ;;\n  touch) echo x > changed.txt ;;\nesac\necho \"end $*\" >> {calls}\necho ok\n",
        calls = calls.display()
    );
    std::fs::write(bin.join("cargo"), script).unwrap();
    std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let root = tmp.path().join(format!("data{}", SEQ.fetch_add(1, Ordering::SeqCst))).join("verification");
    let mut svc = Service::open(&root, heavy, 3).unwrap();
    Arc::get_mut(&mut svc).unwrap().bin = Some(bin);
    Fixture { repo, calls, svc, root, _tmp: tmp }
}

impl Fixture {
    fn starts(&self) -> Vec<String> {
        std::fs::read_to_string(&self.calls).unwrap_or_default().lines().filter(|l| l.starts_with("start")).map(String::from).collect()
    }
    fn req(&self, command: &str, source: Source) -> Request {
        Request { project_id: "p1".into(), thread_id: "t1".into(), command: command.into(), dir: String::new(), source, fresh: false }
    }
    fn wt(&self) -> Source {
        Source::Worktree(self.repo.clone())
    }
    async fn done(&self, t: &Ticket) -> Record {
        self.svc.wait(&t.id, Duration::from_secs(20)).await.unwrap()
    }
}

#[tokio::test]
async fn identical_requests_join_then_reuse_and_run_once() {
    let f = fixture(1);
    let a = f.svc.submit(f.req("cargo test slow", f.wt())).await.unwrap();
    let b = f.svc.submit(f.req("cargo test slow", f.wt())).await.unwrap();
    assert_eq!((a.served, b.served), (Served::Started, Served::Joined));
    assert_eq!(a.id, b.id);
    let r = f.done(&a).await;
    assert_eq!((r.state.as_str(), r.reusable, r.exit_code), ("passed", true, Some(0)));
    assert_eq!(f.done(&b).await, r);
    let c = f.svc.submit(f.req("cargo test slow", f.wt())).await.unwrap();
    assert_eq!((c.served, c.id.clone()), (Served::Reused, r.id.clone()));
    assert_eq!(f.starts().len(), 1);
    // The log is kept, with Council's header and the exit code.
    let log = std::fs::read_to_string(&r.log_path).unwrap();
    assert!(log.starts_with("$ cargo test slow"), "{log}");
    assert!(log.contains("running test slow") && log.contains("[council] exit code 0"), "{log}");
    // Cargo builds share the project's build folder.
    assert!(f.starts()[0].ends_with(&f.root.join("target/p1").display().to_string()), "{:?}", f.starts());
    let stats = f.svc.stats("p1", 0).unwrap();
    assert_eq!((stats["runs_started"].as_i64(), stats["reused"].as_i64(), stats["joined"].as_i64()), (Some(1), Some(1), Some(1)));
    assert!(stats["saved_ms"].as_i64().unwrap() >= 300, "{stats}");
    // A fresh request runs again.
    let mut again = f.req("cargo test slow", f.wt());
    again.fresh = true;
    let d = f.svc.submit(again).await.unwrap();
    assert_eq!(d.served, Served::Started);
    f.done(&d).await;
    assert_eq!(f.starts().len(), 2);
}

#[tokio::test]
async fn failures_are_never_reused() {
    let f = fixture(1);
    for _ in 0..2 {
        let t = f.svc.submit(f.req("cargo test fail", f.wt())).await.unwrap();
        assert_eq!(t.served, Served::Started);
        let r = f.done(&t).await;
        assert_eq!((r.state.as_str(), r.exit_code, r.reusable), ("failed", Some(1), false));
    }
    assert_eq!(f.starts().len(), 2);
}

#[tokio::test]
async fn any_change_to_the_files_is_a_new_tree() {
    let f = fixture(1);
    let first = f.done(&f.svc.submit(f.req("cargo check", f.wt())).await.unwrap()).await;
    // Ignored files don't count; untracked and edited files do.
    std::fs::create_dir_all(f.repo.join("ignored")).unwrap();
    std::fs::write(f.repo.join("ignored/x"), "1").unwrap();
    assert_eq!(f.svc.submit(f.req("cargo check", f.wt())).await.unwrap().served, Served::Reused);
    std::fs::write(f.repo.join("src/new.rs"), "1").unwrap();
    let second = f.done(&f.svc.submit(f.req("cargo check", f.wt())).await.unwrap()).await;
    assert_ne!(first.tree, second.tree);
    std::fs::write(f.repo.join("src/lib.rs"), "fn b() {}\n").unwrap();
    let third = f.done(&f.svc.submit(f.req("cargo check", f.wt())).await.unwrap()).await;
    assert_ne!(second.tree, third.tree);
    assert_eq!(f.starts().len(), 3);
    // The session's own index is untouched.
    assert!(sh(&f.repo, &["diff", "--cached", "--name-only"]).is_empty());
}

#[tokio::test]
async fn a_tree_that_changes_during_the_run_is_not_reused() {
    let f = fixture(1);
    let r = f.done(&f.svc.submit(f.req("cargo test touch", f.wt())).await.unwrap()).await;
    assert_eq!((r.state.as_str(), r.reusable), ("passed", false));
    assert!(r.note.unwrap().contains("changed"));
}

#[tokio::test]
async fn heavy_runs_never_overlap_and_light_runs_do_not_wait() {
    let f = fixture(1);
    let a = f.svc.submit(f.req("cargo build slow", f.wt())).await.unwrap();
    let b = f.svc.submit(f.req("cargo test slow", f.wt())).await.unwrap();
    let light = f.svc.submit(f.req("cargo fmt --check", f.wt())).await.unwrap();
    let l = f.done(&light).await;
    assert_eq!(l.lane, "light");
    // The light run finished while the second heavy run was still queued or running.
    assert!(!f.svc.record(&b.id).unwrap().unwrap().finished());
    f.done(&a).await;
    f.done(&b).await;
    let log: Vec<String> = std::fs::read_to_string(&f.calls).unwrap().lines().filter(|l| !l.contains("fmt")).map(|l| l.split_whitespace().take(3).collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(log, ["start build slow", "end build slow", "start test slow", "end test slow"]);
}

#[tokio::test]
async fn a_pinned_commit_runs_in_councils_checkout_and_shares_results_with_a_clean_worktree() {
    let f = fixture(1);
    let sha = sh(&f.repo, &["rev-parse", "HEAD"]);
    // A clean worktree at that commit has the commit's tree.
    let w = f.done(&f.svc.submit(f.req("cargo test", f.wt())).await.unwrap()).await;
    assert_eq!(w.tree, sh(&f.repo, &["rev-parse", "HEAD^{tree}"]));
    let reviewer = f.svc.submit(f.req("cargo test", Source::Commit { repo: f.repo.clone(), sha: sha.clone() })).await.unwrap();
    assert_eq!((reviewer.served, reviewer.id), (Served::Reused, w.id));
    // A different command on the commit runs in Council's own checkout.
    let c = f.done(&f.svc.submit(f.req("cargo clippy", Source::Commit { repo: f.repo.clone(), sha: sha.clone() })).await.unwrap()).await;
    assert_eq!(c.state, "passed");
    let checkout = f.root.join("checkouts/p1");
    assert!(f.starts().last().unwrap().contains(&checkout.display().to_string()), "{:?}", f.starts());
    assert_eq!(sh(&checkout, &["rev-parse", "HEAD"]), sha);
    // A later commit moves the checkout; leftovers are cleaned.
    std::fs::write(checkout.join("stray.txt"), "x").unwrap();
    std::fs::write(f.repo.join("src/lib.rs"), "fn c() {}\n").unwrap();
    sh(&f.repo, &["commit", "-qam", "two"]);
    let sha2 = sh(&f.repo, &["rev-parse", "HEAD"]);
    f.done(&f.svc.submit(f.req("cargo clippy", Source::Commit { repo: f.repo.clone(), sha: sha2.clone() })).await.unwrap()).await;
    assert_eq!(sh(&checkout, &["rev-parse", "HEAD"]), sha2);
    assert!(!checkout.join("stray.txt").exists());
    // An unknown commit is refused before anything runs.
    let missing = f.svc.submit(f.req("cargo clippy", Source::Commit { repo: f.repo.clone(), sha: "0".repeat(40) })).await;
    assert!(missing.unwrap_err().to_string().contains("isn't in the project's local repository"));
}

#[tokio::test]
async fn runs_left_by_an_earlier_start_are_interrupted_and_never_reused() {
    let f = fixture(1);
    let t = f.svc.submit(f.req("cargo test", f.wt())).await.unwrap();
    let mut r = f.done(&t).await;
    // Pretend Council stopped while a run of another key was in progress.
    r.id = "vstale".into();
    r.key = "k-stale".into();
    r.state = "running".into();
    r.reusable = false;
    f.svc.write(&r).unwrap();
    let reopened = Service::open(&f.root, 1, 1).unwrap();
    let stale = reopened.record("vstale").unwrap().unwrap();
    assert_eq!((stale.state.as_str(), stale.reusable), ("interrupted", false));
    // Finished results survive the restart.
    assert_eq!(reopened.record(&t.id).unwrap().unwrap().state, "passed");
    assert!(reopened.reusable(&f.done(&t).await.key).unwrap().is_some());
}

#[tokio::test]
async fn missing_folders_and_programs_are_errors_not_passes() {
    let f = fixture(1);
    let mut req = f.req("cargo test", f.wt());
    req.dir = "nope".into();
    let r = f.done(&f.svc.submit(req).await.unwrap()).await;
    assert_eq!((r.state.as_str(), r.reusable), ("error", false));
    assert!(r.note.unwrap().contains("No folder"));
    let r = f.done(&f.svc.submit(f.req("go vet", f.wt())).await.unwrap()).await;
    assert_eq!(r.state, "error");
}

#[tokio::test]
async fn the_tools_check_who_asks_what_and_where() {
    use crate::backends::BackendKind;
    use crate::mcp::{tools::call, Grant, Owner};
    use crate::{paths::Paths, settings::Settings, state::AppState, store::{ProjectInput, Store}};
    let f = fixture(1);
    let d = tempfile::tempdir().unwrap();
    let p = Paths::under(d.path());
    p.ensure().unwrap();
    let st = Arc::new(AppState::new(p, Store::in_memory().unwrap(), Settings::default()));
    let acct = st.store.add_account(BackendKind::Claude, "Claude", None).unwrap();
    let project = st.store.create_project(&ProjectInput { name: "Demo".into(), short: "dm".into(), repo_path: Some(f.repo.display().to_string()), ..Default::default() }).unwrap();
    let other = st.store.create_project(&ProjectInput { name: "Other".into(), short: "ot".into(), ..Default::default() }).unwrap();
    let w = st.store.create_thread(&project.id, "Work", "task", "claude", &acct.id, None, "edit_in_worktree", "coordinator").unwrap();
    st.store.set_thread_worktree(&w.id, f.repo.to_str().unwrap(), None, None).unwrap();
    let r = st.store.create_thread(&project.id, "Review", "task", "claude", &acct.id, None, "read_only", "coordinator").unwrap();
    let worker = Grant { owner: Owner::Worker, project_id: project.id.clone(), thread_id: w.id.clone() };
    let reader = Grant { owner: Owner::Worker, project_id: project.id.clone(), thread_id: r.id.clone() };
    let reviewer = Grant { owner: Owner::Reviewer, project_id: project.id.clone(), thread_id: r.id.clone() };
    let outsider = Grant { owner: Owner::Coordinator, project_id: other.id.clone(), thread_id: "x".into() };

    for owner in [Owner::Worker, Owner::Reviewer, Owner::Coordinator] {
        let tools = crate::mcp::tools::list(owner);
        let verify = tools.iter().find(|t| t["name"] == "verify").unwrap();
        let needs_commit = verify["inputSchema"]["required"].as_array().unwrap().contains(&json!("commit"));
        assert_eq!(needs_commit, owner != Owner::Worker);
        for name in tool::NAMES {
            assert!(tools.iter().any(|t| t["name"] == name), "{name}");
        }
    }
    let err = |g: &Grant, args: serde_json::Value| {
        let (st, g) = (st.clone(), g.clone());
        async move { call(&st, &g, "verify", &args).await.unwrap_err().to_string() }
    };
    // Default allowed commands don't include pytest; shell syntax and unknown programs never run.
    assert!(err(&worker, json!({"command": "pytest"})).await.contains("allowed commands"));
    assert!(err(&worker, json!({"command": "cargo test; rm -rf ."})).await.contains("no shell syntax"));
    assert!(err(&worker, json!({"command": "make"})).await.contains("doesn't run"));
    // Read-only sessions and reviewers verify pinned commits only.
    assert!(err(&reader, json!({"command": "cargo test"})).await.contains("Read-only"));
    assert!(err(&reviewer, json!({"command": "cargo test"})).await.contains("commit"));
    assert!(err(&reviewer, json!({"command": "cargo test", "commit": "ABC"})).await.contains("40-character"));
    // Everything mode allows any command in the vocabulary.
    st.settings.write().unwrap().auto_approve = "all".into();
    let sha = sh(&f.repo, &["rev-parse", "HEAD"]);
    let out: serde_json::Value = serde_json::from_str(&call(&st, &reviewer, "verify", &json!({"command": "go vet", "commit": sha, "wait_seconds": 30})).await.unwrap()).unwrap();
    assert_eq!((out["served"].as_str(), out["source"].as_str()), (Some("started"), Some(format!("commit {sha}").as_str())));
    assert!(out["state"] == "failed" || out["state"] == "error", "{out}");
    let id = out["id"].as_str().unwrap();
    // The project can read its runs; another project can't.
    let log: serde_json::Value = serde_json::from_str(&call(&st, &worker, "verification_log", &json!({"id": id})).await.unwrap()).unwrap();
    assert!(log["text"].as_str().unwrap().starts_with("$ go vet"), "{log}");
    assert!(call(&st, &outsider, "verification_log", &json!({"id": id})).await.is_err());
    assert!(call(&st, &outsider, "verification_result", &json!({"id": id, "wait_seconds": 0})).await.is_err());
    let status: serde_json::Value = serde_json::from_str(&call(&st, &worker, "verification_status", &json!({})).await.unwrap()).unwrap();
    assert_eq!(status["recent"][0]["id"].as_str(), Some(id));
    assert_eq!(status["lanes"]["heavy"]["slots"], 1);
    assert_eq!(status["totals"]["runs_started"], 1);
}

#[tokio::test]
async fn another_project_with_the_same_files_never_shares_a_run_or_result() {
    let f = fixture(1);
    let mine = f.svc.submit(f.req("cargo test slow", f.wt())).await.unwrap();
    let mut theirs = f.req("cargo test slow", f.wt());
    theirs.project_id = "p2".into();
    let theirs = f.svc.submit(theirs).await.unwrap();
    assert_eq!(theirs.served, Served::Started);
    assert_ne!(mine.id, theirs.id);
    f.done(&mine).await;
    let mut again = f.req("cargo test slow", f.wt());
    again.project_id = "p2".into();
    f.done(&theirs).await;
    assert_eq!(f.svc.submit(again).await.unwrap().id, theirs.id);
    assert_eq!(f.starts().len(), 2);
}
