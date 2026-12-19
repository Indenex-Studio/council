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

fn git(dir: &Path, args: &[&str]) -> Result<String> {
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
fn device_repo(repo: &Path) -> Result<(File, PathBuf)> {
    ensure!(repo.is_absolute(), "device repository must be absolute");
    let root = repo.canonicalize()?;
    let (dir, path) = pinned(&root)?;
    ensure!(path.canonicalize()? == root, "device repository changed");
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

/// Restrict even a valid name to the matching branch and remote-tracking ref.
/// Ignore configured refspecs and automatic tag following for this fetch.
pub(crate) fn fetch_branch(repo: &Path, base: &str) -> Result<String> {
    check_branch(base)?;
    let remote = format!("refs/remotes/origin/{base}");
    let refspec = format!("refs/heads/{base}:{remote}");
    // Keep the offline fallback to a previously fetched remote-tracking branch.
    let _ = git(repo, &["fetch", "-q", "--no-tags", "--refmap=", "origin", &refspec]);
    Ok(remote)
}

pub(crate) fn add_worktree(repo: &Path, dir: &Path, branch: &str, base: &str) -> Result<()> {
    let dest = dir.to_str().context("invalid device worktree path")?;
    ensure!(dir.is_absolute(), "device worktree must be absolute");
    let (_guard, root) = device_repo(repo)?;
    check_branch(branch)?;
    let remote = fetch_branch(&root, base)?;
    let local = format!("refs/heads/{base}");
    // Even a fully qualified revision can resolve through a tag. Require an exact
    // tracking ref or its exact offline local fallback, then pin the object ID.
    let start = git(&root, &["show-ref", "--verify", "--hash", &remote])
        .or_else(|_| git(&root, &["show-ref", "--verify", "--hash", &local]))
        .with_context(|| format!("No tracking or local branch for {base:?} on the device"))?;
    metadata_at(&root, &repo.canonicalize()?)?;
    git(&root, &["worktree", "add", "-q", "-b", branch, dest, &start])?;
    Ok(())
}

pub(crate) fn remove_worktree(repo: &Path, dir: &Path, force: bool) -> Result<()> {
    let (_guard, root) = device_repo(repo)?;
    let mut args = vec!["worktree", "remove"];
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

    #[test]
    fn device_worktrees_ignore_tags_spelling_full_branch_refs() -> Result<()> {
        let (home, repo, _) = fixture()?;
        // An empty local origin makes the fallback deterministic and keeps fetch offline.
        let origin = home.path().join("origin.git");
        git(&repo, &["init", "-q", "--bare", origin.to_str().unwrap()])?;
        git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()])?;
        let decoy = git(&repo, &["rev-parse", "HEAD"])?;
        for reference in ["refs/remotes/origin/topic", "refs/heads/topic"] {
            git(&repo, &["tag", reference, &decoy])?;
        }
        let missing = home.path().join("missing");
        assert!(add_worktree(&repo, &missing, "must-not-exist", "topic").is_err());
        assert!(!missing.exists());
        assert!(git(&repo, &["show-ref", "--verify", "refs/heads/must-not-exist"]).is_err());

        let advance = |message: &str| -> Result<String> {
            git(&repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "commit", "--allow-empty", "-qm", message])?;
            git(&repo, &["rev-parse", "HEAD"])
        };
        let local = advance("local fallback")?;
        git(&repo, &["update-ref", "refs/heads/topic", &local])?;
        let fallback = home.path().join("fallback");
        add_worktree(&repo, &fallback, "offline", "topic")?;
        assert_eq!(git(&fallback, &["rev-parse", "HEAD"])?, local);

        let tracking = advance("cached tracking branch")?;
        git(&repo, &["update-ref", "refs/remotes/origin/topic", &tracking])?;
        let preferred = home.path().join("preferred");
        add_worktree(&repo, &preferred, "preferred", "topic")?;
        assert_eq!(git(&preferred, &["rev-parse", "HEAD"])?, tracking);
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
