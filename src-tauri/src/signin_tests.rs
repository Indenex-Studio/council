//! With `fake_account_cli.py` in place of both CLIs. No network, browser or real account.
use super::*;
use crate::paths::Paths;
use crate::settings::Settings;
use crate::store::Store;
use std::os::unix::fs::symlink;

struct Desktop {
    root: tempfile::TempDir,
    st: AppState,
}

const FAKES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes");

/// Each CLI is a wrapper that points HOME at the test's own folder and starts the fake.
fn desktop() -> Desktop {
    let root = tempfile::tempdir().unwrap();
    let mut p = Paths::under(root.path());
    p.home = root.path().join("home");
    p.ensure().unwrap();
    std::fs::create_dir_all(&p.home).unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let mut s = Settings::default();
    for kind in ["claude", "codex"] {
        symlink(format!("{FAKES}/fake_account_cli.py"), bin.join(kind)).unwrap();
        let wrapper = root.path().join(format!("{kind}-cli"));
        std::fs::write(&wrapper, format!("#!/bin/sh\nHOME='{}' exec '{}' \"$@\"\n", p.home.display(), bin.join(kind).display())).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    s.claude_path = root.path().join("claude-cli").display().to_string();
    s.codex_path = root.path().join("codex-cli").display().to_string();
    std::fs::write(bin.join("version"), "2.1.358 (Claude Code)").unwrap();
    Desktop { root, st: AppState::new(p, Store::in_memory().unwrap(), s) }
}

impl Desktop {
    fn set(&self, name: &str, value: &str) {
        std::fs::write(self.root.path().join("bin").join(name), value).unwrap();
    }
    fn home(&self) -> PathBuf {
        self.st.paths.home.canonicalize().unwrap()
    }
    /// Starts past the port check, which looks at this computer's real ports.
    async fn begin(&self, id: &str, kind: BackendKind, account: Option<&str>) {
        let mut a = prepare(&self.st, id, kind, account).await.unwrap().unwrap();
        a.exit = Some(launch(&a, self.st.signin.pid.clone(), TIME_LIMIT).unwrap());
        *self.st.signin.current.lock().await = Some(a);
    }
    async fn refused(&self, kind: BackendKind, account: Option<&str>) -> StartFailure {
        prepare(&self.st, "x", kind, account).await.unwrap().err().expect("refused")
    }
    async fn finish(&self, id: &str) -> ProfileCheck {
        match wait(&self.st, id).await.unwrap() {
            Ended::Checked { check } => check,
            other => panic!("{other:?}"),
        }
    }
    /// An account in its own folder, signed in as the fake's first account.
    async fn signed_in(&self, kind: BackendKind) -> String {
        self.signed_in_as(kind, "First").await
    }
    async fn signed_in_as(&self, kind: BackendKind, name: &str) -> String {
        self.set("login", "success");
        self.begin("first", kind, None).await;
        assert!(matches!(self.finish("first").await, ProfileCheck::Fresh { .. }));
        match save(&self.st, "first", name).await.unwrap() {
            Saved::Saved { account_id } => account_id,
            other => panic!("{other:?}"),
        }
    }
    fn calls(&self) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(self.root.path().join("bin/calls")).unwrap();
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

#[test]
fn every_status_case_is_read_as_the_fixtures_expect() {
    let data: serde_json::Value = serde_json::from_str(include_str!("../tests/fakes/account_status_cases.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut seen = 0;
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        for (name, c) in data[kind.as_str()].as_object().unwrap() {
            let out = c["stdout"].as_str().unwrap().replace("{folder}", &dir.path().to_string_lossy());
            let (err, code) = (c["stderr"].as_str().unwrap(), c["exit"].as_i64().map(|n| n as i32));
            let held = match kind {
                BackendKind::Claude => claude_held(code, &out, dir.path()),
                BackendKind::Codex => codex_held(code, &out, err),
            };
            let got = match held {
                Held::Subscription { .. } => "subscription",
                Held::OtherMethod => "other_method",
                Held::SignedOut => "signed_out",
                Held::Unknown => "unknown",
            };
            assert_eq!(got, c["expect"].as_str().unwrap(), "{} {name}", kind.as_str());
            seen += 1;
        }
        let listed: Vec<&str> = data["credential_variables"][kind.as_str()].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(credential_vars(kind), listed);
    }
    assert_eq!(seen, 42);
}

#[tokio::test]
async fn a_new_account_gets_its_own_private_folder_and_is_saved_only_when_asked() {
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        let d = desktop();
        d.begin("a", kind, None).await;
        let check = d.finish("a").await;
        let email = (kind == BackendKind::Claude).then(|| "first@example.com".to_string());
        assert!(matches!(&check, ProfileCheck::Fresh { email: e, previous_email: None, .. } if *e == email), "{check:?}");
        assert!(d.st.store.accounts().unwrap().is_empty(), "nothing is added before the user says so");
        assert!(matches!(save(&d.st, "a", " Work ").await.unwrap(), Saved::Saved { .. }));
        let a = &d.st.store.accounts().unwrap()[0];
        let folder = d.home().join(format!(".{}-council-1", kind.as_str()));
        assert_eq!((a.name.as_str(), a.folder.as_ref()), ("Work", Some(&folder)));
        assert_eq!(std::fs::metadata(&folder).unwrap().mode() & 0o777, 0o700);
        assert!(!default_folder(kind, &d.home()).exists(), "the user's own profile is left alone");
        assert!(d.calls().iter().all(|c| c["credential_vars"].as_array().unwrap().is_empty()));
        assert!(save(&d.st, "a", "Again").await.is_err());
    }
}

#[tokio::test]
async fn nothing_but_a_new_subscription_can_be_saved() {
    use ProfileCheck::*;
    for (login, expected) in [("api_key", NotSubscription), ("denied", NotSignedIn), ("claims_success", NotSignedIn)] {
        let d = desktop();
        d.set("login", login);
        d.begin("a", BackendKind::Claude, None).await;
        assert_eq!(d.finish("a").await, expected, "{login}");
        assert!(save(&d.st, "a", "Work").await.is_err());
        assert!(d.st.store.accounts().unwrap().is_empty());
    }
}

#[tokio::test]
async fn an_unfinished_folder_is_used_again_only_while_it_is_empty() {
    let d = desktop();
    d.set("login", "denied");
    d.begin("a", BackendKind::Claude, None).await;
    d.finish("a").await;
    d.begin("b", BackendKind::Claude, None).await;
    d.finish("b").await;
    assert!(!d.home().join(".claude-council-2").exists());
    d.set("login", "api_key");
    d.begin("c", BackendKind::Claude, None).await;
    d.finish("c").await;
    d.set("login", "success");
    d.begin("d", BackendKind::Claude, None).await;
    assert!(matches!(d.finish("d").await, ProfileCheck::Fresh { .. }));
    assert!(d.home().join(".claude-council-2").exists(), "the API key sign-in isn't replaced");
}

#[tokio::test]
async fn cancelling_stops_the_program_and_allows_another_try() {
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        let d = desktop();
        d.set("login", "wait");
        d.begin("a", kind, None).await;
        let pid = lock(&d.st.signin.pid).as_ref().expect("running").pid;
        let (ended, stopped) = tokio::join!(wait(&d.st, "a"), cancel(&d.st, "a"));
        assert!(stopped.unwrap().gone);
        assert_eq!(ended.unwrap(), Ended::Stopped);
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the program is gone");
        assert!(lock(&d.st.signin.pid).is_none());
        assert!(cancel(&d.st, "a").await.unwrap().gone, "asking again is harmless");
        d.set("login", "success");
        d.begin("b", kind, None).await;
        assert!(matches!(d.finish("b").await, ProfileCheck::Fresh { .. }));
    }
}

#[tokio::test]
async fn a_sign_in_nobody_finishes_times_out() {
    let d = desktop();
    d.set("login", "wait");
    let mut a = prepare(&d.st, "a", BackendKind::Claude, None).await.unwrap().unwrap();
    a.exit = Some(launch(&a, d.st.signin.pid.clone(), Duration::from_millis(300)).unwrap());
    *d.st.signin.current.lock().await = Some(a);
    assert_eq!(wait(&d.st, "a").await.unwrap(), Ended::TimedOut);
    assert!(lock(&d.st.signin.pid).is_none());
}

#[tokio::test]
async fn a_new_start_first_ends_the_one_left_behind() {
    let d = desktop();
    d.set("login", "wait");
    d.begin("old", BackendKind::Claude, None).await;
    let pid = lock(&d.st.signin.pid).as_ref().unwrap().pid;
    let started = start(&d.st, "new", BackendKind::Claude, None).await.unwrap();
    assert_eq!(started, Started::Waiting);
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    assert!(wait(&d.st, "old").await.is_err());
    shutdown(&d.st);
    assert_eq!(d.finish("new").await, ProfileCheck::NotSignedIn);
}

#[tokio::test]
async fn signing_in_again_reports_a_changed_account() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    d.set("login", "second_account");
    d.begin("a", BackendKind::Claude, Some(&id)).await;
    let check = d.finish("a").await;
    assert!(matches!(&check, ProfileCheck::Fresh { email: Some(e), previous_email: Some(p), .. } if e == "second@example.com" && p == "first@example.com"), "{check:?}");
    assert_eq!(save(&d.st, "a", "ignored").await.unwrap(), Saved::Saved { account_id: id });
    let all = d.st.store.accounts().unwrap();
    assert_eq!((all.len(), all[0].name.as_str()), (1, "First"));
}

