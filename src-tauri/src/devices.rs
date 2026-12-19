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
        if !(p.starts_with('/') || p.starts_with("~/")) || p.contains('\n') {
            bail!("Repo folders on a device are full paths (or start with ~/)");
        }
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
    }
}

// A prefix ending at a record boundary can look like complete Git output.
fn read_stream(mut stream: impl Read) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn finish_stream(reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>> {
    reader.join().map_err(|_| anyhow::anyhow!("Device stream reader panicked"))?
        .context("Incomplete device response")
}

/// Run one request to completion (blocking, with a time limit) and return its stdout.
pub fn run_blocking(d: &DeviceConfig, request: &Value, timeout: Duration) -> Result<Vec<u8>> {
    run_checked(d, request, timeout, OutputCheck::Normal)
}

enum OutputCheck { Normal, RefListing, MissingRef }

pub(crate) fn require_missing_ref(code: Option<i32>, stdout: &[u8], stderr: &str) -> Result<()> {
    // Both quiet probes must return the documented negative result.
    // Treat diagnostics, transport errors and unexpected output as unknown.
    if code != Some(1) || !stdout.is_empty() || !stderr.is_empty() {
        bail!("Could not confirm that the ref is absent");
    }
    Ok(())
}

// Older Git lacks show-ref --exists. A dangling symbolic ref looks
// absent to show-ref --verify but is visible to symbolic-ref.
pub(crate) fn missing_ref_probes(name: &str) -> [[&str; 4]; 2] {
    [["symbolic-ref", "--quiet", "--no-recurse", name], ["show-ref", "--verify", "--quiet", name]]
}

pub(crate) fn confirm_missing_ref(device: &str, cwd: &str, name: &str) -> Result<()> {
    let d = get(device)?;
    for args in missing_ref_probes(name) {
        let request = json!({"op": "run", "program": "git", "args": args,
            "cwd": cwd, "env_set": [["GIT_NO_LAZY_FETCH", "1"], ["GIT_TERMINAL_PROMPT", "0"]]});
        run_checked(&d, &request, Duration::from_secs(120), OutputCheck::MissingRef)?;
    }
    Ok(())
}

fn run_checked(d: &DeviceConfig, request: &Value, timeout: Duration, check: OutputCheck) -> Result<Vec<u8>> {
    let plan = node_plan(d, request, &[]);
    let mut c = std::process::Command::new(&plan.program);
    c.args(&plan.args).current_dir(&plan.cwd).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = c.spawn().context("could not start ssh")?;
    if let (Some(mut i), Some(p)) = (child.stdin.take(), plan.preamble.as_ref()) {
        i.write_all(p.as_bytes())?;
    }
    let out = child.stdout.take().context("no stdout")?;
    let err = child.stderr.take().context("no stderr")?;
    let reader = std::thread::spawn(move || read_stream(out));
    let ereader = std::thread::spawn(move || read_stream(err));
    let until = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            let err = String::from_utf8_lossy(&finish_stream(ereader)?).into_owned();
            if let Some(m) = tailscale_check(&err) {
                bail!("{m}");
            }
            bail!("{} didn't answer in time", d.name);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = finish_stream(reader)?;
    let stderr = finish_stream(ereader)?;
    let stderr = String::from_utf8_lossy(&stderr);
    if matches!(check, OutputCheck::MissingRef) {
        require_missing_ref(status.code(), &stdout, &stderr)?;
        return Ok(stdout);
    }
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
    checked_output(stdout, &stderr, matches!(check, OutputCheck::RefListing))
}

fn checked_output(stdout: Vec<u8>, stderr: &str, require_quiet: bool) -> Result<Vec<u8>> {
    if require_quiet && !stderr.is_empty() {
        bail!("Cannot establish a complete device ref listing");
    }
    Ok(stdout)
}

/// Run git on the device (in `cwd` there).
pub fn git(device: &str, cwd: &str, args: &[&str]) -> Result<String> {
    git_on(&get(device)?, cwd, args)
}

/// Keep one device configuration throughout an operation, including identity checks.
pub(crate) fn git_on(d: &DeviceConfig, cwd: &str, args: &[&str]) -> Result<String> {
    let mut env = vec![["GIT_TERMINAL_PROMPT", "0"]];
    if args.contains(&"--no-optional-locks") || args.first() == Some(&"for-each-ref") {
        env.push(["GIT_NO_LAZY_FETCH", "1"]);
    }
    let out = run_checked(d, &json!({"op": "run", "program": "git", "args": args, "cwd": cwd, "env_set": env}),
        Duration::from_secs(120), if args.first() == Some(&"for-each-ref") { OutputCheck::RefListing } else { OutputCheck::Normal })?;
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

/// Resolve on the device before issuing a worktree creation request. A retry
/// must use the same object even if the source has moved in the meantime.
pub fn worktree_start(d: &DeviceConfig, project_id: &str, base: &str) -> Result<String> {
    let repo = repo_on(d, project_id)?;
    let _ = git_on(d, &repo, &["fetch", "-q", "origin", base]);
    let resolve = |reference: &str| git_on(d, &repo, &["rev-parse", "--verify", "--end-of-options", &format!("{reference}^{{commit}}")]);
    let sha = resolve(&format!("refs/remotes/origin/{base}")).or_else(|_| resolve(&format!("refs/heads/{base}")))?;
    Ok(sha.trim().to_owned())
}

pub(crate) fn remove_worktree(d: &DeviceConfig, project_id: &str, dir: &str, force: bool) -> Result<()> {
    let repo = repo_on(d, project_id)?;
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(dir);
    git_on(d, &repo, &args).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_absence_is_evidence() {
        assert!(require_missing_ref(Some(1), b"", "").is_ok());
        assert!(require_missing_ref(Some(1), b"", "warning").is_err());
        assert!(require_missing_ref(Some(1), b"unexpected", "").is_err());
        assert!(require_missing_ref(Some(255), b"", "").is_err());
        assert!(require_missing_ref(Some(0), b"", "").is_err());
    }

    #[test]
    fn successful_device_listing_with_warnings_is_incomplete() {
        let output = format!("HEAD {}\n", "1".repeat(40)).into_bytes();
        assert!(checked_output(output.clone(), "warning: ignoring broken ref", true).is_err());
        assert!(checked_output(output.clone(), "", true).is_ok());
        assert!(checked_output(output, "progress", false).is_ok());
    }

    #[test]
    fn partial_device_stream_fails_after_a_complete_record() {
        struct Disconnect;
        impl Read for Disconnect {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::ConnectionReset.into())
            }
        }
        let reader = std::thread::spawn(|| {
            let prefix = format!("refs/heads/main {}\n", "1".repeat(40));
            read_stream(prefix.as_bytes().chain(Disconnect))
        });
        assert!(finish_stream(reader).is_err());
        assert_eq!(read_stream(&b"ok"[..]).unwrap(), b"ok");
    }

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
    fn ssh_never_prompts_and_runs_only_council_node() {
        let d = DeviceConfig { name: "laptop".into(), host: "laptop".into(), ..Default::default() };
        let a: Vec<String> = ssh_args(&d, &[("~/.cache/council/fwd.sock".into(), PathBuf::from("/run/c.sock"))]).into_iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(a.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
        assert!(a.windows(2).any(|w| w == ["-R", "~/.cache/council/fwd.sock:/run/c.sock"]));
        assert_eq!(&a[a.len() - 3..], ["laptop", "council", "node"]);
    }
}
