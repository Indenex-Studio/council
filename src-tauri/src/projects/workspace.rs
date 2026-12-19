//! Runs on the machine that owns the checkout. Never interpret a device path on the controller.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Workspace {
    pub checkout: Checkout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Checkout {
    pub cwd: PathBuf,
    pub common: PathBuf,
    pub own: PathBuf,
    pub branch: String,
    pub repo: PathBuf,
    // Detect a replacement even if Git reports the same paths and branch name.
    pub directories: [(u64, u64); 3],
}

pub(crate) fn check_path(raw: &str) -> Result<()> {
    let raw = raw.trim_end_matches('/');
    let rest = raw.strip_prefix("~/").or_else(|| raw.strip_prefix('/')).context("expected an absolute path or ~/ on the device")?;
    ensure!(!raw.chars().any(char::is_control) && rest.split('/').all(|s| {
        !matches!(s, "" | "." | ".." | "~") && !(s.starts_with('@') && s.contains(':'))
    }), "malformed device path");
    Ok(())
}

pub(crate) fn target_path(raw: &str, home: &Path) -> Result<PathBuf> {
    let raw = raw.trim_end_matches('/');
    check_path(raw)?;
    let path = if raw.starts_with('/') { PathBuf::from(raw) } else { home.join(&raw[2..]) };
    ensure!(path.is_absolute(), "missing absolute device home");
    Ok(path)
}

fn identity(path: &Path) -> Result<(u64, u64)> {
    let m = path.symlink_metadata()?;
    ensure!(m.is_dir(), "expected directory at {}", path.display());
    Ok((m.dev(), m.ino()))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LocalWorkspace {
    Checkout(Box<Workspace>),
    Folder { cwd: PathBuf, id: (u64, u64) },
}

impl LocalWorkspace {
    pub(super) fn folder(cwd: &Path) -> Result<Self> {
        let id = identity(cwd)?;
        Ok(Self::Folder { cwd: cwd.to_owned(), id })
    }

    pub(crate) fn pin_for_exec(&self, cwd: &Path) -> Result<PinnedWorker> {
        match self {
            Self::Checkout(ws) => ws.pin_for_exec(cwd),
            Self::Folder { cwd: expected, id } => {
                ensure!(cwd == expected, "worker launch directory mismatch");
                pin_worker(cwd, *id)
            }
        }
    }
}

pub(crate) const BWRAP: &str = "/usr/bin/bwrap";
pub(crate) const PRIVATE_TMP: &str = "/var/tmp";

pub(crate) struct PinnedWorker {
    dir: File,
    cwd: PathBuf,
}

impl PinnedWorker {
    /// Each attempt gets a new private tmpfs. Descendants keep the mount even after
    /// closing inherited descriptors. The kernel releases it with the namespace, so
    /// idle/exit never needs to walk a possibly replaced or bind-mounted directory.
    pub(crate) fn command(&self, bwrap: &Path, program: &Path) -> std::io::Result<std::process::Command> {
        if !bwrap.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "worker scratch isolation requires Bubblewrap with --bind-fd on this computer"));
        }
        let alias = Path::new(PRIVATE_TMP);
        if !alias.is_dir() || alias.canonicalize()? != alias || self.cwd.starts_with(alias) || program.starts_with(alias) {
            return Err(std::io::Error::other("worker requires a separate /var/tmp mount point"));
        }
        let dir = self.dir.as_raw_fd();
        let mut cmd = std::process::Command::new(bwrap);
        // Preserve existing filesystem access. The CLI's own sandbox and permission
        // profile still apply inside this namespace. The cwd fd is consumed by bwrap.
        cmd.args(["--die-with-parent", "--dev-bind", "/", "/"])
            .arg("--bind-fd").arg(dir.to_string()).arg(&self.cwd)
            .args(["--perms", "0700", "--tmpfs", PRIVATE_TMP])
            .arg("--chdir").arg(&self.cwd);
        for key in ["TMPDIR", "TMP", "TEMP"] {
            cmd.args(["--setenv", key, PRIVATE_TMP]);
        }
        cmd.arg("--").arg(program);
        // SAFETY: only async-signal-safe fcntl calls run between fork and exec. Do not
        // clear CLOEXEC in Council itself, where concurrent spawns would inherit the fd.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(dir, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(cmd)
    }
}

/// Exercise the real cwd descriptor, tmpfs, environment and namespace policy on
/// this host. The probe file lives only until the command's namespace exits.
pub(crate) fn check_isolation(home: &Path) -> Result<()> {
    probe_isolation(home, Path::new(BWRAP))
}

