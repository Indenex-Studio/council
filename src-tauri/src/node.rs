//! `council node`: what another computer's Council runs on this one over SSH, to put work here.
//!
//! The SSH command is always the fixed `council node`; the request comes as one JSON line on stdin,
//! and nothing is ever run through a shell:
//! * `{"op": "hello"}` → this computer's name, home folder and the programs Council can start here;
//! * Worker worktrees are added, prepared and removed against the mapped checkout here.
//! * `{"op": "run_worker", "program": "claude", "checkout": {...}, "args": [...], "cwd": "/…", "env_set": [[k, v]], "env_remove": [k]}`
//!   → becomes that program (exec), so its stdin/stdout/stderr are the SSH session's. Only `claude`,
//!   `codex`, `git` and `gh` can be started, found on this computer's PATH (and ~/.local/bin);
//!   (`systemctl` too, but only to list, start or stop services: the CI runners);
//! * `{"op": "read_file", "path": "~/…"}` → the file's bytes on stdout (a worker's images and videos
//!   for Visuals), only under the home folder and at most 500 MB.
//!
//! `~/` at the start of a path means this computer's home folder.

use crate::projects::workspace::{self, Checkout, DeviceWorktree};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::io::Write;
use std::path::{Path, PathBuf};

const PROGRAMS: &[&str] = &["claude", "codex", "git", "gh", "systemctl"];
const MAX_READ: u64 = 500 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Hello,
    AddWorkerWorktree { target: DeviceWorktree, base: String },
    PrepareWorker { target: DeviceWorktree },
    RemoveWorkerWorktree { target: DeviceWorktree, force: bool },
    #[serde(alias = "run_worker")]
    Run {
        checkout: Option<Box<Checkout>>,
        program: String,
        #[serde(default)]
        args: Vec<String>,
        cwd: Option<String>,
        #[serde(default)]
        env_set: Vec<(String, String)>,
        #[serde(default)]
        env_remove: Vec<String>,
    },
    ReadFile {
        path: String,
    },
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None if p == "~" => home(),
        None => PathBuf::from(p),
    }
}

/// A program Council may start here, from PATH or ~/.local/bin.
pub fn find(name: &str) -> Option<PathBuf> {
    if !PROGRAMS.contains(&name) {
        return None;
    }
    crate::paths::which(name).or_else(|| {
        let p = home().join(".local/bin").join(name);
        p.is_file().then_some(p)
    })
}

pub fn run() -> i32 {
    match serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("council node: {e:#}");
            2
        }
    }
}

fn device_home() -> Result<PathBuf> {
    dirs::home_dir().context("device home unavailable")?.canonicalize().context("resolving device home")
}