#[tokio::test]
async fn the_terminal_needs_proof_of_a_new_sign_in() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    d.set("login", "unreachable");
    d.begin("a", BackendKind::Claude, Some(&id)).await;
    let command = terminal(&d.st, "a", true).await.unwrap().unwrap();
    assert!(command.starts_with("env -u ") && command.contains(" CLAUDE_CONFIG_DIR=") && command.ends_with("claude-cli auth login"), "{command}");
    assert_eq!(check(&d.st, "a").await.unwrap(), ProfileCheck::Unchanged, "the earlier sign-in isn't a new one");
    assert!(save(&d.st, "a", "x").await.is_err());
    d.set("login", "success");
    // A terminal whose shell sets what Council removes for its own sign-in.
    let mut shell = std::process::Command::new("sh");
    shell.args(["-c", &command]).envs(CLAUDE_VARS.iter().map(|v| (*v, "1"))).env("ANTHROPIC_CONFIG_DIR", "/elsewhere");
    let out = shell.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(d.calls().last().unwrap()["credential_vars"], serde_json::json!([]));
    assert!(matches!(check(&d.st, "a").await.unwrap(), ProfileCheck::Fresh { .. }));
    assert!(matches!(save(&d.st, "a", "x").await.unwrap(), Saved::Saved { .. }));
}