fn probe_isolation(home: &Path, bwrap: &Path) -> Result<()> {
    let cwd = home.canonicalize().context("Cannot resolve the worker home directory")?;
    let worker = pin_worker(&cwd, identity(&cwd)?)?;
    let mut cmd = worker.command(bwrap, Path::new("/usr/bin/mktemp"))?;
    let output = cmd.args(["--tmpdir", "council-probe.XXXXXXXXXX"])
        .stdin(std::process::Stdio::null()).output().context("Cannot start the Bubblewrap isolation check")?;
    ensure!(output.status.success() && output.stdout.starts_with(b"/var/tmp/council-probe."),
        "Worker isolation failed. Check /usr/bin/bwrap for --bind-fd, --perms and --tmpfs support, namespace availability and /usr/bin/mktemp on this computer.");
    Ok(())
}

fn pin_worker(cwd: &Path, id: (u64, u64)) -> Result<PinnedWorker> {
    let (dir, _) = pinned(cwd)?;
    let m = dir.metadata()?;
    ensure!((m.dev(), m.ino()) == id, "worker folder was replaced");
    Ok(PinnedWorker { dir, cwd: cwd.to_owned() })
}

impl Workspace {
    /// Called on the execution host, after all arguments and environment are ready. Keep the
    /// descriptor alive until exec so a rename cannot redirect the final chdir.
    pub(crate) fn pin_for_exec(&self, cwd: &Path) -> Result<PinnedWorker> {
        let expected = &self.checkout;
        ensure!(cwd == expected.cwd, "worker launch directory mismatch");
        ensure!(identity(cwd)? == expected.directories[0], "worker folder was replaced");
        let current = inspect(cwd, &expected.repo, &expected.branch)?;
        ensure!(&current == expected, "worker workspace changed since preparation");
        pin_worker(cwd, expected.directories[0])
    }
}

impl Checkout {
    pub fn validate(&self, branch: &str) -> Result<()> {
        for path in [&self.cwd, &self.common, &self.own, &self.repo] {
            ensure!(path.is_absolute(), "relative worker path");
            check_path(path.to_str().context("invalid worker path")?)?;
        }
        ensure!(self.branch == branch && !branch.is_empty(), "worker is on the wrong branch (expected {branch})");
        ensure!(self.own.parent() == Some(self.common.join("worktrees").as_path()), "unexpected worktree metadata");
        Ok(())
    }
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git").current_dir(dir).args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE").stdin(std::process::Stdio::null()).output()?;
    ensure!(out.status.success(), "checking {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr).trim());
    Ok(String::from_utf8(out.stdout)?.trim_end_matches('\n').to_owned())
}

fn metadata_at(dir: &Path, expected: &Path) -> Result<(PathBuf, PathBuf)> {
    let output = git(dir, &["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir", "--git-dir"])?;
    let lines: Vec<_> = output.lines().map(PathBuf::from).collect();
    ensure!(lines.len() == 3 && lines[0] == expected && lines.iter().all(|p| p.is_absolute() && p.is_dir() && p.canonicalize().as_ref().ok() == Some(p)), "invalid Git root or metadata at {}", expected.display());
    Ok((lines[1].clone(), lines[2].clone()))
}

/// Git normally discovers a checkout above its cwd. Require the configured directory itself
/// to be its root, and use the same open directory for validation and subsequent commands.
fn verified_repo(repo: &Path) -> Result<(File, PathBuf)> {
    ensure!(repo.is_absolute(), "worker repository must be absolute");
    let root = repo.canonicalize()?;
    let (dir, path) = pinned(&root)?;
    ensure!(path.canonicalize()? == root, "worker repository changed");
    metadata_at(&path, &root)?;
    Ok((dir, path))
}

/// Check a literal short branch name. --branch alone expands @{-1} and
/// accepts +name, which has a different meaning in a fetch refspec.
pub(crate) fn check_branch(name: &str) -> Result<()> {
    ensure!(!name.starts_with(['-', '+']) && !name.starts_with("refs/") && !matches!(name,
        "@" | "HEAD" | "FETCH_HEAD" | "ORIG_HEAD" | "MERGE_HEAD" | "REBASE_HEAD" | "CHERRY_PICK_HEAD"
        | "REVERT_HEAD" | "BISECT_HEAD" | "AUTO_MERGE" | "MERGE_AUTOSTASH"),
        "expected a literal branch name");
    let result = std::process::Command::new("git")
        .args(["check-ref-format", &format!("refs/heads/{name}")])
        .stdin(std::process::Stdio::null()).output()?;
    ensure!(result.status.success(), "invalid branch name");
    Ok(())
}