fn serve() -> Result<()> {
    // Read exactly the request line, one byte at a time: a buffered read would swallow the start of
    // what follows (the CLI's input) before `run` hands stdin to the program.
    let mut raw = vec![];
    let mut fd0 = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(0) };
    let mut b = [0u8; 1];
    loop {
        match std::io::Read::read(&mut fd0, &mut b) {
            Ok(0) => break,
            Ok(_) if b[0] == b'\n' => break,
            Ok(_) => raw.push(b[0]),
            Err(e) => return Err(e).context("reading the request"),
        }
        if raw.len() > 1 << 20 {
            bail!("request too long");
        }
    }
    std::mem::forget(fd0); // stdin stays open for the program
    let req: Request = serde_json::from_slice(&raw).context("not a request")?;
    match req {
        Request::AddWorkerWorktree { target, base } => {
            let (cwd, repo) = target.paths(&device_home()?)?;
            workspace::check_branch(&base)?;
            workspace::add_from_commit(&repo, &cwd, &target.branch, |root| {
                let _ = workspace::git(root, &["--git-dir=.git", "fetch", "-q", "origin", &base]);
                let remote = format!("origin/{base}");
                Ok(if workspace::git(root, &["rev-parse", "-q", "--verify", &remote]).is_ok() { remote } else { base })
            })
        }
        Request::PrepareWorker { target } => {
            let home = device_home()?;
            let (cwd, repo) = target.paths(&home)?;
            let checkout = workspace::inspect(&cwd, &repo, &target.branch)?;
            println!("{}", serde_json::json!({"home":home, "checkout":checkout}));
            Ok(())
        }
        Request::RemoveWorkerWorktree { target, force } => {
            let (cwd, repo) = target.paths(&device_home()?)?;
            workspace::remove_worktree(&repo, &cwd, &target.branch, force)
        }
        Request::Hello => {
            let progs: serde_json::Map<String, serde_json::Value> = PROGRAMS.iter().map(|p| (p.to_string(), serde_json::json!(find(p).map(|x| x.to_string_lossy().into_owned())))).collect();
            let name = std::fs::read_to_string("/etc/hostname").map(|h| h.trim().to_string()).unwrap_or_default();
            println!("{}", serde_json::json!({"ok": true, "version": env!("CARGO_PKG_VERSION"), "host": name, "home": home(), "programs": progs, "council": std::env::current_exe().ok()}));
            Ok(())
        }
        Request::ReadFile { path } => {
            let p = expand(&path);
            let real = p.canonicalize().with_context(|| format!("{} not found", p.display()))?;
            if !real.starts_with(home()) {
                bail!("only files under the home folder can be read");
            }
            let meta = std::fs::metadata(&real)?;
            if !meta.is_file() || meta.len() > MAX_READ {
                bail!("not a file, or larger than 500 MB");
            }
            let mut f = std::fs::File::open(&real)?;
            let mut out = std::io::stdout().lock();
            std::io::copy(&mut f, &mut out)?;
            out.flush()?;
            Ok(())
        }
        Request::Run { program, args, cwd, checkout, env_set, env_remove } => {
            let exe = find(&program).with_context(|| format!("`{program}` isn't installed on this computer (or isn't one Council may start)"))?;
            // systemctl only lists, starts and stops services (the CI runners).
            if program == "systemctl" {
                let rest: &[String] = if args.first().map(String::as_str) == Some("--user") { &args[1..] } else { &args[..] };
                let ok = match rest.first().map(String::as_str) {
                    Some("list-units") => rest[1..].iter().all(|a| ["--type=service", "--all", "--no-legend", "--plain", "--no-pager", "--full"].contains(&a.as_str()) || crate::runners::valid_pattern(a)),
                    Some("start") | Some("stop") => rest.len() > 1 && rest[1..].iter().all(|a| a == "--no-block" || crate::runners::valid_unit(a)),
                    _ => false,
                };
                if !ok {
                    bail!("systemctl may only list, start or stop services here");
                }
            }
            let mut c = std::process::Command::new(exe);
            // Council's git paths may start with ~/ (this computer's home, which the other one doesn't know).
            if program == "git" {
                c.env("GIT_OPTIONAL_LOCKS", "0"); // as in projects::git: checks never block a worker's commit
                c.args(args.iter().map(|a| if a.starts_with("~/") { expand(a).into_os_string() } else { a.into() }));
            } else {
                c.args(&args);
            }
            // A missing worktree must never be recreated by a probe or a resume.
            let _pin;
            if matches!(program.as_str(), "claude" | "codex") {
                let checkout = checkout.context("worker launch requires a verified checkout")?;
                let cwd = cwd.context("worker launch requires a working directory")?;
                _pin = checkout.pin_for_exec(Path::new(&cwd))?;
                checkout.recheck()?;
                c.current_dir(&_pin.1);
            } else if let Some(d) = cwd {
                let home = device_home()?;
                let dir = if d == "~" { home } else { workspace::target_path(&d, &home)? };
                workspace::check_dir(&dir)?;
                c.current_dir(dir);
            }
            for k in &env_remove {
                c.env_remove(k);
            }
            for (k, v) in &env_set {
                // `~/` in values too (e.g. a socket path), so the other computer needn't know our home.
                c.env(k, expand(v));
            }
            use std::os::unix::process::CommandExt;
            // Become the program: its stdio is the SSH session's.
            let e = c.exec();
            Err(e).context("starting the program")
        }
    }
}

/// For tests and `hello` callers: does this look like a path under the home folder?
pub fn under_home(p: &Path) -> bool {
    p.starts_with(home())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_limited() {
        assert!(find("sh").is_none());
        assert!(find("rm").is_none());
        assert!(find("../claude").is_none());
        assert_eq!(expand("~/x").strip_prefix(home()).unwrap(), Path::new("x"));
        assert_eq!(expand("/abs"), PathBuf::from("/abs"));
    }
}