#[tokio::test]
async fn codex_offers_a_device_code_and_sees_the_new_sign_in() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Codex).await;
    d.set("login", "unreachable");
    d.begin("a", BackendKind::Codex, Some(&id)).await;
    // The real one clears the earlier sign-in at once; give the fake time to.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let command = terminal(&d.st, "a", true).await.unwrap().unwrap();
    assert!(command.ends_with("login --device-auth"), "{command}");
    assert_eq!(check(&d.st, "a").await.unwrap(), ProfileCheck::NotSignedIn);
    assert!(std::process::Command::new("sh").args(["-c", &command]).output().unwrap().status.success());
    assert!(matches!(check(&d.st, "a").await.unwrap(), ProfileCheck::Fresh { .. }));
}

#[tokio::test]
async fn unsafe_starts_are_refused_before_anything_changes() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    let logins = || d.calls().iter().filter(|c| c["args"] == serde_json::json!(["auth", "login"])).count();
    let before = logins();

    d.set("version", "2.1.336 (Claude Code)");
    assert_eq!(d.refused(BackendKind::Claude, Some(&id)).await, StartFailure::CliOutdated);
    d.set("version", "2.1.358 (Claude Code)");

    for case in ["other_folder", "no_folder", "api_key", "not_json"] {
        d.set("status", case);
        assert_eq!(d.refused(BackendKind::Claude, Some(&id)).await, StartFailure::ProfileUnclear, "{case}");
    }
    std::fs::remove_file(d.root.path().join("bin/status")).unwrap();

    // A link to the same folder, and a sign-in file with a second name.
    let folder = d.home().join(".claude-council-1");
    let alias = d.home().join(".claude-alias");
    symlink(&folder, &alias).unwrap();
    let second = d.st.store.add_account(BackendKind::Claude, "Alias", Some(&alias)).unwrap();
    assert_eq!(d.refused(BackendKind::Claude, Some(&second.id)).await, StartFailure::SharedProfile);
    d.st.store.remove_account(&second.id).unwrap();
    std::fs::write(d.home().join("elsewhere"), "").unwrap();
    std::fs::hard_link(d.home().join("elsewhere"), folder.join(".credentials.json")).unwrap();
    assert_eq!(d.refused(BackendKind::Claude, Some(&id)).await, StartFailure::SharedProfile);
    std::fs::remove_file(folder.join(".credentials.json")).unwrap();

    d.st.settings.write().unwrap().claude_path = "/nowhere/claude".into();
    assert_eq!(d.refused(BackendKind::Claude, Some(&id)).await, StartFailure::CliMissing);
    assert_eq!(logins(), before);
}

