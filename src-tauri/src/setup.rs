//! "Check setup": find each CLI, read its version, ask it whether each account is signed in, and
//! (on request) run a tiny test prompt. Only the CLIs' own status commands are used; Council never
//! opens their credential files.

use crate::backends::{oneshot, Account, BackendError, BackendKind, InputMode, LaunchSpec};
use crate::paths::{self, Paths};
use crate::settings::Settings;
use anyhow::{anyhow, Result};
use serde::Serialize;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct CliStatus {
    pub kind: BackendKind,
    pub path: Option<String>,
    pub version: Option<String>,
    pub error: Option<String>,
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountStatus {
    pub id: String,
    pub signed_in: bool,
    /// Plan / method as the CLI reports it, e.g. "claude.ai · max" or "Logged in using ChatGPT".
    pub detail: String,
    /// Email the CLI reports for this account, shown so the user can tell accounts apart. Not stored.
    pub email: Option<String>,
    pub expires_at: Option<String>,
    pub error: Option<String>,
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub id: String,
    pub ok: bool,
    pub reply: String,
    pub elapsed_ms: u64,
    pub error: Option<BackendError>,
    pub message: Option<String>,
    pub fix: Option<String>,
}

pub fn cli_name(kind: BackendKind) -> &'static str {
    kind.as_str()
}

pub fn find_cli(kind: BackendKind, s: &Settings, home: &std::path::Path) -> Result<PathBuf> {
    let configured = match kind {
        BackendKind::Claude => &s.claude_path,
        BackendKind::Codex => &s.codex_path,
    };
    if !configured.trim().is_empty() {
        return paths::validate_executable(configured, home);
    }
    paths::which(cli_name(kind)).ok_or_else(|| anyhow!("`{}` was not found on PATH", cli_name(kind)))
}

fn install_hint(kind: BackendKind) -> String {
    match kind {
        BackendKind::Claude => "Install Claude Code, or set its full path in Settings.".into(),
        BackendKind::Codex => "Install the Codex CLI, or set its full path in Settings.".into(),
    }
}

pub fn sign_in_hint(a: &Account) -> String {
    let env = match &a.folder {
        Some(f) => format!("{}={} ", a.kind.account_env(), f.display()),
        None => String::new(),
    };
    match a.kind {
        BackendKind::Claude => format!("Run `{env}claude` in a terminal and sign in, then check again."),
        BackendKind::Codex => format!("Run `{env}codex login` in a terminal, then check again."),
    }
}

