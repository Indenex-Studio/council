//! Other computers that can run workers (Settings → Devices): e.g. play on the desktop while the
//! laptop does the builds and tests.
//!
//! Council reaches a device over SSH (Tailscale SSH, or any SSH that logs in without a prompt) and
//! only ever runs the fixed command `council node` there (see node.rs): the request is a JSON line
//! on stdin, never a shell string. A worker on a device runs its CLI there, in a worktree of that
//! device's checkout of the repo, with the account's config folder mapped to that device's home
//! (check_account refuses a device signed in there as another account); its stdio comes back
//! over SSH, so the timeline, approvals and the coordinator work as for a local worker. Council's
//! tools reach this computer through a forwarded socket (`ssh -R`).
//!
//! A worker's folder on a device is stored as `@device:path` (path on that device; `~/` = its home).
//! `git::git` runs git there for such folders, so the Changes view, delivery state, reviews and PRs
//! work unchanged.

use crate::backends::CommandPlan;
use crate::projects::workspace::{self, DeviceWorktree};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DeviceConfig {
    /// Short name the user and the coordinator use: "laptop".
    pub name: String,
    /// SSH destination: the Tailscale name ("laptop" or "laptop.tailnet.ts.net"), or user@host.
    pub host: String,
    /// Council on that device; empty = `council` on its PATH.
    pub council: String,
    /// Each project's repo folder on that device (project id → path, `~/` allowed).
    pub repos: BTreeMap<String, String>,
}

static DEVICES: OnceLock<RwLock<Vec<DeviceConfig>>> = OnceLock::new();
static RUNTIME: OnceLock<PathBuf> = OnceLock::new();

/// Called at start-up and whenever settings change.
pub fn set(devices: &[DeviceConfig], runtime: &std::path::Path) {
    let _ = RUNTIME.set(runtime.to_path_buf());
    *DEVICES.get_or_init(|| RwLock::new(vec![])).write().unwrap_or_else(|p| p.into_inner()) = devices.to_vec();
}

/// Tests run side by side and share the devices, so each adds its own instead of replacing them all.
#[cfg(test)]
pub(crate) fn add(device: DeviceConfig) {
    let mut devices = DEVICES.get_or_init(|| RwLock::new(vec![])).write().unwrap_or_else(|p| p.into_inner());
    devices.retain(|d| d.name != device.name);
    devices.push(device);
}

pub fn get(name: &str) -> Result<DeviceConfig> {
    let devices = DEVICES.get_or_init(|| RwLock::new(vec![])).read().unwrap_or_else(|p| p.into_inner());
    let mut matches = devices.iter().filter(|d| d.name == name);
    let d = matches.next().with_context(|| format!("No device called {name:?} (Settings → Devices)"))?;
    if matches.next().is_some() {
        bail!("More than one device called {name:?} (Settings → Devices)");
    }
    Ok(d.clone())
}

pub fn all() -> Vec<DeviceConfig> {
    DEVICES.get_or_init(|| RwLock::new(vec![])).read().unwrap_or_else(|p| p.into_inner()).clone()
}

pub fn validate(d: &DeviceConfig) -> Result<()> {
    if d.name.is_empty() || d.name.len() > 24 || !d.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        bail!("A device name is lowercase letters, digits and dashes, like laptop");
    }
    if d.host.is_empty() || d.host.starts_with('-') || d.host.len() > 200 || !d.host.chars().all(|c| c.is_ascii_alphanumeric() || "._-@".contains(c)) {
        bail!("The SSH address should look like laptop, laptop.tailnet.ts.net or me@laptop");
    }
    if !d.council.is_empty() && (d.council.starts_with('-') || !d.council.chars().all(|c| c.is_ascii_alphanumeric() || "._/~-".contains(c))) {
        bail!("Council's path on the device may only use letters, digits and . _ / ~ -");
    }
    for p in d.repos.values() {
        workspace::check_path(p).context("invalid device repository folder")?;
    }
    Ok(())
}

/// `@laptop:~/x` → ("laptop", "~/x").
pub fn split(p: &str) -> Option<(&str, &str)> {
    p.strip_prefix('@')?.split_once(':')
}

pub fn remote_path(device: &str, path: &str) -> String {
    format!("@{device}:{path}")
}