// A fetch source can match a tag even if spelled refs/heads/name. Only the
// exact advertised head is authoritative. Never fall back to cached refs.
struct OriginBranch {
    source: String,
    tracking: String,
    origin: String,
    commit: String,
}

fn origin_url(repo: &Path) -> Result<String> {
    let origin = git(repo, &["remote", "get-url", "--all", "origin"])?;
    ensure!(!origin.is_empty() && !origin.contains(['\r', '\n']), "expected one fetch URL for origin");
    Ok(origin)
}

fn advertised_commit(repo: &Path, source: &str) -> Result<String> {
    // ls-remote patterns can also match a suffix. Reject extra rows, even
    // duplicates, and compare the complete ref name before using the OID.
    let row = git(repo, &["ls-remote", "--exit-code", "--heads", "--refs", "origin", source])
        .map_err(|_| anyhow::anyhow!("Cannot verify {source} on origin"))?;
    let (oid, name) = row.split_once('\t').context("Malformed branch advertisement")?;
    ensure!(name == source && matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()),
        "Expected exactly one advertised {source} on origin");
    Ok(oid.to_owned())
}

impl OriginBranch {
    fn lookup(repo: &Path, base: &str) -> Result<Self> {
        check_branch(base)?;
        let source = format!("refs/heads/{base}");
        let origin = origin_url(repo)?;
        let commit = advertised_commit(repo, &source)?;
        Ok(Self { source, tracking: format!("refs/remotes/origin/{base}"), origin, commit })
    }

    fn fetch(self, repo: &Path) -> Result<String> {
        ensure!(origin_url(repo)? == self.origin, "Origin changed before fetch");
        let previous = git(repo, &["show-ref", "--verify", "--hash", &self.tracking]).unwrap_or_default();
        // Fetch objects only. No destination, configured ref mapping, FETCH_HEAD,
        // automatic tags or pruning may publish an unverified result.
        git(repo, &["--git-dir=.git", "fetch", "-q", "--no-write-fetch-head", "--no-tags", "--no-prune",
            "--no-recurse-submodules", "--refmap=", "origin", &self.commit])
            .map_err(|_| anyhow::anyhow!("Cannot fetch the advertised commit for {}", self.source))?;
        ensure!(git(repo, &["cat-file", "-t", &self.commit])? == "commit", "Origin did not supply a commit");
        ensure!(advertised_commit(repo, &self.source)? == self.commit && origin_url(repo)? == self.origin,
            "Origin or {} changed during fetch", self.source);
        // Empty previous means the ref must still be absent. Never follow a
        // symbolic tracking ref into a local branch or overwrite a racing fetch.
        git(repo, &["--git-dir=.git", "update-ref", "--no-deref", &self.tracking, &self.commit, &previous])?;
        Ok(self.commit)
    }
}

pub(super) fn start_ref(base: &str) -> String {
    format!("refs/worktree/council/start/{base}")
}

pub(super) fn project_ref(base: &str) -> String {
    format!("refs/worktree/council/base/{base}")
}

#[cfg(test)]
fn add_worktree(repo: &Path, dir: &Path, branch: &str, base: &str) -> Result<()> {
    add_from_source(repo, dir, branch, base, base)
}

/// Branch from the requested source, but attribute changes relative to the project.
/// Both observations must come from the same origin before the worktree is created.
pub(crate) fn add_from_source(repo: &Path, dir: &Path, branch: &str, base: &str, source: &str) -> Result<()> {
    check_branch(base)?;
    check_branch(source)?;
    let mut project = None;
    let start = if source == base {
        add_from_origin(repo, dir, branch, |root| OriginBranch::lookup(root, source))?
    } else {
        add_from_commit(repo, dir, branch, |root| {
            let requested = OriginBranch::lookup(root, source)?;
            let upstream = OriginBranch::lookup(root, base)?;
            ensure!(requested.origin == upstream.origin, "Origin changed between branch lookups");
            let origin = upstream.origin.clone();
            let name = upstream.source.clone();
            let pinned = upstream.fetch(root)?;
            let start = requested.fetch(root)?;
            ensure!(origin_url(root)? == origin && advertised_commit(root, &name)? == pinned,
                "Project base changed during continuation fetch");
            git(root, &["merge-base", &pinned, &start]).context("Source and project base have no common history")?;
            project = Some(pinned);
            Ok(start)
        })?
    };
    // Both refs live in private worktree metadata. No mutable tracking ref is
    // authoritative after creation. Record the comparison base before the source.
    let checkout = inspect(dir, repo, branch)?;
    let (guard, metadata) = pinned(&checkout.own)?;
    let m = guard.metadata()?;
    ensure!((m.dev(), m.ino()) == checkout.directories[2], "worker metadata was replaced");
    let base_oid = project.as_deref().unwrap_or(&start);
    git(&metadata, &["--git-dir=.", "update-ref", "--no-deref", &project_ref(base), base_oid, ""])?;
    git(&metadata, &["--git-dir=.", "update-ref", "--no-deref", &start_ref(source), &start, ""])?;
    Ok(())
}