/// Run a short command with an argument list and the account's environment.
async fn run_cmd(program: &PathBuf, args: &[&str], account: Option<&Account>, cwd: &PathBuf) -> Result<(bool, String, String)> {
    let mut c = tokio::process::Command::new(program);
    c.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Some(a) = account {
        let var = a.kind.account_env();
        match &a.folder {
            Some(f) => {
                c.env(var, f);
            }
            None => {
                c.env_remove(var);
            }
        }
    }
    let out = tokio::time::timeout(Duration::from_secs(20), c.output())
        .await
        .map_err(|_| anyhow!("{} {} did not finish in 20 s", program.display(), args.join(" ")))??;
    Ok((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

pub async fn cli_status(kind: BackendKind, s: &Settings, p: &Paths) -> CliStatus {
    let path = match find_cli(kind, s, &p.home) {
        Ok(path) => path,
        Err(e) => return CliStatus { kind, path: None, version: None, error: Some(e.to_string()), fix: Some(install_hint(kind)) },
    };
    let cwd = p.runtime.clone();
    match run_cmd(&path, &["--version"], None, &cwd).await {
        Ok((true, out, _)) => CliStatus { kind, path: Some(path.display().to_string()), version: Some(out.trim().to_string()), error: None, fix: None },
        Ok((false, out, err)) => CliStatus { kind, path: Some(path.display().to_string()), version: None, error: Some(format!("{}{}", out.trim(), err.trim())), fix: Some(install_hint(kind)) },
        Err(e) => CliStatus { kind, path: Some(path.display().to_string()), version: None, error: Some(e.to_string()), fix: None },
    }
}

pub async fn account_status(a: &Account, s: &Settings, p: &Paths) -> AccountStatus {
    let mut st = AccountStatus { id: a.id.clone(), signed_in: false, detail: String::new(), email: None, expires_at: None, error: None, fix: None };
    if let Some(f) = &a.folder {
        if !f.is_dir() {
            st.error = Some(format!("{} does not exist", f.display()));
            st.fix = Some(sign_in_hint(a));
            return st;
        }
    }
    let path = match find_cli(a.kind, s, &p.home) {
        Ok(p) => p,
        Err(e) => {
            st.error = Some(e.to_string());
            return st;
        }
    };
    let cwd = p.runtime.clone();
    let r = match a.kind {
        BackendKind::Claude => run_cmd(&path, &["auth", "status", "--json"], Some(a), &cwd).await,
        BackendKind::Codex => run_cmd(&path, &["login", "status"], Some(a), &cwd).await,
    };
    match (a.kind, r) {
        (_, Err(e)) => st.error = Some(e.to_string()),
        (BackendKind::Claude, Ok((_, out, err))) => parse_claude_status(&mut st, &out, &err),
        (BackendKind::Codex, Ok((ok, out, err))) => parse_codex_status(&mut st, ok, &out, &err),
    }
    if !st.signed_in && st.fix.is_none() {
        st.fix = Some(sign_in_hint(a));
    }
    st
}

fn parse_claude_status(st: &mut AccountStatus, out: &str, err: &str) {
    // The CLI may print warnings before the JSON object.
    let json_start = out.find('{').unwrap_or(0);
    match serde_json::from_str::<serde_json::Value>(&out[json_start..]) {
        Ok(v) => {
            st.signed_in = v["loggedIn"].as_bool().unwrap_or(false);
            let method = v["authMethod"].as_str().unwrap_or("");
            let plan = v["subscriptionType"].as_str().unwrap_or("");
            st.detail = [method, plan].iter().filter(|x| !x.is_empty() && **x != "none").cloned().collect::<Vec<_>>().join(" · ");
            st.email = v["email"].as_str().map(String::from);
            st.expires_at = v["loginExpiresAt"].as_str().map(String::from);
            if !st.signed_in {
                st.error = Some("Not signed in (or the sign-in expired)".into());
            }
        }
        Err(_) => st.error = Some(format!("Unexpected output from `claude auth status`: {}", first_line(out, err))),
    }
}

fn parse_codex_status(st: &mut AccountStatus, ok: bool, out: &str, err: &str) {
    let text = format!("{out}\n{err}");
    let line = text.lines().find(|l| l.to_ascii_lowercase().contains("logged in")).map(str::trim);
    match (ok, line) {
        (true, Some(l)) if !l.to_ascii_lowercase().contains("not logged in") => {
            st.signed_in = true;
            st.detail = l.to_string();
        }
        _ => st.error = Some(first_line(out, err)),
    }
}

fn first_line(out: &str, err: &str) -> String {
    out.lines().chain(err.lines()).map(str::trim).find(|l| !l.is_empty() && !l.starts_with("WARNING")).unwrap_or("no output").to_string()
}

pub async fn test_prompt(a: &Account, s: &Settings, p: &Paths) -> TestResult {
    let fail = |msg: String, fix: Option<String>| TestResult { id: a.id.clone(), ok: false, reply: String::new(), elapsed_ms: 0, error: Some(BackendError::Other), message: Some(msg), fix };
    let program = match find_cli(a.kind, s, &p.home) {
        Ok(p) => p,
        Err(e) => return fail(e.to_string(), Some(install_hint(a.kind))),
    };
    let dir = match p.new_scratch("check") {
        Ok(d) => d,
        Err(e) => return fail(e.to_string(), None),
    };
    let mut spec = LaunchSpec::chat_seat(program, a.clone(), dir.clone());
    spec.input = InputMode::OneShot;
    spec.model = match a.kind {
        BackendKind::Claude => Some(s.claude_model.clone()),
        BackendKind::Codex => Some(s.codex_model.clone()),
    }
    .filter(|m| !m.is_empty());
    let r = oneshot::run(&spec, "Reply with exactly the word: ok", Duration::from_secs(120)).await;
    let _ = std::fs::remove_dir_all(&dir);
    match r {
        Ok(o) => {
            let fix = match o.error {
                Some(BackendError::NotSignedIn) => Some(sign_in_hint(a)),
                Some(BackendError::UsageLimit) => Some("This account has hit its usage limit. Use another account until it resets.".into()),
                _ => None,
            };
            TestResult { id: a.id.clone(), ok: o.ok && !o.reply.trim().is_empty(), reply: o.reply, elapsed_ms: o.elapsed_ms, error: o.error, message: o.message, fix }
        }
        Err(e) => fail(e.to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> AccountStatus {
        AccountStatus { id: "a".into(), signed_in: false, detail: String::new(), email: None, expires_at: None, error: None, fix: None }
    }

    #[test]
    fn claude_status_parsing() {
        let mut s = st();
        parse_claude_status(&mut s, r#"{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"max","email":"a@b.c","loginExpiresAt":"2027-01-14T01:36:41.525Z"}"#, "");
        assert!(s.signed_in);
        assert_eq!(s.detail, "claude.ai · max");
        assert_eq!(s.expires_at.as_deref(), Some("2027-01-14T01:36:41.525Z"));
        let mut s = st();
        parse_claude_status(&mut s, "\nClaude configuration file not found\n{\"loggedIn\":false,\"authMethod\":\"none\"}", "");
        assert!(!s.signed_in);
        assert!(s.error.is_some());
        assert_eq!(s.detail, "");
    }

    #[test]
    fn codex_status_parsing() {
        let mut s = st();
        parse_codex_status(&mut s, true, "Logged in using ChatGPT\n", "");
        assert!(s.signed_in);
        let mut s = st();
        parse_codex_status(&mut s, false, "", "Not logged in\n");
        assert!(!s.signed_in);
        let mut s = st();
        parse_codex_status(&mut s, false, "", "WARNING: x\nError loading configuration: CODEX_HOME points to \"/x\"");
        assert!(s.error.unwrap().starts_with("Error loading"));
    }

    /// Runs against the real CLIs and the real accounts in $HOME; sends one tiny prompt per account.
    /// `cargo test real_setup -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_setup_check() {
        let t = tempfile::tempdir().unwrap();
        let mut p = Paths::under(t.path());
        p.home = dirs::home_dir().unwrap();
        p.ensure().unwrap();
        let s = Settings::default();
        for k in [BackendKind::Claude, BackendKind::Codex] {
            let c = cli_status(k, &s, &p).await;
            println!("CLI {k:?}: {:?} {:?} {:?}", c.path, c.version, c.error);
            assert!(c.version.is_some());
        }
        let store = crate::store::Store::in_memory().unwrap();
        store.seed_accounts(&p.home).unwrap();
        for a in store.accounts().unwrap() {
            let st = account_status(&a, &s, &p).await;
            println!("ACCOUNT {} signed_in={} detail={:?} expires={:?} err={:?}", a.name, st.signed_in, st.detail, st.expires_at, st.error);
            if st.signed_in {
                let r = test_prompt(&a, &s, &p).await;
                println!("  TEST ok={} reply={:?} {}ms err={:?} msg={:?}", r.ok, r.reply, r.elapsed_ms, r.error, r.message);
                // A limited account is a correct, detected outcome, not a failure of the check.
                assert!(r.ok || r.error == Some(BackendError::UsageLimit), "{r:?}");
            }
        }
    }

    #[test]
    fn hints_name_the_folder() {
        let a = Account { id: "1".into(), kind: BackendKind::Claude, name: "n".into(), folder: Some("/h/.claude-new".into()) };
        assert_eq!(sign_in_hint(&a), "Run `CLAUDE_CONFIG_DIR=/h/.claude-new claude` in a terminal and sign in, then check again.");
        let a = Account { id: "1".into(), kind: BackendKind::Codex, name: "n".into(), folder: None };
        assert_eq!(sign_in_hint(&a), "Run `codex login` in a terminal, then check again.");
    }
}
