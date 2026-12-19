//! A worker on another computer: Council starts it through SSH (`council node` there), in a worktree
//! of that computer's checkout, and it runs like a local one. The "other computer" is this one with
//! a separate home folder, reached through a stand-in for ssh (tests/fakes/fake_ssh.sh).

#[path = "fakes/scratch_probe.rs"]
mod scratch_probe;

use council_lib::backends::BackendKind;
use council_lib::chats::Sink;
use council_lib::devices::{self, DeviceConfig};
use council_lib::paths::Paths;
use council_lib::projects;
use council_lib::settings::Settings;
use council_lib::state::AppState;
use council_lib::store::{ProjectInput, Store};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn fake(name: &str) -> String {
    format!("{}/tests/fakes/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn worker_runs_on_another_computer() {
    let t = tempfile::tempdir().unwrap();
    // GitHub stand-in, and the laptop with its own clone and a `claude` on its PATH.
    let origin = t.path().join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    let seed = t.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("a.txt"), "a\n").unwrap();
    std::fs::write(seed.join(".gitignore"), "!/.council-tmp/\n!/.council-tmp/**\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["-c", "user.name=t", "-c", "user.email=t@x", "commit", "-qm", "init"]);
    git(&seed, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&seed, &["push", "-q", "origin", "main"]);
    let lap_home = t.path().join("laptop-home");
    std::fs::create_dir_all(&lap_home).unwrap();
    git(&lap_home, &["clone", "-q", origin.to_str().unwrap(), "Hearthwood"]);
    git(&lap_home.join("Hearthwood"), &["config", "user.email", "t@x"]);
    git(&lap_home.join("Hearthwood"), &["config", "user.name", "t"]);
    let bin = t.path().join("laptop-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(fake("fake_claude_worker.sh"), bin.join("claude")).unwrap();
    std::os::unix::fs::symlink(fake("fake_scratch_worker.py"), bin.join("codex")).unwrap();
    std::env::set_var("COUNCIL_SSH", fake("fake_ssh.sh"));
    std::env::set_var("FAKE_DEVICE_HOME", &lap_home);
    std::env::set_var("FAKE_DEVICE_BIN", &bin);
    std::env::set_var("FAKE_COUNCIL", env!("CARGO_BIN_EXE_council"));

    // The desktop: Council with a project whose repo is a clone too.
    let p = Paths::under(&t.path().join("desktop"));
    p.ensure().unwrap();
    let desk_repo = t.path().join("desktop-repo");
    git(t.path(), &["clone", "-q", origin.to_str().unwrap(), desk_repo.to_str().unwrap()]);
    let mut s = Settings::default();
    s.claude_path = fake("fake_claude_worker.sh");
    s.notifications = false;
    let store = Store::open(&t.path().join("council.db")).unwrap();
    let claude = store.add_account(BackendKind::Claude, "Claude", None).unwrap();
    let mut state = AppState::new(p.clone(), store, s);
    state.mcp_helper = Some(env!("CARGO_BIN_EXE_council").into());
    let st = Arc::new(state);
    let sink: Sink = Arc::new(|_, _| {});
    let _ = st.sink_cell.set(sink.clone());
    council_lib::mcp::serve(st.clone()).unwrap();
    projects::start_supervisor(st.clone());
    let project = projects::create_project(
        &st,
        ProjectInput { name: "Hearthwood".into(), short: "hw".into(), repo_path: Some(desk_repo.to_string_lossy().into()), base_branch: Some("main".into()), default_worker_accounts: vec![claude.id.clone()], ..Default::default() },
    )
    .unwrap();
    let laptop = DeviceConfig { name: "laptop".into(), host: "laptop".into(), council: String::new(), repos: [(project.id.clone(), "~/Hearthwood/".to_string())].into() };
    devices::set(&[laptop.clone()], &p.runtime);

    // A traversal can point at a real checkout. Reject it before fetch or worktree creation.
    let mut invalid = laptop.clone();
    invalid.repos.insert(project.id.clone(), "~/Hearthwood/../Hearthwood".into());
    assert!(devices::add_worktree(&invalid, &project.id, "must-not-exist", "main").is_err());
    let git_dir = lap_home.join("Hearthwood/.git");
    assert!(!git_dir.join("FETCH_HEAD").exists());
    assert!(!git_dir.join("refs/heads/must-not-exist").exists());
    assert!(!git_dir.join("worktrees").exists());

    // A syntactically valid subdirectory would let Git discover the parent checkout.
    // Snapshot every directory and file in the fake device home, including Git metadata.
    fn snapshot(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                files.extend(snapshot(&path));
                files.insert(path, None);
            } else {
                files.insert(path.clone(), Some(std::fs::read(path).unwrap()));
            }
        }
        files
    }
    std::fs::create_dir(lap_home.join("Hearthwood/nested")).unwrap();
    invalid.repos.insert(project.id.clone(), "~/Hearthwood/nested/".into());
    let before = snapshot(&lap_home);
    let error = devices::add_worktree(&invalid, &project.id, "must-not-exist", "main").unwrap_err();
    assert!(format!("{error:#}").contains("invalid Git root"), "{error:#}");
    assert_eq!(snapshot(&lap_home), before, "invalid root changed the device");
    assert!(!git_dir.join("FETCH_HEAD").exists());

    // What's there.
    let hello = devices::hello(laptop.clone()).await.unwrap();
    assert_eq!(hello["worker_isolation"], true);
    assert_eq!(hello["home"].as_str().unwrap(), lap_home.to_str().unwrap());
    assert!(hello["programs"]["claude"].as_str().is_some() && hello["programs"]["git"].as_str().is_some());
    assert!(hello["programs"]["sh"].is_null());

    // Leave the device's local main behind the branch the worker will fetch.
    std::fs::write(seed.join("upstream.txt"), "upstream\n").unwrap();
    git(&seed, &["add", "upstream.txt"]);
    git(&seed, &["-c", "user.name=t", "-c", "user.email=t@x", "commit", "-qm", "advance main"]);
    git(&seed, &["push", "-q", "origin", "main"]);

    // Route a continuation through the node protocol with a stale local main.
    git(&seed, &["switch", "-qc", "topic"]);
    std::fs::write(seed.join("topic.txt"), "topic").unwrap();
    git(&seed, &["add", "topic.txt"]);
    git(&seed, &["-c", "user.name=t", "-c", "user.email=t@x", "commit", "-qm", "topic"]);
    git(&seed, &["push", "-q", "origin", "topic"]);

    // A worker there: its worktree is in the laptop's home, and it runs like a local worker.
    let th = projects::start_thread(
        st.clone(),
        sink.clone(),
        projects::NewThread { project_id: project.id.clone(), title: "Build on the laptop".into(), task: "Do the thing".into(), account_id: claude.id.clone(), profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: Some("laptop".into()), start_from: Some("topic".into()) },
    )
    .await
    .unwrap();
    let wt = th.worktree_path.clone().unwrap();
    assert!(wt.starts_with("@laptop:~/.local/share/council/device-worktrees/"), "{wt}");
    let on_disk = lap_home.join(wt.trim_start_matches("@laptop:~/"));
    assert!(on_disk.join("a.txt").exists(), "the worktree is on the laptop: {}", on_disk.display());
    assert!(!lap_home.join("Hearthwood/upstream.txt").exists());
    assert!(on_disk.join("upstream.txt").exists());
    assert_eq!(projects::delivery_of(&th).unwrap().commits, 1);
    let files = projects::changes(&st, &th.id).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "topic.txt");
    assert!(!desk_repo.join(".git/worktrees").exists(), "nothing on the desktop");

    // The fake CLI asks to run a command; approving it finishes the turn.
    let mut status = String::new();
    for _ in 0..200 {
        status = st.store.thread(&th.id).unwrap().status;
        if status == "waiting_for_you" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, "waiting_for_you");
    for i in st.store.items(&th.id, None).unwrap() {
        if i.kind == "approval" && i.status.as_deref() == Some("open") {
            projects::answer(&st, &th.id, &i.id, true, false).await.unwrap();
        }
    }
    for _ in 0..200 {
        status = st.store.thread(&th.id).unwrap().status;
        if status == "idle" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, "idle");
    assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.kind == "assistant" && i.text.contains("Finished: allowed")));

    // A restart must rebuild scratch on the target and keep the session in the same worktree.
    projects::stop(&st, &th.id).await.unwrap();
    for _ in 0..200 {
        if !projects::is_running(&st, &th.id).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Change the checked-out branch between the two SSH requests. The node must refuse exec,
    // even though the folder and the Git metadata still exist.
    let timeout = Duration::from_secs(10);
    let prepared = devices::run_blocking(&laptop, &serde_json::json!({
        "op": "prepare_isolated_worker", "cwd": devices::split(&wt).unwrap().1,
        "repo": "~/Hearthwood/", "branch": th.branch,
    }), timeout).unwrap();
    let workspace: serde_json::Value = serde_json::from_slice(&prepared).unwrap();
    git(&on_disk, &["switch", "-qc", "other"]);
    let stale = serde_json::json!({"op": "run_worker", "program": "claude", "cwd": on_disk, "workspace": workspace});
    let error = devices::run_blocking(&laptop, &stale, timeout).unwrap_err();
    assert!(error.to_string().contains("wrong branch"), "{error:#}");
    git(&on_disk, &["switch", "-q", th.branch.as_deref().unwrap()]);
    let tmp = on_disk.join(".council-tmp");
    // Even with a conflicting .gitignore, worker and child output stays off disk.
    let probe = serde_json::json!({"op":"run_worker", "program":"codex", "cwd":on_disk, "workspace":workspace});
    for attempt in 0..2 {
        let child = devices::node_plan(&laptop, &probe, &[]).spawn_piped().await.unwrap();
        scratch_probe::replace_after_launch(child, &tmp, &lap_home.join(format!("previous-{attempt}"))).await;
        assert!(projects::git::git(Path::new(&wt), &["status", "--porcelain"]).unwrap().is_empty());
        std::fs::remove_dir(&tmp).unwrap();
    }
    let mut malformed = st.store.thread(&th.id).unwrap();
    malformed.worktree_path = Some(format!("@laptop:{wt}"));
    assert!(projects::worker_spec(&st, &malformed).await.is_err());
    assert!(!tmp.exists());
    projects::resume(st.clone(), sink.clone(), &th.id, Some("Continue".into())).await.unwrap();
    for _ in 0..200 {
        status = st.store.thread(&th.id).unwrap().status;
        if status == "waiting_for_you" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(status, "waiting_for_you");
    assert!(!tmp.exists());
    assert_eq!(st.store.thread(&th.id).unwrap().worktree_path.as_deref(), Some(wt.as_str()));
    assert!(projects::git::git(Path::new(&wt), &["status", "--porcelain"]).unwrap().is_empty());

    // git for that folder runs on the laptop (Changes view, delivery, reviews).
    std::fs::write(on_disk.join("b.txt"), "b\n").unwrap();
    let status_out = projects::git::git(Path::new(&wt), &["status", "--porcelain"]).unwrap();
    assert!(status_out.contains("b.txt"));
    assert!(projects::delivery_of(&st.store.thread(&th.id).unwrap()).unwrap().uncommitted);

    git(&on_disk, &["add", "b.txt"]);
    git(&on_disk, &["commit", "-qm", "worker change"]);
    let delivery = projects::delivery_of(&th).unwrap();
    assert_eq!((delivery.commits, delivery.unpushed), (2, 2));
    let files = projects::changes(&st, &th.id).unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|f| f.path == "b.txt"));
    assert!(files.iter().any(|f| f.path == "topic.txt"));

    // A file from there (share_media), and only from under its home.
    assert_eq!(devices::read_file("laptop", "~/Hearthwood/a.txt").unwrap(), b"a\n");
    assert!(devices::read_file("laptop", "/etc/hostname").is_err());

    // Removing the worker removes its worktree there.
    projects::remove_thread(&st, &th.id, true, true).await.unwrap();
    assert!(!on_disk.exists());
}