fn add_from_origin(repo: &Path, dir: &Path, branch: &str, lookup: impl FnOnce(&Path) -> Result<OriginBranch>) -> Result<String> {
    add_from_commit(repo, dir, branch, |root| lookup(root)?.fetch(root))
}

/// Local and device starts share the same pinned root throughout base lookup,
/// optional fetch and creation. Explicit .git on writes prevents parent discovery
/// even if the checkout loses its marker after the initial validation.
pub(super) fn add_from_commit(
    repo: &Path, dir: &Path, branch: &str, resolve: impl FnOnce(&Path) -> Result<String>,
) -> Result<String> {
    let dest = dir.to_str().context("invalid worktree path")?;
    ensure!(dir.is_absolute(), "worktree must be absolute");
    let (_guard, root) = verified_repo(repo)?;
    check_branch(branch)?;
    ensure!(!dir.try_exists()?, "{} already exists", dir.display());
    ensure!(git(&root, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_err(),
        "Branch {branch} already exists; pick another title or remove the old branch yourself");
    let start = resolve(&root)?;
    metadata_at(&root, &repo.canonicalize()?)?;
    git(&root, &["--git-dir=.git", "worktree", "add", "-q", "-b", branch, dest, &start])?;
    Ok(start)
}

pub(crate) fn remove_worktree(repo: &Path, dir: &Path, force: bool) -> Result<()> {
    let (_guard, root) = verified_repo(repo)?;
    let mut args = vec!["--git-dir=.git", "worktree", "remove"];
    if force { args.push("--force"); }
    args.push(dir.to_str().context("invalid device worktree path")?);
    git(&root, &args)?;
    Ok(())
}

// Git's worktree.useRelativePaths writes the backlink relative to the per-worktree
// metadata directory. Both endpoints must still be regular files, never symlinks.
fn verify_backlink(own: &Path, marker: &Path) -> Result<()> {
    let file = own.join("gitdir");
    ensure!(marker.symlink_metadata()?.is_file() && file.symlink_metadata()?.is_file(), "unsafe worktree marker");
    let text = fs::read_to_string(file)?;
    let link = text.trim_end_matches(['\r', '\n']);
    ensure!(!link.is_empty() && !link.chars().any(char::is_control), "malformed worktree backlink");
    // Path::join also handles the absolute format by replacing the base.
    let target = own.join(link);
    ensure!(target.symlink_metadata()?.is_file() && target.canonicalize()? == marker, "wrong worktree backlink");
    Ok(())
}

fn inspect(cwd: &Path, repo: &Path, branch: &str) -> Result<Checkout> {
    ensure!(cwd.is_absolute() && repo.is_absolute(), "worker paths must be absolute");
    ensure!(cwd.symlink_metadata().context("worker folder missing")?.is_dir(), "unsafe worker folder");
    let cwd = cwd.canonicalize()?;
    let (common, own) = metadata_at(&cwd, &cwd)?;
    let repo = repo.canonicalize()?;
    let (expected, _) = metadata_at(&repo, &repo)?;
    ensure!(common == expected, "worker belongs to a different repository");
    let head = git(&cwd, &["symbolic-ref", "HEAD"])?;
    let directories = [identity(&cwd)?, identity(&common)?, identity(&own)?];
    let ws = Checkout { branch: head.strip_prefix("refs/heads/").context("invalid worker ref")?.into(), cwd, common, own, repo, directories };
    ws.validate(branch)?;
    verify_backlink(&ws.own, &ws.cwd.join(".git"))?;
    git(&ws.cwd, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    Ok(ws)
}

pub(crate) fn prepare(cwd: &Path, repo: &Path, branch: &str) -> Result<Workspace> {
    Ok(Workspace { checkout: inspect(cwd, repo, branch)? })
}

fn pinned(directory: &Path) -> Result<(File, PathBuf)> {
    let dir = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW).open(directory)?;
    ensure!(dir.metadata()?.uid() == unsafe { libc::geteuid() }, "directory belongs to a different user");
    let path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    Ok((dir, path))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    pub(in crate::projects) fn fixture() -> Result<(tempfile::TempDir, PathBuf, PathBuf)> {
        let home = tempfile::tempdir()?;
        let repo = home.path().join("repo");
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "init"])?;
        let cwd = target_path("~/worker space", home.path())?;
        git(&repo, &["worktree", "add", "-qb", "test/topic", cwd.to_str().unwrap()])?;
        Ok((home, repo, cwd))
    }

    #[test]
    fn device_mutations_refuse_discovered_parent_checkout() -> Result<()> {
        let (home, repo, existing) = fixture()?;
        let nested = repo.join("nested");
        fs::create_dir(&nested)?;
        git(&repo, &["remote", "add", "origin", repo.to_str().unwrap()])?;
        let before = git(&repo, &["show-ref"])?;
        let worktrees = git(&repo, &["worktree", "list", "--porcelain"])?;
        let dest = home.path().join("new/worker");
        assert!(add_worktree(&nested, &dest, "new", "main").is_err());
        assert!(remove_worktree(&nested, &existing, false).is_err());
        assert!(!repo.join(".git/FETCH_HEAD").exists());
        assert!(!home.path().join("new").exists());
        assert_eq!(git(&repo, &["show-ref"])?, before);
        assert_eq!(git(&repo, &["worktree", "list", "--porcelain"])?, worktrees);
        Ok(())
    }

    #[test]
    fn invalid_bases_never_fetch_or_create_worktrees() -> Result<()> {
        let (home, repo, _) = fixture()?;
        git(&repo, &["remote", "add", "origin", repo.to_str().unwrap()])?;
        let before = git(&repo, &["show-ref"])?;
        let dest = home.path().join("new/worker");
        for base in ["main:refs/heads/unrelated", "+main", "^main", "--all", "@{-1}", "@", "HEAD", "FETCH_HEAD", "ORIG_HEAD", "refs/tags/v1", "bad..name", ""] {
            assert!(add_worktree(&repo, &dest, "new", base).is_err(), "{base}");
            assert_eq!(git(&repo, &["show-ref"])?, before);
            assert!(!repo.join(".git/FETCH_HEAD").exists());
            assert!(!home.path().join("new").exists());
        }
        git(&repo, &["branch", "feature/valid"])?;
        add_worktree(&repo, &dest, "new", "feature/valid")?;
        assert_eq!(git(&dest, &["rev-parse", "HEAD"])?, git(&repo, &["rev-parse", "refs/remotes/origin/feature/valid"])?);
        Ok(())
    }

    const SOURCE: &str = "refs/heads/topic";
    const TRACKING: &str = "refs/remotes/origin/topic";

    fn bare_origin(repo: &Path, home: &Path) -> Result<PathBuf> {
        let origin = home.join("origin.git");
        let path = origin.to_str().unwrap();
        git(repo, &["clone", "-q", "--bare", ".", path])?;
        git(repo, &["remote", "add", "origin", path])?;
        Ok(origin)
    }

    // Create a commit that initially exists only on the bare origin.
    fn remote_commit(origin: &Path) -> Result<String> {
        git(origin, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "remote topic"])
    }

    #[test]
    fn remote_decoy_alone_cannot_replace_cached_or_local_branches() -> Result<()> {
        let (home, repo, _) = fixture()?;
        let origin = bare_origin(&repo, home.path())?;
        let decoy = remote_commit(&origin)?;
        git(&origin, &["update-ref", "refs/tags/refs/heads/topic", &decoy])?;
        for reference in [SOURCE, TRACKING] {
            git(&repo, &["tag", reference, "HEAD"])?;
        }
        let dest = home.path().join("missing");
        for cached in [false, true] {
            if cached {
                git(&repo, &["update-ref", SOURCE, "HEAD"])?;
                git(&repo, &["update-ref", TRACKING, "HEAD"])?;
            }
            let before = git(&repo, &["show-ref"])?;
            assert!(add_worktree(&repo, &dest, "worker", "topic").is_err());
            assert!(OriginBranch::lookup(&repo, "topic").is_err());
            assert_eq!(git(&repo, &["show-ref"])?, before);
            assert!(!dest.exists() && !repo.join(".git/FETCH_HEAD").exists());
            assert!(git(&repo, &["cat-file", "-t", &decoy]).is_err());
        }
        Ok(())
    }

    #[test]
    fn real_remote_branch_wins_over_remote_and_local_decoys() -> Result<()> {
        let (home, repo, _) = fixture()?;
        let origin = bare_origin(&repo, home.path())?;
        let real = remote_commit(&origin)?;
        git(&origin, &["update-ref", "refs/tags/refs/heads/topic", "HEAD"])?;
        git(&origin, &["update-ref", SOURCE, &real])?;
        git(&repo, &["tag", TRACKING, "HEAD"])?;
        let dest = home.path().join("verified");
        add_worktree(&repo, &dest, "worker", "topic")?;
        assert_eq!(git(&dest, &["rev-parse", "HEAD"])?, real);
        assert_eq!(git(&repo, &["show-ref", "--verify", "--hash", TRACKING])?, real);

        // A concurrent tracking update after verification cannot redirect a local continuation.
        let pinned = OriginBranch::lookup(&repo, "topic")?.fetch(&repo)?;
        git(&repo, &["update-ref", TRACKING, "HEAD"])?;
        let continued = home.path().join("continued");
        add_from_commit(&repo, &continued, "continued", |_| Ok(pinned))?;
        assert_eq!(git(&continued, &["rev-parse", "HEAD"])?, real);
        Ok(())
    }

    #[test]
    fn device_delivery_and_changes_exclude_the_pinned_upstream_commit() -> Result<()> {
        use crate::projects::git::{changes, delivery};

        let (home, repo, _) = fixture()?;
        let origin = bare_origin(&repo, home.path())?;
        let seed = home.path().join("upstream");
        git(&repo, &["clone", "-q", origin.to_str().unwrap(), seed.to_str().unwrap()])?;
        fs::write(seed.join("upstream.txt"), "from main")?;
        git(&seed, &["add", "upstream.txt"])?;
        git(&seed, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "commit", "-qm", "advance main"])?;
        git(&seed, &["push", "-q", "origin", "main"])?;
        let fresh = git(&seed, &["rev-parse", "HEAD"])?;
        let stale = git(&repo, &["rev-parse", "HEAD"])?;
        assert_ne!(fresh, stale);

        let wt = home.path().join("worker");
        add_worktree(&repo, &wt, "worker", "main")?;
        assert_eq!(git(&wt, &["rev-parse", "HEAD"])?, fresh);
        assert_eq!(git(&wt, &["show-ref", "--verify", "--hash", &start_ref("main")])?, fresh);
        assert!(git(&repo, &["show-ref", "--verify", &start_ref("main")]).is_err());
        assert_eq!(git(&repo, &["rev-parse", "refs/heads/main"])?, stale);
        assert_eq!(delivery(&wt, "worker", "main")?.commits, 0);
        assert!(changes(&wt, "main")?.is_empty());

        fs::write(wt.join("worker.txt"), "from worker")?;
        git(&wt, &["add", "worker.txt"])?;
        git(&wt, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "commit", "-qm", "worker change"])?;
        for tracking in [&fresh, &stale] {
            git(&repo, &["update-ref", "refs/remotes/origin/main", tracking])?;
            let d = delivery(&wt, "worker", "main")?;
            assert_eq!((d.commits, d.unpushed), (1, 1));
            let files = changes(&wt, "main")?;
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].path, "worker.txt");
        }
        // A cached tracking ref containing HEAD is not proof of a merge.
        let head = git(&wt, &["rev-parse", "HEAD"])?;
        git(&repo, &["update-ref", "refs/remotes/origin/main", &head])?;
        assert_eq!(delivery(&wt, "worker", "main")?.commits, 1);
        assert_eq!(changes(&wt, "main")?[0].path, "worker.txt");

        // Publish a continuation source above fresh main to the fixture origin.
        git(&wt, &["push", "-q", "origin", "HEAD:refs/heads/topic"])?;
        git(&repo, &["update-ref", "refs/remotes/origin/main", &stale])?;
        for name in ["stale", "missing"] {
            if name == "missing" {
                git(&repo, &["branch", "-m", "main", "other"])?;
                git(&repo, &["update-ref", "-d", "refs/remotes/origin/main"])?;
            }
            let continued = home.path().join(name);
            add_from_source(&repo, &continued, name, "main", "topic")?;
            assert_eq!(git(&continued, &["rev-parse", "HEAD"])?, head);
            assert_eq!(git(&continued, &["show-ref", "--verify", "--hash", &start_ref("topic")])?, head);
            assert_eq!(git(&continued, &["show-ref", "--verify", "--hash", &project_ref("main")])?, fresh);
            git(&repo, &["update-ref", "refs/remotes/origin/main", &head])?;
            let d = delivery(&continued, name, "main")?;
            assert_eq!((d.commits, d.unpushed), (1, 1));
            let files = changes(&continued, "main")?;
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].path, "worker.txt");
            // Older continuations have only the source pin. Never invent a base.
            git(&continued, &["update-ref", "-d", &project_ref("main")])?;
            assert!(delivery(&continued, name, "main").is_err());
            assert!(changes(&continued, "main").is_err());
        }
        let rejected = home.path().join("rejected");
        assert!(add_from_source(&repo, &rejected, "rejected", "absent", "topic").is_err());
        assert!(!rejected.exists());
        assert!(git(&repo, &["show-ref", "--verify", "refs/heads/rejected"]).is_err());
        Ok(())
    }

    #[test]
    fn changed_remote_head_between_lookup_and_fetch_cannot_publish() -> Result<()> {
        let (home, repo, _) = fixture()?;
        let origin = bare_origin(&repo, home.path())?;
        let advertised = remote_commit(&origin)?;
        git(&origin, &["update-ref", SOURCE, &advertised])?;
        git(&origin, &["update-ref", "refs/heads/keep", &advertised])?;
        git(&repo, &["update-ref", TRACKING, "HEAD"])?;
        let before = git(&repo, &["show-ref"])?;
        let dest = home.path().join("changed");
        let result = add_from_origin(&repo, &dest, "worker", |root| {
            let pin = OriginBranch::lookup(root, "topic")?;
            assert_eq!(pin.commit, advertised);
            // Keep the original OID fetchable, so only rechecking the advertisement catches this.
            git(&origin, &["update-ref", SOURCE, "HEAD"])?;
            Ok(pin)
        });
        assert!(result.unwrap_err().to_string().contains("changed during fetch"));
        assert_eq!(git(&repo, &["show-ref"])?, before);
        assert!(!dest.exists() && !repo.join(".git/FETCH_HEAD").exists());
        Ok(())
    }

    #[test]
    fn changed_origin_between_lookup_and_fetch_is_rejected_even_for_the_same_commit() -> Result<()> {
        let (home, repo, _) = fixture()?;
        let origin = bare_origin(&repo, home.path())?;
        git(&origin, &["update-ref", SOURCE, "HEAD"])?;
        let other = home.path().join("other.git");
        git(&origin, &["clone", "-q", "--bare", ".", other.to_str().unwrap()])?;
        let dest = home.path().join("switched");
        let result = add_from_origin(&repo, &dest, "worker", |root| {
            let pin = OriginBranch::lookup(root, "topic")?;
            git(&repo, &["remote", "set-url", "origin", other.to_str().unwrap()])?;
            Ok(pin)
        });
        assert!(result.unwrap_err().to_string().contains("Origin changed before fetch"));
        assert!(!dest.exists());
        assert!(git(&repo, &["show-ref", "--verify", TRACKING]).is_err());
        Ok(())
    }

    #[test]
    fn ambiguous_remote_advertisement_is_rejected() -> Result<()> {
        let (home, repo, _) = fixture()?;
        let origin = bare_origin(&repo, home.path())?;
        git(&origin, &["update-ref", SOURCE, "HEAD"])?;
        git(&origin, &["update-ref", "refs/heads/extra/refs/heads/topic", "HEAD"])?;
        let dest = home.path().join("ambiguous");
        assert!(add_worktree(&repo, &dest, "worker", "topic").is_err());
        assert!(!dest.exists());
        assert!(git(&repo, &["show-ref", "--verify", TRACKING]).is_err());
        Ok(())
    }

    #[test]
    fn isolation_probe_requires_a_successful_private_write() -> Result<()> {
        let home = tempfile::tempdir()?;
        check_isolation(home.path())?;
        for exe in ["/bin/false", "/bin/true", "/missing-bwrap"] {
            assert!(probe_isolation(home.path(), Path::new(exe)).is_err());
        }
        assert!(fs::read_dir(home.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn device_paths_expand_once() -> Result<()> {
        let home = Path::new("/device/home");
        let path = target_path("~/worker", home)?;
        assert_eq!(path, home.join("worker"));
        assert_eq!(target_path("~/worker/", home)?, path);
        assert_eq!(target_path("/device/home/worker///", home)?, path);
        assert_eq!(target_path(path.to_str().unwrap(), home)?, path);
        for raw in ["@laptop:~/worker", "~/@laptop:~/worker", "~/~/worker", "/home/me/~/worker", "~//worker", "~/../worker", "relative", "/foo//bar", "/"] {
            assert!(target_path(raw, home).is_err(), "{raw}");
        }
        Ok(())
    }

    #[test]
    fn relative_backlink_is_resolved_from_worktree_metadata_only() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        let (_, own) = metadata_at(&cwd, &cwd)?;
        let backlink = own.join("gitdir");
        fs::write(&backlink, "../../../../worker space/.git\n")?;
        let ws = prepare(&cwd, &repo, "test/topic")?;
        ws.pin_for_exec(&cwd)?;
        fs::write(own.join("wrong"), "not the marker")?;
        fs::write(&backlink, "wrong\n")?;
        assert!(ws.pin_for_exec(&cwd).is_err());
        symlink(cwd.join(".git"), own.join("alias"))?;
        fs::write(&backlink, "alias\n")?;
        assert!(verify_backlink(&own, &cwd.join(".git")).is_err());
        Ok(())
    }

    #[test]
    fn exec_rechecks_branch_and_rejects_replaced_worktrees() -> Result<()> {
        let (home, repo, cwd) = fixture()?;
        let ws = prepare(&cwd, &repo, "test/topic")?;
        let guard = ws.pin_for_exec(&cwd)?;
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", guard.dir.as_raw_fd()));
        assert_eq!(pinned.canonicalize()?, cwd);
        assert!(ws.pin_for_exec(&repo).is_err());
        git(&cwd, &["switch", "-qc", "other"])?;
        assert!(ws.pin_for_exec(&cwd).is_err());
        git(&cwd, &["switch", "-q", "test/topic"])?;
        let original = home.path().join("original");
        fs::rename(&cwd, &original)?;
        fs::create_dir(&cwd)?;
        fs::copy(original.join(".git"), cwd.join(".git"))?;
        assert_eq!(pinned.canonicalize()?, original);
        assert!(ws.pin_for_exec(&cwd).is_err());
        Ok(())
    }

    #[test]
    fn wrong_identity_or_root_fails_before_scratch() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        let (_other, other, _) = fixture()?;
        fs::create_dir(cwd.join("nested"))?;
        assert!(prepare(&cwd.join("nested"), &repo, "test/topic").is_err());
        assert!(prepare(&cwd, &other, "test/topic").is_err());
        assert!(prepare(&cwd, &repo, "main").is_err());
        assert!(prepare(&repo, &repo, "main").is_err());
        assert!(!cwd.join(".council-tmp").exists());
        Ok(())
    }

    #[test]
    fn unmanaged_contents_keep_permissions_and_git_visibility_across_restarts() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let (_home, repo, cwd) = fixture()?;
        let tmp = cwd.join(".council-tmp");
        fs::create_dir_all(tmp.join("nested/.git"))?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
        fs::write(tmp.join("keep"), "user")?;
        fs::write(tmp.join("tracked"), "tracked")?;
        git(&cwd, &["add", "-f", ".council-tmp/tracked"])?;
        let exclude = repo.join(".git/info/exclude");
        let before = fs::read(&exclude).ok();
        let status = git(&cwd, &["status", "--porcelain", "-uall"])?;
        assert!(status.contains(".council-tmp/keep"));
        for _ in 0..2 {
            let ws = prepare(&cwd, &repo, "test/topic")?;
            let guard = ws.pin_for_exec(&cwd)?;
            let result = guard.command(Path::new(BWRAP), Path::new("/bin/true"))?.output()?;
            assert!(result.status.success(), "{result:?}");
            assert_eq!(fs::read(&exclude).ok(), before);
            assert_eq!(git(&cwd, &["status", "--porcelain", "-uall"])?, status);
            assert_eq!(tmp.metadata()?.mode() & 0o777, 0o755);
            assert_eq!(fs::read_to_string(tmp.join("keep"))?, "user");
            assert_eq!(fs::read_to_string(tmp.join("tracked"))?, "tracked");
            assert!(tmp.join("nested/.git").is_dir());
        }
        Ok(())
    }

    #[test]
    fn namespace_teardown_never_walks_a_same_filesystem_bind_mount() -> Result<()> {
        let (home, repo, cwd) = fixture()?;
        let outside = home.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("keep"), "user")?;
        let nested = cwd.join(".council-tmp/build");
        fs::create_dir_all(&nested)?;
        assert_eq!(outside.metadata()?.dev(), nested.metadata()?.dev());
        let guard = prepare(&cwd, &repo, "test/topic")?.pin_for_exec(&cwd)?;
        let mut cmd = guard.command(Path::new(BWRAP), Path::new(BWRAP))?;
        let result = cmd.args(["--dev-bind", "/", "/", "--bind"]).arg(&outside).arg(&nested)
            .args(["--", "/bin/cat"]).arg(nested.join("keep")).output()?;
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, b"user");
        assert_eq!(fs::read_to_string(outside.join("keep"))?, "user");
        assert!(!nested.join("keep").exists());
        Ok(())
    }
}