fn ssh_program() -> OsString {
    std::env::var_os("COUNCIL_SSH").unwrap_or_else(|| "ssh".into())
}

fn council_on(d: &DeviceConfig) -> String {
    if d.council.trim().is_empty() { "council".into() } else { d.council.trim().to_string() }
}

/// Tailscale SSH in "check" mode wants a browser sign-in now and then, which a background connection can't do.
fn tailscale_check(stderr: &str) -> Option<String> {
    if !stderr.contains("requires an additional check") {
        return None;
    }
    let url = stderr.split_whitespace().find(|w| w.starts_with("https://login.tailscale.com/")).unwrap_or("the link it shows");
    Some(format!("Tailscale SSH wants you to confirm it's you: open {url} once. To stop it asking again (Council connects in the background), set your tailnet's SSH rule to \"accept\" instead of \"check\" at https://login.tailscale.com/admin/acls."))
}

/// SSH options: never prompt, share one connection per device, notice dead links. A device's host key is
/// trusted the first time (the tailnet already vouches for the machine); a changed key still fails.
fn ssh_args(d: &DeviceConfig, forwards: &[(String, PathBuf)]) -> Vec<OsString> {
    let control = RUNTIME.get().cloned().unwrap_or_else(std::env::temp_dir).join("ssh-%C");
    let mut a: Vec<OsString> = ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "StrictHostKeyChecking=accept-new", "-o", "ServerAliveInterval=30", "-o", "StreamLocalBindUnlink=yes", "-o", "ControlMaster=auto", "-o", "ControlPersist=600"].iter().map(OsString::from).collect();
    a.push("-o".into());
    a.push(format!("ControlPath={}", control.display()).into());
    for (remote, local) in forwards {
        a.push("-R".into());
        a.push(format!("{remote}:{}", local.display()).into());
    }
    a.push(d.host.clone().into());
    a.push(council_on(d).into());
    a.push("node".into());
    a
}

/// A process that runs `request` on the device; its stdio is the remote program's.
pub fn node_plan(d: &DeviceConfig, request: &Value, forwards: &[(String, PathBuf)]) -> CommandPlan {
    CommandPlan {
        program: PathBuf::from(ssh_program()),
        args: ssh_args(d, forwards),
        env_set: vec![],
        env_remove: vec![],
        cwd: RUNTIME.get().cloned().unwrap_or_else(std::env::temp_dir),
        preamble: Some(format!("{request}\n")),
        background: false,
    }
}

/// Run one request to completion (blocking, with a time limit) and return its stdout.
pub fn run_blocking(d: &DeviceConfig, request: &Value, timeout: Duration) -> Result<Vec<u8>> {
    let plan = node_plan(d, request, &[]);
    let mut c = std::process::Command::new(&plan.program);
    c.args(&plan.args).current_dir(&plan.cwd).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = c.spawn().context("could not start ssh")?;
    if let (Some(mut i), Some(p)) = (child.stdin.take(), plan.preamble.as_ref()) {
        i.write_all(p.as_bytes())?;
    }
    let mut out = child.stdout.take().context("no stdout")?;
    let mut err = child.stderr.take().context("no stderr")?;
    let reader = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = out.read_to_end(&mut b);
        b
    });
    let ereader = std::thread::spawn(move || {
        let mut b = String::new();
        let _ = err.read_to_string(&mut b);
        b
    });
    let until = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            let err = ereader.join().unwrap_or_default();
            if let Some(m) = tailscale_check(&err) {
                bail!("{m}");
            }
            bail!("{} didn't answer in time", d.name);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = reader.join().unwrap_or_default();
    let stderr = ereader.join().unwrap_or_default();
    if !status.success() {
        let msg = stderr.trim();
        if let Some(m) = tailscale_check(msg) {
            bail!("{m}");
        }
        if msg.contains("Host key verification") {
            bail!("{}'s SSH host key changed since Council first connected: {msg}. If you reinstalled it, remove its old key with `ssh-keygen -R {}` and press Check again.", d.name, d.host);
        }
        if msg.contains("Permission denied") {
            bail!("Can't log in to {} over SSH without a prompt: {msg}. On the device, turn on Tailscale SSH (`sudo tailscale up --ssh`).", d.name);
        }
        if msg.contains("command not found") || msg.contains("No such file") && msg.contains("council") {
            bail!("Council isn't installed on {} (or not at the path in Settings → Devices)", d.name);
        }
        bail!("{} ({}): {}", d.name, d.host, if msg.is_empty() { "failed" } else { msg });
    }
    Ok(stdout)
}