#[tokio::test]
async fn a_name_that_is_taken_can_be_corrected() {
    let d = desktop();
    d.signed_in(BackendKind::Claude).await;
    d.begin("a", BackendKind::Codex, None).await;
    d.finish("a").await;
    assert_eq!(save(&d.st, "a", "first").await.unwrap(), Saved::Failed { reason: SaveFailure::NameTaken });
    assert!(matches!(save(&d.st, "a", "ChatGPT").await.unwrap(), Saved::Saved { .. }));
}

#[test]
fn versions_and_quoting() {
    assert_eq!(version("2.1.358 (Claude Code)"), Some([2, 1, 358]));
    assert_eq!(version("0.0.0-fake"), None);
    assert!([2, 1, 336] < OLDEST_CLAUDE && [2, 2, 0] > OLDEST_CLAUDE);
    assert_eq!(quote("/home/me/.claude-2"), "/home/me/.claude-2");
    assert_eq!(quote("/a b/it's"), r"'/a b/it'\''s'");
}

/// The real CLIs, never signed in: they start without a terminal, say what Council expects and stop
/// when asked. `COUNCIL_REAL_CLIS=<folder with claude and codex> cargo test real_clis -- --ignored`
#[tokio::test]
#[ignore]
async fn real_clis_start_and_stop() {
    let bin = PathBuf::from(std::env::var("COUNCIL_REAL_CLIS").unwrap());
    let d = desktop();
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        {
            let mut s = d.st.settings.write().unwrap();
            let path = bin.join(kind.as_str()).display().to_string();
            match kind { BackendKind::Claude => s.claude_path = path, BackendKind::Codex => s.codex_path = path }
        }
        assert_eq!(start(&d.st, "r", kind, None).await.unwrap(), Started::Waiting);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(lock(&d.st.signin.pid).is_some(), "{} still waits for the browser", kind.as_str());
        if kind == BackendKind::Codex {
            assert!(!port_free(1455));
        }
        let t = std::time::Instant::now();
        assert!(cancel(&d.st, "r").await.unwrap().gone);
        println!("{} stopped in {:?}", kind.as_str(), t.elapsed());
        assert!(port_free(1455));
    }
}

fn worker_of(st: &AppState, account: &str) -> crate::projects::NewThread {
    let p = st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
    crate::projects::NewThread { project_id: p.id, title: "x".into(), task: "Do it".into(), account_id: account.into(), profile: "read_only".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: None, start_from: None }
}

