//! Git: branch names, one worktree per worker, and the Changes view. Every call is `git` with an
//! argument list; nothing goes through a shell.

use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    // A worker's folder on another computer ("@laptop:~/…"): run git there.
    if let Some((device, path)) = dir.to_str().and_then(crate::devices::split) {
        return crate::devices::git(device, path, args);
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .context("could not run git")?;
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
    // Abbreviated revisions change spelling when a tag shares the branch name.
    let head = git(repo, &["symbolic-ref", "--quiet", "HEAD"]).context("Check out a local branch first")?;
    let branch = head.trim_end_matches(['\r', '\n']).strip_prefix("refs/heads/")
        .filter(|name| !name.is_empty()).context("HEAD does not point to a local branch")?;
    Ok(branch.to_owned())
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

/// Resolve exactly one branch, never a tag, pseudoref or other revision that
/// happens to have the same short name. Pin its commit through worktree creation.
pub(super) fn branch_commit(repo: &Path, base: &str) -> Result<String> {
    let reference = match base.strip_prefix("refs/remotes/origin/") {
        Some(name) => {
            super::workspace::check_branch(name)?;
            base.to_owned()
        }
        None => {
            super::workspace::check_branch(base)?;
            format!("refs/heads/{base}")
        }
    };
    let oid = super::workspace::git(repo, &["show-ref", "--verify", "--hash", &reference])
        .with_context(|| format!("Base branch {base:?} doesn't exist in that repository"))?;
    Ok(oid.trim().to_owned())
}

/// `git worktree add <dir> -b <branch> <base>`. Never reuses another worker's branch.
pub fn add_worktree(repo: &Path, dir: &Path, branch: &str, base: &str) -> Result<()> {
    super::workspace::add_from_commit(repo, dir, branch, |root| branch_commit(root, base)).map(|_| ())
}

/// Whether the worktree has uncommitted or untracked changes.
pub fn is_dirty(wt: &Path) -> Result<bool> {
    Ok(!git(wt, &["status", "--porcelain"])?.trim().is_empty())
}

/// Where a worker's commits stand, from local refs only (no fetch, no network).
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Delivery {
    /// Uncommitted or untracked changes in the worktree.
    pub uncommitted: bool,
    /// Commits on the branch that aren't on GitHub: ahead of `origin/<branch>` when it has been pushed,
    /// else ahead of the base.
    pub unpushed: i64,
    /// The branch exists on the remote (as far as this checkout knows).
    pub pushed: bool,
    /// Commits on the branch beyond the base.
    pub commits: i64,
}

/// Resolve exact branch names to object IDs before passing them to revision
/// commands. Even a fully spelled revision can match a tag in another namespace.
/// Use the device-aware Git transport for both delivery and Changes.
fn comparison_base(wt: &Path, base: &str) -> Result<String> {
    let local = format!("refs/heads/{base}");
    let remote = format!("refs/remotes/origin/{base}");
    let project = super::workspace::project_ref(base);
    let starts = "refs/worktree/council/start";
    let refs = git(wt, &["for-each-ref", "--format=%(refname)%09%(objectname)", "--", &local, &remote, &project, starts])?;
    let oid = |name: &str| refs.lines().filter_map(|line| line.split_once('\t'))
        .find(|(r, _)| *r == name).map(|(_, id)| id.to_owned());
    // The verified project snapshot is independent of a continuation's source.
    // Older ordinary origin starts pinned just the source under the base name.
    if let Some(pin) = oid(&project).or_else(|| oid(&super::workspace::start_ref(base))) {
        return Ok(pin);
    }
    if wt.to_str().and_then(crate::devices::split).is_some()
        || refs.lines().any(|line| line.starts_with("refs/worktree/council/start/")) {
        bail!("No verified project base for this older worker. Check its branch against {base} manually.");
    }
    // A remote-tracking ref can still contain the worker after an upstream
    // rewrite. Never subtract it in addition to the authoritative local branch.
    if let Some(id) = oid(&local) {
        return Ok(id);
    }
    if let Some(id) = oid(&remote) {
        // Legacy tracking-only comparisons must not report a clean worker on
        // the strength of an unverified cache containing HEAD.
        if git(wt, &["merge-base", "HEAD", &id])?.trim() != git(wt, &["rev-parse", "HEAD"])?.trim() {
            return Ok(id);
        }
    }
    bail!("No unambiguous project base for {base:?}")
}

pub fn delivery(wt: &Path, branch: &str, base: &str) -> Result<Delivery> {
    let count = |oid: &str| -> Result<i64> {
        git(wt, &["rev-list", "--count", &format!("{oid}..HEAD"), "--"])?.trim().parse().context("Invalid commit count")
    };
    let commits = count(&comparison_base(wt, base)?)?;
    let remote = format!("refs/remotes/origin/{branch}");
    let (pushed, unpushed) = match git(wt, &["show-ref", "--verify", "--hash", &remote]) {
        Ok(oid) => (true, count(oid.trim())?),
        Err(_) => (false, commits),
    };
    Ok(Delivery { uncommitted: is_dirty(wt)?, unpushed, pushed, commits })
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
    super::workspace::remove_worktree(repo, wt, force)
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
    let base_oid = comparison_base(wt, base)?;
    let mb = git(wt, &["merge-base", &base_oid, "HEAD"])?.trim().to_string();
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
    fn worktrees_require_exact_branches_even_when_a_revision_resolves() {
        let t = temp_repo();
        let repo = t.path();
        git(repo, &["fetch", "-q", ".", "main"]).unwrap();
        git(repo, &["tag", "tag-only"]).unwrap();
        let wt = repo.join("wts/new");
        for base in ["FETCH_HEAD", "tag-only"] {
            assert!(git(repo, &["rev-parse", "--verify", base]).is_ok());
            assert!(add_worktree(repo, &wt, "worker", base).is_err());
            assert!(!wt.parent().unwrap().exists());
            assert!(git(repo, &["show-ref", "--verify", "refs/heads/worker"]).is_err());
        }
        git(repo, &["tag", "main"]).unwrap();
        git(repo, &["commit", "-q", "--allow-empty", "-m", "branch advances"]).unwrap();
        add_worktree(repo, &wt, "worker", "main").unwrap();
        assert_eq!(git(&wt, &["rev-parse", "HEAD"]).unwrap(), git(repo, &["rev-parse", "refs/heads/main"]).unwrap());
        assert_ne!(git(&wt, &["rev-parse", "HEAD"]).unwrap(), git(repo, &["rev-parse", "refs/tags/main"]).unwrap());
        git(repo, &["update-ref", "refs/remotes/origin/topic", "refs/tags/main"]).unwrap();
        let continued = repo.join("wts/continued");
        add_worktree(repo, &continued, "continued", "refs/remotes/origin/topic").unwrap();
        assert_eq!(git(&continued, &["rev-parse", "HEAD"]).unwrap(), git(repo, &["rev-parse", "refs/tags/main"]).unwrap());
    }

    #[test]
    fn comparisons_require_exact_local_or_tracking_branches() {
        let t = temp_repo();
        let repo = t.path();
        for tag in ["topic", "origin/topic", "refs/heads/topic", "refs/remotes/origin/topic", "refs/remotes/origin/worker"] {
            git(repo, &["tag", tag]).unwrap();
        }
        git(repo, &["branch", "topic/child"]).unwrap();
        assert!(delivery(repo, "worker", "topic").is_err());
        assert!(changes(repo, "topic").is_err());

        std::fs::write(repo.join("base.txt"), "upstream").unwrap();
        git(repo, &["add", "base.txt"]).unwrap();
        git(repo, &["commit", "-qm", "base"]).unwrap();
        git(repo, &["update-ref", "refs/remotes/origin/topic", "HEAD"]).unwrap();
        git(repo, &["switch", "-qc", "worker"]).unwrap();
        std::fs::write(repo.join("worker.txt"), "work").unwrap();
        git(repo, &["add", "worker.txt"]).unwrap();
        git(repo, &["commit", "-qm", "work"]).unwrap();
        let d = delivery(repo, "worker", "topic").unwrap();
        assert_eq!((d.commits, d.unpushed, d.pushed), (1, 1, false));
        let files = changes(repo, "topic").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "worker.txt");
    }

    #[test]
    fn stale_tracking_after_rewrite_cannot_hide_local_work() -> Result<()> {
        let t = temp_repo();
        let repo = t.path();
        let wt = repo.join("wts/worker");
        add_worktree(repo, &wt, "worker", "main")?;
        std::fs::write(wt.join("worker.txt"), "worker")?;
        git(&wt, &["add", "worker.txt"])?;
        git(&wt, &["commit", "-qm", "worker"])?;
        git(&wt, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
        // Main now diverges from the old upstream history retained in the cache.
        git(repo, &["commit", "--allow-empty", "-qm", "rewritten main"])?;
        assert_eq!(delivery(&wt, "worker", "main")?.commits, 1);
        let files = changes(&wt, "main")?;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "worker.txt");
        git(repo, &["branch", "-m", "main", "renamed"])?;
        assert!(delivery(&wt, "worker", "main").is_err());
        assert!(changes(&wt, "main").is_err());
        Ok(())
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
