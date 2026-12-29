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
        self.set("login", "success");
        self.begin("first", kind, None).await;
        assert!(matches!(self.finish("first").await, ProfileCheck::Fresh { .. }));
        match save(&self.st, "first", "First").await.unwrap() {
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
        let pid = lock(&d.st.signin.pid).expect("running");
        let (ended, stopped) = tokio::join!(wait(&d.st, "a"), cancel(&d.st, "a"));
        assert!(stopped.unwrap());
        assert_eq!(ended.unwrap(), Ended::Stopped);
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the program is gone");
        assert!(lock(&d.st.signin.pid).is_none());
        assert!(cancel(&d.st, "a").await.unwrap(), "asking again is harmless");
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
    let pid = lock(&d.st.signin.pid).unwrap();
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
        assert!(cancel(&d.st, "r").await.unwrap());
        println!("{} stopped in {:?}", kind.as_str(), t.elapsed());
        assert!(port_free(1455));
    }
}