/// Run git on the device (in `cwd` there).
pub fn git(device: &str, cwd: &str, args: &[&str]) -> Result<String> {
    let d = get(device)?;
    let out = run_blocking(&d, &json!({"op": "run", "program": "git", "args": args, "cwd": cwd, "env_set": [["GIT_TERMINAL_PROMPT", "0"]]}), Duration::from_secs(120))?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// What's on the device: its name, home and which of claude/codex/git/gh it has.
pub async fn hello(d: DeviceConfig) -> Result<Value> {
    tokio::task::spawn_blocking(move || {
        let out = run_blocking(&d, &json!({"op": "hello"}), Duration::from_secs(20))?;
        serde_json::from_slice::<Value>(&out).context("unexpected answer from the device")
    })
    .await?
}

/// A file from the device (a worker's image or video for Visuals).
pub fn read_file(device: &str, path: &str) -> Result<Vec<u8>> {
    let d = get(device)?;
    run_blocking(&d, &json!({"op": "read_file", "path": path}), Duration::from_secs(300))
}

/// Where a project's repo is on a device.
pub fn repo_on(d: &DeviceConfig, project_id: &str) -> Result<String> {
    d.repos.get(project_id).cloned().with_context(|| format!("Set this project's repo folder on {} first (Settings → Devices)", d.name))
}

pub(crate) fn worktree(d: &DeviceConfig, project: &str, branch: &str, cwd: &str) -> Result<DeviceWorktree> {
    // Persisted settings and worker rows may predate validation.
    validate(d)?;
    workspace::check_path(cwd)?;
    let expected = workspace::device_dir(project, branch)?;
    // Reject wrong project/branch components before any SSH probe. Only the
    // node can additionally check the home prefix of an absolute locator.
    let path = std::path::Path::new(cwd);
    if (path.is_absolute() && !path.ends_with(&expected[2..])) ||
        (!path.is_absolute() && path != std::path::Path::new(&expected)) {
        bail!("Wrong device worktree for this project and branch");
    }
    let repo = repo_on(d, project)?;
    Ok(DeviceWorktree { project: project.into(), branch: branch.into(), cwd: cwd.into(), repo })
}

/// Send one operation to the selected device, including the repo mapping.
/// Legacy helpers must reject this operation before doing any work.
pub fn add_worktree(d: &DeviceConfig, project: &str, branch: &str, base: &str) -> Result<String> {
    let dir = workspace::device_dir(project, branch)?;
    let target = worktree(d, project, branch, &dir)?;
    workspace::check_branch(base)?;
    let req = json!({"op":"add_worker_worktree", "target":target, "base":base});
    run_blocking(d, &req, Duration::from_secs(240))
        .with_context(|| format!("making the worktree on {} (both computers need updated Council)", d.name))?;
    Ok(dir)
}

pub(crate) fn remove_worktree(d: &DeviceConfig, target: DeviceWorktree, force: bool) -> Result<()> {
    let req = json!({"op":"remove_worker_worktree", "target":target, "force":force});
    run_blocking(d, &req, Duration::from_secs(120)).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_validation() {
        assert_eq!(split("@laptop:~/w/x"), Some(("laptop", "~/w/x")));
        assert_eq!(split("/home/x"), None);
        let ok = DeviceConfig { name: "laptop".into(), host: "laptop.tail1234.ts.net".into(), ..Default::default() };
        validate(&ok).unwrap();
        for bad in [
            DeviceConfig { name: "Lap Top".into(), ..ok.clone() },
            DeviceConfig { host: "-oProxyCommand=x".into(), ..ok.clone() },
            DeviceConfig { host: "a;b".into(), ..ok.clone() },
            DeviceConfig { council: "council; rm".into(), ..ok.clone() },
            DeviceConfig { repos: [("p".into(), "relative".into())].into(), ..ok.clone() },
        ] {
            assert!(validate(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn stale_worker_paths_fail_before_ssh() {
        let d = DeviceConfig {
            name: "laptop".into(), host: "laptop".into(),
            repos: [("p".into(), "~/Repo With Spaces".into())].into(), ..Default::default()
        };
        let dir = workspace::device_dir("p", "test/task").unwrap();
        assert!(worktree(&d, "p", "test/task", &dir).is_ok());
        assert!(worktree(&d, "p", "test/task", &format!("{dir}-other")).is_err());
        assert!(worktree(&d, "p", "test/task", &dir.replace("/p/", "/p-extra/")).is_err());
        assert!(worktree(&d, "p", "test/task", &format!("{dir}/../test-task")).is_err());
        assert!(worktree(&d, "p", "test/task", &format!("@laptop:{dir}")).is_err());
        assert!(worktree(&d, "p", "test/task", &dir.replace("~/", "/home/Linux Laptop/")).is_ok());
    }

    #[test]
    fn ssh_never_prompts_and_runs_only_council_node() {
        let d = DeviceConfig { name: "laptop".into(), host: "laptop".into(), ..Default::default() };
        let a: Vec<String> = ssh_args(&d, &[("~/.cache/council/fwd.sock".into(), PathBuf::from("/run/c.sock"))]).into_iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(a.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
        assert!(a.windows(2).any(|w| w == ["-R", "~/.cache/council/fwd.sock:/run/c.sock"]));
        assert_eq!(&a[a.len() - 3..], ["laptop", "council", "node"]);
    }
}

/// The account's config folder as the device should see it: a folder under this computer's home
/// is the same folder under the device's home (`~/…`, which the device's node expands). None means
/// the CLI's default folder there: for the default account, and for a folder outside the home,
/// whose path means nothing on another computer (check_account still verifies the sign-in).
pub(crate) fn account_folder(account: &crate::backends::Account) -> Option<String> {
    let folder = account.folder.as_ref()?;
    let rest = folder.strip_prefix(dirs::home_dir()?).ok()?;
    (!rest.as_os_str().is_empty()).then(|| format!("~/{}", rest.to_string_lossy()))
}

/// The file that says who an account's CLI is signed in as, relative to a config folder (or the
/// default one under `home`).
fn identity_file(kind: crate::backends::BackendKind, folder: Option<&str>, home: &str) -> String {
    use crate::backends::BackendKind;
    let join = |dir: &str, file: &str| format!("{}/{file}", dir.trim_end_matches('/'));
    match (kind, folder) {
        (BackendKind::Claude, Some(f)) => join(f, ".claude.json"),
        (BackendKind::Claude, None) => join(home, ".claude.json"),
        (BackendKind::Codex, Some(f)) => join(f, "auth.json"),
        (BackendKind::Codex, None) => join(home, ".codex/auth.json"),
    }
}

/// The signed-in account's id in that file: Claude's `oauthAccount.accountUuid`, Codex's
/// `tokens.account_id`. None when the file isn't a sign-in Council can read.
pub(crate) fn signed_in_as(kind: crate::backends::BackendKind, bytes: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let id = match kind {
        crate::backends::BackendKind::Claude => &v["oauthAccount"]["accountUuid"],
        crate::backends::BackendKind::Codex => &v["tokens"]["account_id"],
    };
    id.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

/// A worker on a device runs that device's CLI with the account's config folder. Refuse the
/// launch unless the device is signed in there as the same account this computer is: otherwise
/// the work (and its usage) would land on whatever account the device happens to use. When this
/// computer's own sign-in can't be read there is nothing to compare, and the launch goes ahead.
/// Ok(true) when the sign-in matched, Ok(false) when there was nothing to compare.
pub(crate) async fn check_account(d: &DeviceConfig, account: &crate::backends::Account, home: &std::path::Path) -> Result<bool> {
    let dev = d.clone();
    check_account_with(d, account, home, move |path| async move {
        tokio::task::spawn_blocking(move || run_blocking(&dev, &json!({"op": "read_file", "path": path}), Duration::from_secs(30))).await?
    })
    .await
}

async fn check_account_with<F, Fut>(d: &DeviceConfig, account: &crate::backends::Account, home: &std::path::Path, read_there: F) -> Result<bool>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>>>,
{
    let local_home = home.to_string_lossy().into_owned();
    let local_folder = account.folder.as_ref().map(|f| f.to_string_lossy().into_owned());
    let local = identity_file(account.kind, local_folder.as_deref(), &local_home);
    let Some(want) = std::fs::read(&local).ok().and_then(|b| signed_in_as(account.kind, &b)) else {
        return Ok(false);
    };
    let folder = account_folder(account);
    let there = identity_file(account.kind, folder.as_deref(), "~");
    let read = read_there(there.clone()).await;
    let var = account.kind.account_env();
    let login = match &folder {
        Some(f) => format!("{var}={f} {} login", account.kind.as_str()),
        None => format!("{} login (its default folder)", account.kind.as_str()),
    };
    let got = match read {
        Ok(b) => signed_in_as(account.kind, &b),
        Err(e) => bail!("{} isn't signed in on {} ({there} can't be read: {e:#}). Sign it in there with `{login}`, or run this work elsewhere.", account.name, d.name),
    };
    match got {
        Some(g) if g == want => Ok(true),
        Some(_) => bail!("On {}, {there} is signed in as a different account than {}, so Council won't start this worker there. Sign {} in on {} with `{login}`, or run this work elsewhere.", d.name, account.name, account.name, d.name),
        None => bail!("{} isn't signed in on {} ({there} has no sign-in). Sign it in there with `{login}`, or run this work elsewhere.", account.name, d.name),
    }
}

#[cfg(test)]
mod account_tests {
    use super::*;
    use crate::backends::{Account, BackendKind};

    #[test]
    fn account_folders_map_to_the_device_home() {
        let home = dirs::home_dir().unwrap();
        let acct = |folder: Option<PathBuf>| Account { id: "a".into(), kind: BackendKind::Claude, name: "A".into(), folder };
        assert_eq!(account_folder(&acct(None)), None);
        assert_eq!(account_folder(&acct(Some(home.join(".claude-new")))).as_deref(), Some("~/.claude-new"));
        assert_eq!(account_folder(&acct(Some("/srv/claude".into()))), None);
        assert_eq!(identity_file(BackendKind::Claude, None, "~"), "~/.claude.json");
        assert_eq!(identity_file(BackendKind::Claude, Some("~/.claude-new/"), "~"), "~/.claude-new/.claude.json");
        assert_eq!(identity_file(BackendKind::Codex, None, "/home/k"), "/home/k/.codex/auth.json");
    }

    #[test]
    fn reads_who_a_cli_is_signed_in_as() {
        assert_eq!(signed_in_as(BackendKind::Claude, br#"{"oauthAccount":{"accountUuid":"33dbcda7"}}"#).as_deref(), Some("33dbcda7"));
        assert_eq!(signed_in_as(BackendKind::Claude, br#"{"oauthAccount":{}}"#), None);
        assert_eq!(signed_in_as(BackendKind::Claude, b"not json"), None);
        assert_eq!(signed_in_as(BackendKind::Codex, br#"{"tokens":{"account_id":"acc-1"}}"#).as_deref(), Some("acc-1"));
    }

    /// A device signed in as another account is refused before anything starts there.
    #[tokio::test]
    async fn refuses_a_device_signed_in_as_another_account() {
        let here = tempfile::tempdir().unwrap();
        std::fs::write(here.path().join(".claude.json"), r#"{"oauthAccount":{"accountUuid":"apple"}}"#).unwrap();
        let account = Account { id: "a".into(), kind: BackendKind::Claude, name: "Claude-Apple".into(), folder: None };
        let d = DeviceConfig { name: "laptop".into(), host: "laptop".into(), ..Default::default() };
        let answer = |body: &'static str| move |path: String| async move {
            assert_eq!(path, "~/.claude.json");
            Ok(body.as_bytes().to_vec())
        };
        let e = check_account_with(&d, &account, here.path(), answer(r#"{"oauthAccount":{"accountUuid":"lgus"}}"#)).await.unwrap_err().to_string();
        assert!(e.contains("different account"), "{e}");
        let e = check_account_with(&d, &account, here.path(), answer("{}")).await.unwrap_err().to_string();
        assert!(e.contains("isn't signed in"), "{e}");
        assert!(check_account_with(&d, &account, here.path(), answer(r#"{"oauthAccount":{"accountUuid":"apple"}}"#)).await.unwrap());
        // Nothing to compare with on this computer: the launch isn't held back.
        assert!(!check_account_with(&d, &account, &here.path().join("nowhere"), |_| async { anyhow::bail!("unreachable") }).await.unwrap());
    }
}
