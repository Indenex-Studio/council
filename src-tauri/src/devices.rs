//! Other computers that can run workers (Settings → Devices): e.g. play on the desktop while the
//! laptop does the builds and tests.
//!
//! Council reaches a device over SSH (Tailscale SSH, or any SSH that logs in without a prompt) and
//! only ever runs the fixed command `council node` there (see node.rs): the request is a JSON line
//! on stdin, never a shell string. A worker on a device runs its CLI there, in a worktree of that
//! device's checkout of the repo, signed in with that device's CLI accounts; its stdio comes back
//! over SSH, so the timeline, approvals and the coordinator work as for a local worker. Council's
//! tools reach this computer through a forwarded socket (`ssh -R`).
//!
//! A worker's folder on a device is stored as `@device:path` (path on that device; `~/` = its home).
//! `git::git` runs git there for such folders, so the Changes view, delivery state, reviews and PRs
//! work unchanged.

use crate::backends::CommandPlan;
use crate::projects::workspace::check_path;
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

pub fn get(name: &str) -> Result<DeviceConfig> {
    DEVICES.get_or_init(|| RwLock::new(vec![])).read().unwrap_or_else(|p| p.into_inner()).iter().find(|d| d.name == name).cloned().with_context(|| format!("No device called {name:?} (Settings → Devices)"))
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
        check_path(p).context("invalid device repository folder")?;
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
        local_workspace: None,
        preamble: Some(format!("{request}\n")),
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
fn checked_hello(out: &[u8]) -> Result<Value> {
    let info: Value = serde_json::from_slice(out).context("unexpected answer from the device")?;
    if info["worker_isolation"] != true || info["ok"] != true {
        bail!("{}", info["isolation_error"].as_str().unwrap_or("Update Council on the device to verify worker isolation."));
    }
    Ok(info)
}

pub async fn hello(d: DeviceConfig) -> Result<Value> {
    tokio::task::spawn_blocking(move || {
        let out = run_blocking(&d, &json!({"op": "hello"}), Duration::from_secs(20))?;
        checked_hello(&out)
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

/// Make the worker's worktree on the device: fetch the base branch and branch off what's on GitHub
/// (the device's checkout may be behind). Returns the folder there.
pub fn add_worktree(d: &DeviceConfig, project_id: &str, branch: &str, base: &str) -> Result<String> {
    add_from_source(d, project_id, branch, base, base)
}

pub(crate) fn add_from_source(d: &DeviceConfig, project_id: &str, branch: &str, base: &str, source: &str) -> Result<String> {
    // Stored settings may predate path validation. Check both paths before even fetching.
    validate(d)?;
    let repo = repo_on(d, project_id)?;
    let dir = format!("~/.local/share/council/device-worktrees/{project_id}/{}", branch.replace('/', "-"));
    check_path(&dir)?;
    crate::projects::workspace::check_branch(branch)?;
    crate::projects::workspace::check_branch(base)?;
    crate::projects::workspace::check_branch(source)?;
    // An older helper could silently ignore a second branch field. Require the new operation.
    let request = json!({"op":"add_pinned_worktree", "source":source, "repo":repo, "dir":dir, "branch":branch, "base":base});
    run_blocking(d, &request, Duration::from_secs(240)).with_context(|| format!("making the worktree on {}", d.name))?;
    Ok(dir)
}

pub fn remove_worktree(device: &str, project_id: &str, dir: &str, force: bool) -> Result<()> {
    let d = get(device)?;
    validate(&d)?;
    check_path(dir)?;
    let repo = repo_on(&d, project_id)?;
    let request = json!({"op":"remove_worktree", "repo":repo, "dir":dir, "force":force});
    run_blocking(&d, &request, Duration::from_secs(120)).map(|_| ())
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
    fn device_checks_reject_legacy_and_failed_isolation_reports() {
        assert!(checked_hello(br#"{"ok":true}"#).is_err());
        assert!(checked_hello(br#"{"ok":true,"worker_isolation":false}"#).is_err());
        assert!(checked_hello(br#"{"ok":true,"worker_isolation":true}"#).is_ok());
    }

    #[test]
    fn malformed_device_paths_fail_before_git() {
        // No registered device or SSH needed. Getting as far as git would fail with "No device".
        let mut d = DeviceConfig { name: "fixture".into(), host: "fixture".into(), ..Default::default() };
        for path in ["~/repo/../other", "/repo/./other", "~/@laptop:~/repo", "~/~/repo", "/repo//other", "~//repo"] {
            d.repos.insert("p".into(), path.into());
            assert!(validate(&d).is_err(), "{path}");
            let error = add_worktree(&d, "p", "worker", "main").unwrap_err();
            assert!(error.to_string().contains("invalid device repository folder"), "{error:#}");
        }
        d.repos.clear();
        d.repos.insert("../escape".into(), "~/repo/".into());
        validate(&d).unwrap();
        let error = add_worktree(&d, "../escape", "worker", "main").unwrap_err();
        assert!(error.to_string().contains("malformed device path"), "{error:#}");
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
