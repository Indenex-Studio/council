//! A worker on another computer: Council starts it through SSH (`council node` there), in a worktree
//! of that computer's checkout, and it runs like a local one. The "other computer" is this one with
//! a separate home folder, reached through a stand-in for ssh (tests/fakes/fake_ssh.sh).

use council_lib::backends::{self, codex, BackendKind};
use serde_json::{json, Value};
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
    // GitHub stand-in, and the laptop with its own clone and `claude` and `codex` on its PATH.
    let origin = t.path().join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    let seed = t.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("a.txt"), "a\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["-c", "user.name=t", "-c", "user.email=t@x", "commit", "-qm", "init"]);
    git(&seed, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&seed, &["push", "-q", "origin", "main"]);
    let lap_home = t.path().join("Linux Laptop");
    std::fs::create_dir_all(&lap_home).unwrap();
    git(&lap_home, &["clone", "-q", origin.to_str().unwrap(), "Laptop Repo"]);
    git(&lap_home.join("Laptop Repo"), &["config", "user.email", "t@x"]);
    git(&lap_home.join("Laptop Repo"), &["config", "user.name", "t"]);
    let bin = t.path().join("laptop-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(fake("fake_claude_worker.sh"), bin.join("claude")).unwrap();
    std::os::unix::fs::symlink(fake("fake_codex_appserver.py"), bin.join("codex")).unwrap();
    std::env::set_var("COUNCIL_SSH", fake("fake_ssh.sh"));
    std::env::set_var("FAKE_DEVICE_HOME", &lap_home);
    std::env::set_var("FAKE_DEVICE_BIN", &bin);
    std::env::set_var("FAKE_COUNCIL", env!("CARGO_BIN_EXE_council"));

    // The desktop: Council with a project whose repo is a clone too.
    let p = Paths::under(&t.path().join("desktop"));
    p.ensure().unwrap();
    let desk_repo = t.path().join("Desktop Repo");
    git(t.path(), &["clone", "-q", origin.to_str().unwrap(), desk_repo.to_str().unwrap()]);
    let mut s = Settings::default();
    s.claude_path = fake("fake_claude_worker.sh");
    s.codex_path = fake("fake_codex_appserver.py");
    s.notifications = false;
    let store = Store::open(&t.path().join("council.db")).unwrap();
    let claude = store.add_account(BackendKind::Claude, "Claude", None).unwrap();
    let codex_account = store.add_account(BackendKind::Codex, "Codex", None).unwrap();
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
    let laptop = DeviceConfig { name: "laptop".into(), host: "laptop".into(), council: String::new(), repos: [(project.id.clone(), "~/Laptop Repo".to_string())].into() };
    devices::set(&[laptop.clone()], &p.runtime);

    // What's there.
    let hello = devices::hello(laptop.clone()).await.unwrap();
    assert_eq!(hello["home"].as_str().unwrap(), lap_home.to_str().unwrap());
    assert!(hello["programs"]["claude"].as_str().is_some() && hello["programs"]["git"].as_str().is_some());
    assert!(hello["programs"]["sh"].is_null());

    // A worker there: its worktree is in the laptop's home, and it runs like a local worker.
    let th = projects::start_thread(
        st.clone(),
        sink.clone(),
        projects::NewThread { project_id: project.id.clone(), title: "Build on the laptop".into(), task: "Do the thing".into(), account_id: claude.id.clone(), profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: Some("laptop".into()), start_from: None },
    )
    .await
    .unwrap();
    let wt = th.worktree_path.clone().unwrap();
    assert!(wt.starts_with("@laptop:~/.local/share/council/device-worktrees/"), "{wt}");
    let on_disk = lap_home.join(wt.trim_start_matches("@laptop:~/"));
    assert!(on_disk.join("a.txt").exists(), "the worktree is on the laptop: {}", on_disk.display());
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

    // git for that folder runs on the laptop (Changes view, delivery, reviews).
    std::fs::write(on_disk.join("b.txt"), "b\n").unwrap();
    let status_out = projects::git::git(Path::new(&wt), &["status", "--porcelain"]).unwrap();
    assert!(status_out.contains("b.txt"));
    assert!(projects::delivery_of(&st.store.thread(&th.id).unwrap()).unwrap().uncommitted);

    // A file from there (share_media), and only from under its home.
    assert_eq!(devices::read_file("laptop", "~/Laptop Repo/a.txt").unwrap(), b"a\n");
    assert!(devices::read_file("laptop", "/etc/hostname").is_err());

    // Rebuild launch plans through the real fake-SSH node after the process
    // has stopped. Neither session mode should change the persisted locator.
    projects::stop(&st, &th.id).await.unwrap();
    for _ in 0..200 {
        if !projects::is_running(&st, &th.id).await { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!projects::is_running(&st, &th.id).await);
    for account in [&claude, &codex_account] {
        st.store.set_thread_runner(&th.id, account.kind.as_str(), &account.id, None).unwrap();
        for session in [None, Some("saved")] {
            let mut saved = st.store.thread(&th.id).unwrap();
            saved.session_id = session.map(String::from);
            let spec = projects::worker_spec(&st, &saved).await.unwrap();
            let req: Value = serde_json::from_str(&backends::plan(&spec).preamble.unwrap()).unwrap();
            assert_eq!(req["cwd"], json!(on_disk));
            assert_eq!(spec.cwd, on_disk);
            assert_eq!(req["checkout"]["repo"], json!(lap_home.join("Laptop Repo")));
            assert!(!req.to_string().contains("@laptop:"));
            assert!(!req.to_string().contains("Desktop Repo"));
            assert!(spec.extra_dirs.is_empty());
            if account.kind == BackendKind::Codex {
                let params = match session {
                    Some(id) => codex::thread_resume_params(&spec, id),
                    None => codex::thread_start_params(&spec),
                };
                assert_eq!(params["cwd"], req["cwd"]);
                assert_eq!(params["approvalPolicy"], "on-request");
                assert_eq!(spec.writable_roots[0], lap_home.join("Laptop Repo/.git"));
                assert_eq!(spec.writable_roots[1].parent().unwrap(), lap_home.join("Laptop Repo/.git/worktrees"));
            } else {
                assert_eq!(spec.resume.as_deref(), session);
                assert!(spec.writable_roots.is_empty());
            }
        }
    }
    let saved = st.store.thread(&th.id).unwrap();
    assert_eq!(saved.worktree_path.as_ref(), Some(&wt));
    let mut moved = laptop.clone();
    moved.host = "other-laptop".into();
    devices::set(&[moved], &p.runtime);
    assert!(projects::worker_spec(&st, &saved).await.is_err());
    let mut changed = laptop.clone();
    changed.repos.insert(project.id.clone(), "~/Laptop Repo-old".into());
    devices::set(&[changed], &p.runtime);
    assert!(projects::worker_spec(&st, &saved).await.is_err());
    assert!(projects::remove_thread(&st, &th.id, true, true).await.is_err());
    assert!(!lap_home.join("Laptop Repo-old").exists());
    devices::set(&[laptop], &p.runtime);

    let retained = lap_home.join("Retained Worktree");
    std::fs::rename(&on_disk, &retained).unwrap();
    assert!(projects::worker_spec(&st, &saved).await.is_err());
    assert!(!on_disk.exists(), "a probe must not recreate the missing path");
    std::os::unix::fs::symlink(&retained, &on_disk).unwrap();
    assert!(projects::worker_spec(&st, &saved).await.is_err());
    std::fs::remove_file(&on_disk).unwrap();
    std::fs::rename(&retained, &on_disk).unwrap();
    assert_eq!(std::fs::read(on_disk.join("b.txt")).unwrap(), b"b\n");

    // Removing the worker removes its worktree there.
    projects::remove_thread(&st, &th.id, true, true).await.unwrap();
    assert!(!on_disk.exists());
}