/// Everything the account's CLI was started for, other than versions, help and status.
fn work_calls(root: &Path, skip: usize) -> Vec<String> {
    let calls = std::fs::read_to_string(root.join("bin/calls")).unwrap();
    calls.lines().skip(skip).filter(|l| !["--version", "\"status\"", "--help", "\"login\"", "\"list\""].iter().any(|x| l.contains(x))).map(String::from).collect()
}

async fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn work_waits_for_a_sign_in_to_its_account_and_then_goes_on() {
    for kind in [BackendKind::Claude, BackendKind::Codex] {
        let d = desktop();
        let id = d.signed_in(kind).await;
        d.set("login", "wait");
        d.begin("a", kind, Some(&id)).await;
        let n = d.calls().len();
        let Desktop { root, st } = d;
        let st = Arc::new(st);
        let _ = st.sink_cell.set(Arc::new(|_, _| {}));
        let t = crate::projects::start_thread(st.clone(), st.sink(), worker_of(&st, &id)).await.unwrap();
        crate::chats::ask_send(st.clone(), st.sink(), None, "Hello".into(), vec![id.clone()]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(work_calls(root.path(), n), Vec::<String>::new());
        assert_eq!(st.store.thread(&t.id).unwrap().status, "queued");
        // Also in the terminal step.
        assert!(terminal(&st, "a", false).await.unwrap().is_some());
        crate::projects::coordinator::start_queued(&st, &st.sink()).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(work_calls(root.path(), n), Vec::<String>::new());
        assert!(cancel(&st, "a").await.unwrap().gone);
        crate::projects::coordinator::start_queued(&st, &st.sink()).await;
        // The fake refuses to do real work (and Codex's worker start already ends at its feature list),
        // which is enough to see that both went on.
        eventually("the reply starts", || !work_calls(root.path(), n).is_empty()).await;
        assert_ne!(st.store.thread(&t.id).unwrap().status, "queued");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_had_started_before_waits_and_can_be_stopped() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    let Desktop { root, st } = d;
    let st = Arc::new(st);
    let _ = st.sink_cell.set(Arc::new(|_, _| {}));
    let t = crate::projects::start_thread(st.clone(), st.sink(), worker_of(&st, &id)).await.unwrap();
    for _ in 0..100 {
        if !crate::projects::is_running(&st, &t.id).await { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    st.store.set_thread_session(&t.id, Some("5c0a4a54-3a6e-4d0e-9d52-4b1f7c1f2a11")).unwrap();
    std::fs::write(root.path().join("bin/login"), "wait").unwrap();
    let mut a = prepare(&st, "a", BackendKind::Claude, Some(&id)).await.unwrap().unwrap();
    a.exit = Some(launch(&a, st.signin.pid.clone(), TIME_LIMIT).unwrap());
    *st.signin.current.lock().await = Some(a);
    let n = std::fs::read_to_string(root.path().join("bin/calls")).unwrap().lines().count();
    crate::projects::resume(st.clone(), st.sink(), &t.id, Some("Go on".into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(crate::projects::is_running(&st, &t.id).await);
    crate::projects::stop(&st, &t.id).await.unwrap();
    for _ in 0..50 {
        if !crate::projects::is_running(&st, &t.id).await { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(st.store.thread(&t.id).unwrap().status, "stopped");
    assert_eq!(work_calls(root.path(), n), Vec::<String>::new());
    cancel(&st, "a").await.unwrap();
}

#[tokio::test]
async fn a_sign_in_is_refused_while_a_reply_or_worker_uses_the_account() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    let reply = d.st.gate.try_enter(&id).unwrap();
    assert_eq!(d.refused(BackendKind::Claude, Some(&id)).await, StartFailure::WorkersRunning);
    drop(reply);
    let t = d.st.store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
    let t = d.st.store.create_thread(&t.id, "x", "y", "claude", &id, None, "read_only", "user").unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    d.st.workers.lock().await.insert(t.id.clone(), crate::projects::worker::Registration::fixture(t.generation, tx));
    assert_eq!(d.refused(BackendKind::Claude, Some(&id)).await, StartFailure::WorkersRunning);
    assert!(!d.st.gate.is_closed(&id), "a refusal leaves the account open");
    d.st.workers.lock().await.clear();
    d.begin("a", BackendKind::Claude, Some(&id)).await;
    assert!(d.st.gate.is_closed(&id));
    d.finish("a").await;
    assert!(!d.st.gate.is_closed(&id), "open again once the sign-in is checked");
}

#[tokio::test]
async fn the_same_claude_account_twice_is_named() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    let same = |c: ProfileCheck| match c { ProfileCheck::Fresh { same_as, .. } => same_as, other => panic!("{other:?}") };
    d.begin("b", BackendKind::Claude, None).await;
    assert_eq!(same(d.finish("b").await).as_deref(), Some("First"));
    d.set("login", "second_account");
    d.begin("c", BackendKind::Claude, None).await;
    assert_eq!(same(d.finish("c").await), None);
    assert!(matches!(save(&d.st, "c", "Second").await.unwrap(), Saved::Saved { .. }));
    d.begin("d", BackendKind::Claude, Some(&id)).await;
    assert_eq!(same(d.finish("d").await).as_deref(), Some("Second"), "signing in again can become a duplicate too");
}

#[tokio::test]
async fn cancel_also_ends_a_cli_behind_a_script() {
    for ignores in ["", "trap '' TERM\n"] {
        let d = desktop();
        d.set("login", "wait");
        let real = d.st.settings.read().unwrap().claude_path.clone();
        let script = d.root.path().join("script");
        // Beside the CLI, something without the sign-in arguments, as a browser would be.
        std::fs::write(&script, format!("#!/bin/sh\n{ignores}[ \"$2\" = login ] && sleep 47 &\n'{real}' \"$@\"\nexit $?\n")).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        d.st.settings.write().unwrap().claude_path = script.display().to_string();
        d.begin("a", BackendKind::Claude, None).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let r = lock(&d.st.signin.pid).as_ref().map(|r| Running { pid: r.pid, mark: r.mark.clone(), args: r.args }).unwrap();
        assert!(!behind(&r).is_empty());
        assert!(cancel(&d.st, "a").await.unwrap().gone);
        assert_eq!(behind(&r), Vec::<i32>::new());
        let mark = format!("{MARK}={}", r.mark);
        let others: Vec<i32> = std::fs::read_dir("/proc").unwrap().filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .filter(|p: &i32| std::fs::read(format!("/proc/{p}/environ")).is_ok_and(|e| e.split(|b| *b == 0).any(|v| v == mark.as_bytes()))).collect();
        assert!(!others.is_empty(), "the browser is left alone");
        for p in others { unsafe { libc::kill(p, libc::SIGKILL) }; }
    }
}

#[tokio::test]
async fn cancel_says_what_the_profile_holds_now() {
    let d = desktop();
    let id = d.signed_in(BackendKind::Claude).await;
    for (login, left) in [
        ("wait", Left::Kept),
        ("stored_then_wait", Left::Changed { email: "second@example.com".into(), previous_email: "first@example.com".into() }),
    ] {
        d.set("login", login);
        d.begin("a", BackendKind::Claude, Some(&id)).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(cancel(&d.st, "a").await.unwrap().left, Some(left));
    }
    d.begin("b", BackendKind::Claude, None).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let left = cancel(&d.st, "b").await.unwrap().left;
    assert!(matches!(&left, Some(Left::Stored { folder }) if folder.contains(".claude-council-")), "{left:?}");
    let codex = d.signed_in_as(BackendKind::Codex, "Codex").await;
    d.set("login", "wait");
    d.begin("c", BackendKind::Codex, Some(&codex)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(cancel(&d.st, "c").await.unwrap().left, Some(Left::SignedOut));
}
