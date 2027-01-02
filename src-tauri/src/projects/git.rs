//! Git: branch names, one worktree per worker, and the Changes view. Every call is `git` with an
//! argument list; nothing goes through a shell.

use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// How long a git command that talks to another computer may take. A server that accepts the
/// connection and never answers would otherwise hold its caller forever, and callers include the
/// heartbeat and the queue, which every project waits for.
pub(crate) const NETWORK_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Whether these arguments (after any `-c key=value`) name a command that uses the network.
fn uses_network(args: &[&str]) -> bool {
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match *a {
            "-c" => {
                args.next();
            }
            a if a.starts_with('-') => {}
            a => return matches!(a, "fetch" | "push" | "clone" | "pull" | "ls-remote"),
        }
    }
    false
}

/// `command.output()`, ended after [`NETWORK_LIMIT`] when `args` use the network.
pub(super) fn output(command: &mut Command, args: &[&str]) -> std::io::Result<Output> {
    if uses_network(args) { output_within(command, NETWORK_LIMIT) } else { command.output() }
}

fn output_within(command: &mut Command, limit: Duration) -> std::io::Result<Output> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    // Its own process group: git leaves the connection to a helper, which must end with it.
    let mut child = command.process_group(0).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = vec![];
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut out);
            }
            out
        })
    };
    let stdout = read(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = read(child.stderr.take().map(|p| Box::new(p) as _));
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            // SAFETY: a plain signal to the group created for this child, which isn't reaped yet.
            unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("git timed out after {} seconds", limit.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Output { status, stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() })
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    // A worker's folder on another computer ("@laptop:~/…"): run git there.
    if let Some((device, path)) = dir.to_str().and_then(crate::devices::split) {
        return crate::devices::git(device, path, args);
    }
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Council's background status checks must not take index.lock: a worker's own
        // `git add` or commit at that moment would fail.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    let out = output(&mut command, args).context("could not run git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The top level of the repo at `p`, or an error if it isn't one.
pub fn repo_root(p: &Path) -> Result<PathBuf> {
    if !p.is_absolute() || !p.is_dir() {
        bail!("{} is not an existing folder", p.display());
    }
    let top = git(p, &["rev-parse", "--show-toplevel"]).with_context(|| format!("{} is not a git repository", p.display()))?;
    Ok(PathBuf::from(top.trim()))
}

pub fn current_branch(repo: &Path) -> Result<String> {
    Ok(git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_string())
}

/// Lowercase ASCII words joined by `-`, at most 40 characters.
pub fn slug(title: &str) -> String {
    let mut s = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let mut s: String = s.trim_matches('-').chars().take(40).collect();
    while s.ends_with('-') {
        s.pop();
    }
    if s.is_empty() {
        "task".into()
    } else {
        s
    }
}

/// `claude/{ticket}-{slug}` with ticket `<short>-<issue>` for issue work, else `<short>-t<thread number>`.
pub fn branch_name(pattern: &str, short: &str, number: i64, issue: Option<i64>, title: &str) -> String {
    let ticket = match issue {
        Some(n) => format!("{short}-{n}"),
        None => format!("{short}-t{number}"),
    };
    pattern.replace("{ticket}", &ticket).replace("{slug}", &slug(title))
}

pub fn valid_branch(repo: &Path, name: &str) -> Result<()> {
    git(repo, &["check-ref-format", "--branch", name]).map(|_| ()).with_context(|| format!("{name:?} is not a valid branch name"))
}

/// `git worktree add <dir> -b <branch> <base>`. Never reuses another worker's branch.
pub fn add_worktree(repo: &Path, dir: &Path, branch: &str, base: &str) -> Result<()> {
    super::workspace::add_local_from_commit(repo, dir, branch, |_| Ok(base.to_owned()))
}

/// Whether the worktree has uncommitted or untracked changes.
pub fn is_dirty(wt: &Path) -> Result<bool> {
    Ok(!git(wt, &["status", "--porcelain"])?.trim().is_empty())
}

/// Untracked files that agent tooling and Council put in a worktree (agent instructions, Codex and
/// skill folders, Council's scratch). They are not the worker's work: alone they don't make a worker
/// "have uncommitted changes". The same files tracked by the repository still count.
pub const MANAGED_UNTRACKED: &[&str] = &["AGENTS.md", ".codex/", ".agents/", ".council-tmp/"];

pub(super) fn managed(path: &str) -> bool {
    MANAGED_UNTRACKED.iter().any(|m| match m.strip_suffix('/') {
        Some(dir) => path == dir || path.starts_with(m),
        None => path == *m,
    })
}

/// Whether the worktree has uncommitted work: like `is_dirty`, but untracked files in
/// `MANAGED_UNTRACKED` don't count.
pub fn has_uncommitted_work(wt: &Path) -> Result<bool> {
    let out = git(wt, &["status", "--porcelain=v1", "-z", "--untracked-files=normal"])?;
    Ok(out.split('\0').filter(|e| !e.is_empty()).any(|e| match e.strip_prefix("?? ") {
        Some(path) => !managed(path),
        // A rename's second NUL-separated field is its source path: tracked, so it counts too.
        None => true,
    }))
}

/// Where a worker's commits stand, from local refs only (no fetch, no network).
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Delivery {
    /// Uncommitted or untracked changes in the worktree, other than tooling files (`MANAGED_UNTRACKED`).
    pub uncommitted: bool,
    /// Commits on the branch that aren't on GitHub: ahead of `origin/<branch>` when it has been pushed,
    /// else ahead of the base.
    pub unpushed: i64,
    /// The branch exists on the remote (as far as this checkout knows).
    pub pushed: bool,
    /// Commits on the branch beyond the base.
    pub commits: i64,
}

pub fn delivery(wt: &Path, branch: &str, base: &str) -> Result<Delivery> {
    let uncommitted = has_uncommitted_work(wt)?;
    let count = |range: &str| -> Result<i64> {
        git(wt, &["rev-list", "--count", range])?.trim().parse().context("Invalid Git commit count")
    };
    let remote = format!("refs/remotes/origin/{branch}");
    let pushed = git(wt, &["rev-parse", "--verify", "-q", &remote]).is_ok();
    let base_ref = [base.to_string(), format!("origin/{base}")].into_iter().find(|b| git(wt, &["rev-parse", "--verify", "-q", b]).is_ok()).unwrap_or_else(|| base.to_string());
    let commits = count(&format!("{base_ref}..HEAD"))?;
    let unpushed = if pushed { count(&format!("{remote}..HEAD"))? } else { commits };
    Ok(Delivery { uncommitted, unpushed, pushed, commits })
}

impl Delivery {
    /// A short phrase for notes and lists, or None when everything is on GitHub (or there's nothing).
    pub fn summary(&self) -> Option<String> {
        let mut parts = vec![];
        if self.uncommitted {
            parts.push("uncommitted changes".to_string());
        }
        if self.unpushed > 0 {
            let s = if self.unpushed == 1 { "" } else { "s" };
            parts.push(if self.pushed { format!("{} commit{s} not pushed", self.unpushed) } else { format!("{} commit{s}, branch never pushed", self.unpushed) });
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// Remove a worktree folder (never the branch). Refuses a dirty worktree unless `force`.
pub fn remove_worktree(repo: &Path, wt: &Path, force: bool) -> Result<()> {
    if !force && wt.exists() && is_dirty(wt)? {
        bail!("The worktree has uncommitted changes");
    }
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    let p = wt.to_string_lossy().into_owned();
    args.push(&p);
    git(repo, &args)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileChange {
    pub path: String,
    /// added | modified | deleted | renamed | untracked
    pub status: String,
    pub added: i64,
    pub removed: i64,
    pub patch: String,
}

const MAX_PATCH: usize = 200_000;

/// Everything this worker changed since it branched off `base`: commits plus uncommitted and untracked
/// files, by file.
pub fn changes(wt: &Path, base: &str) -> Result<Vec<FileChange>> {
    let mb = git(wt, &["merge-base", base, "HEAD"])?.trim().to_string();
    let mut out = vec![];
    let numstat = git(wt, &["diff", "--numstat", "-M", &mb])?;
    let names = git(wt, &["diff", "--name-status", "-M", &mb])?;
    for (ns, st) in numstat.lines().zip(names.lines()) {
        let mut n = ns.split('\t');
        let added = n.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let removed = n.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let mut s = st.split('\t');
        let code = s.next().unwrap_or("M");
        let path = s.last().unwrap_or("").to_string();
        let status = match code.chars().next() {
            Some('A') => "added",
            Some('D') => "deleted",
            Some('R') => "renamed",
            _ => "modified",
        };
        let mut patch = git(wt, &["diff", "--no-color", "-M", &mb, "--", &path]).unwrap_or_default();
        patch.truncate(MAX_PATCH);
        out.push(FileChange { path, status: status.into(), added, removed, patch });
    }
    for path in git(wt, &["ls-files", "--others", "--exclude-standard"])?.lines() {
        let full = wt.join(path);
        let text = std::fs::read(&full).map(|b| String::from_utf8_lossy(&b[..b.len().min(MAX_PATCH)]).into_owned()).unwrap_or_default();
        let lines = text.lines().count() as i64;
        let patch = format!("new file {path}\n") + &text.lines().map(|l| format!("+{l}\n")).collect::<String>();
        out.push(FileChange { path: path.to_string(), status: "untracked".into(), added: lines, removed: 0, patch });
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp_repo() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        git(r, &["init", "-q", "-b", "main"]).unwrap();
        git(r, &["config", "user.email", "t@example.com"]).unwrap();
        git(r, &["config", "user.name", "t"]).unwrap();
        std::fs::write(r.join("a.txt"), "one\ntwo\n").unwrap();
        git(r, &["add", "."]).unwrap();
        git(r, &["commit", "-qm", "init"]).unwrap();
        t
    }

    #[test]
    fn a_server_that_never_answers_is_given_up() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("git://{}/repo", server.local_addr().unwrap());
        let args = ["-c", "a.b=c", "ls-remote", &url];
        assert!(uses_network(&args) && !uses_network(&["status", "fetch"]));
        let started = Instant::now();
        let e = output_within(Command::new("git").args(args).stdin(Stdio::null()), Duration::from_secs(1)).unwrap_err();
        assert!(e.to_string().contains("timed out"), "{e}");
        assert!(started.elapsed() < Duration::from_secs(20));
        let ok = output_within(Command::new("git").arg("--version"), Duration::from_secs(20)).unwrap();
        assert!(ok.status.success() && ok.stdout.starts_with(b"git version"));
    }

    #[test]
    fn status_checks_never_write_the_index() {
        let t = temp_repo();
        // Same content, new time: a plain `git status` locks and rewrites the index to note it.
        let file = std::fs::File::options().append(true).open(t.path().join("a.txt")).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
        let index = t.path().join(".git/index");
        let before = std::fs::read(&index).unwrap();
        assert!(!is_dirty(t.path()).unwrap());
        assert_eq!(std::fs::read(&index).unwrap(), before);
    }

    #[test]
    fn delivery_states() {
        let t = temp_repo();
        let repo = t.path();
        // A bare "GitHub" to push to.
        let remote = t.path().join("remote.git");
        git(repo, &["init", "-q", "--bare", remote.to_str().unwrap()]).unwrap();
        git(repo, &["remote", "add", "origin", remote.to_str().unwrap()]).unwrap();
        let wt = t.path().join("wts/w");
        add_worktree(repo, &wt, "claude/hw-t1-w", "main").unwrap();
        assert_eq!(delivery(&wt, "claude/hw-t1-w", "main").unwrap(), Delivery::default());
        assert_eq!(Delivery::default().summary(), None);
        // Agent tooling files alone aren't uncommitted work.
        std::fs::write(wt.join("AGENTS.md"), "rules\n").unwrap();
        for dir in [".codex", ".agents/skills/x", ".council-tmp"] {
            std::fs::create_dir_all(wt.join(dir)).unwrap();
            std::fs::write(wt.join(dir).join("f"), "x\n").unwrap();
        }
        assert!(is_dirty(&wt).unwrap(), "still dirty to git");
        assert!(!has_uncommitted_work(&wt).unwrap());
        assert_eq!(delivery(&wt, "claude/hw-t1-w", "main").unwrap(), Delivery::default());
        // Look-alikes are work.
        std::fs::write(wt.join(".codex-notes"), "mine\n").unwrap();
        assert!(has_uncommitted_work(&wt).unwrap());
        std::fs::remove_file(wt.join(".codex-notes")).unwrap();
        std::fs::create_dir_all(wt.join("docs")).unwrap();
        std::fs::write(wt.join("docs/AGENTS.md"), "nested\n").unwrap();
        assert!(has_uncommitted_work(&wt).unwrap(), "only the root AGENTS.md is tooling");
        std::fs::remove_dir_all(wt.join("docs")).unwrap();
        // A tracked AGENTS.md the worker changed is work.
        git(&wt, &["add", "-f", "AGENTS.md"]).unwrap();
        git(&wt, &["commit", "-qm", "agents"]).unwrap();
        assert!(!has_uncommitted_work(&wt).unwrap());
        std::fs::write(wt.join("AGENTS.md"), "changed\n").unwrap();
        assert!(has_uncommitted_work(&wt).unwrap());
        git(&wt, &["reset", "-q", "--hard", "main"]).unwrap();
        assert_eq!(delivery(&wt, "claude/hw-t1-w", "main").unwrap(), Delivery::default());
        std::fs::write(wt.join("b.txt"), "b\n").unwrap();
        let d = delivery(&wt, "claude/hw-t1-w", "main").unwrap();
        assert!(d.uncommitted);
        git(&wt, &["add", "."]).unwrap();
        git(&wt, &["commit", "-qm", "b"]).unwrap();
        let d = delivery(&wt, "claude/hw-t1-w", "main").unwrap();
        assert_eq!((d.uncommitted, d.unpushed, d.pushed, d.commits), (false, 1, false, 1));
        assert_eq!(d.summary().unwrap(), "1 commit, branch never pushed");
        git(&wt, &["push", "-q", "origin", "claude/hw-t1-w"]).unwrap();
        let d = delivery(&wt, "claude/hw-t1-w", "main").unwrap();
        assert_eq!((d.unpushed, d.pushed), (0, true));
        assert_eq!(d.summary(), None);
        std::fs::write(wt.join("c.txt"), "c\n").unwrap();
        git(&wt, &["add", "."]).unwrap();
        git(&wt, &["commit", "-qm", "c"]).unwrap();
        assert_eq!(delivery(&wt, "claude/hw-t1-w", "main").unwrap().summary().unwrap(), "1 commit not pushed");
    }

    #[test]
    fn naming() {
        assert_eq!(slug("Fix the LOGIN bug!!  (again)"), "fix-the-login-bug-again");
        assert_eq!(slug("   "), "task");
        assert_eq!(slug(&"word ".repeat(30)).len() <= 40, true);
        assert_eq!(branch_name("claude/{ticket}-{slug}", "hw", 3, None, "Fix login"), "claude/hw-t3-fix-login");
        assert_eq!(branch_name("codex/{ticket}-{slug}", "hw", 3, Some(5777), "Fix login"), "codex/hw-5777-fix-login");
    }

    #[test]
    fn worktree_lifecycle_and_changes() {
        let t = temp_repo();
        let repo = t.path();
        assert_eq!(repo_root(repo).unwrap().canonicalize().unwrap(), repo.canonicalize().unwrap());
        assert_eq!(current_branch(repo).unwrap(), "main");
        let wt = t.path().join("wts/claude/hw-t1-x");
        add_worktree(repo, &wt, "claude/hw-t1-x", "main").unwrap();
        assert!(add_worktree(repo, &t.path().join("wts/other"), "claude/hw-t1-x", "main").is_err(), "branch taken");
        assert!(add_worktree(repo, &t.path().join("wts/bad"), "bad..name", "main").is_err());

        std::fs::write(wt.join("a.txt"), "one\nTWO\n").unwrap();
        git(&wt, &["commit", "-qam", "change"]).unwrap();
        std::fs::write(wt.join("new.txt"), "fresh\n").unwrap();
        let ch = changes(&wt, "main").unwrap();
        let a = ch.iter().find(|c| c.path == "a.txt").unwrap();
        assert_eq!((a.status.as_str(), a.added, a.removed), ("modified", 1, 1));
        assert!(a.patch.contains("+TWO"));
        let n = ch.iter().find(|c| c.path == "new.txt").unwrap();
        assert_eq!(n.status, "untracked");

        assert!(is_dirty(&wt).unwrap());
        assert!(remove_worktree(repo, &wt, false).is_err(), "dirty worktree is kept");
        remove_worktree(repo, &wt, true).unwrap();
        assert!(!wt.exists());
        // The branch is never deleted.
        assert!(git(repo, &["rev-parse", "--verify", "refs/heads/claude/hw-t1-x"]).is_ok());
    }

    #[test]
    fn not_a_repo() {
        let t = tempfile::tempdir().unwrap();
        assert!(repo_root(t.path()).is_err());
        assert!(repo_root(Path::new("relative")).is_err());
    }
}
