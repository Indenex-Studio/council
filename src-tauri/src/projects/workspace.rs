//! Runs on the machine that owns the checkout. Never interpret a device path on the controller.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const WORKER_TMP: &str = ".council-tmp";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Workspace {
    pub checkout: Checkout,
    // Captured from the open directory used for the write probe, never from a later lookup.
    pub scratch_id: (u64, u64),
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
    Folder { cwd: PathBuf, id: (u64, u64), scratch_id: (u64, u64) },
}

impl LocalWorkspace {
    pub(super) fn folder(cwd: &Path, owner: &str) -> Result<Self> {
        let id = identity(cwd)?;
        let scratch_id = scratch(cwd, Some(owner))?;
        Ok(Self::Folder { cwd: cwd.to_owned(), id, scratch_id })
    }

    pub(crate) fn pin_for_exec(&self, cwd: &Path) -> Result<PinnedWorker> {
        match self {
            Self::Checkout(ws) => ws.pin_for_exec(cwd),
            Self::Folder { cwd: expected, id, scratch_id } => {
                ensure!(cwd == expected, "worker launch directory mismatch");
                pin_worker(cwd, *id, *scratch_id)
            }
        }
    }
}

pub(crate) const BWRAP: &str = "/usr/bin/bwrap";
pub(crate) const PRIVATE_TMP: &str = "/var/tmp";

pub(crate) struct PinnedWorker {
    dir: File,
    tmp: File,
    cwd: PathBuf,
}

impl PinnedWorker {
    /// Use a mount namespace rather than a /proc/self/fd temp path. Children can close
    /// every inherited descriptor, change cwd, or create their own PID namespace.
    /// The alias is outside the writable checkout, so even an external rename of the
    /// original scratch mount point cannot redirect TMPDIR. Never fall back to host temp.
    pub(crate) fn command(&self, bwrap: &Path, program: &Path) -> std::io::Result<std::process::Command> {
        if !bwrap.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "worker scratch isolation requires Bubblewrap with --bind-fd on this computer"));
        }
        let alias = Path::new(PRIVATE_TMP);
        if !alias.is_dir() || alias.canonicalize()? != alias || self.cwd.starts_with(alias) || program.starts_with(alias) {
            return Err(std::io::Error::other("worker requires a separate /var/tmp mount point"));
        }
        let dir = self.dir.as_raw_fd();
        let tmp = self.tmp.as_raw_fd();
        let mut cmd = std::process::Command::new(bwrap);
        // Preserve existing filesystem access. The CLI's own sandbox and permission
        // profile still apply inside this namespace. Both source fds are consumed by bwrap.
        cmd.args(["--die-with-parent", "--dev-bind", "/", "/"])
            .arg("--bind-fd").arg(dir.to_string()).arg(&self.cwd)
            .arg("--bind-fd").arg(tmp.to_string()).arg(alias)
            .arg("--chdir").arg(&self.cwd);
        for key in ["TMPDIR", "TMP", "TEMP"] {
            cmd.args(["--setenv", key, PRIVATE_TMP]);
        }
        cmd.arg("--").arg(program);
        // SAFETY: only async-signal-safe fcntl calls run between fork and exec. Do not
        // clear CLOEXEC in Council itself, where concurrent spawns would inherit the fds.
        unsafe {
            cmd.pre_exec(move || {
                for fd in [dir, tmp] {
                    if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        Ok(cmd)
    }
}

fn pin_worker(cwd: &Path, id: (u64, u64), scratch_id: (u64, u64)) -> Result<PinnedWorker> {
    let (dir, path) = pinned(cwd)?;
    let m = dir.metadata()?;
    ensure!((m.dev(), m.ino()) == id, "worker folder was replaced");
    let (tmp, _) = pinned(&path.join(WORKER_TMP))?;
    let m = tmp.metadata()?;
    ensure!((m.dev(), m.ino()) == scratch_id, "worker scratch was replaced");
    ensure!(m.mode() & 0o7777 == 0o700, "worker scratch is no longer private");
    Ok(PinnedWorker { dir, tmp, cwd: cwd.to_owned() })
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
        pin_worker(cwd, expected.directories[0], self.scratch_id)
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

pub(crate) fn add_worktree(repo: &Path, dir: &Path, branch: &str, base: &str) -> Result<()> {
    let dest = dir.to_str().context("invalid device worktree path")?;
    ensure!(dir.is_absolute(), "device worktree must be absolute");
    let (_guard, root) = device_repo(repo)?;
    git(&root, &["check-ref-format", "--branch", branch])?;
    // Preserve the offline fallback to an existing local base.
    let _ = git(&root, &["fetch", "-q", "origin", base]);
    let remote = format!("origin/{base}");
    let start = if git(&root, &["rev-parse", "-q", "--verify", &remote]).is_ok() { remote.as_str() } else { base };
    metadata_at(&root, &repo.canonicalize()?)?;
    git(&root, &["worktree", "add", "-q", "-b", branch, dest, start])?;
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
    ensure!(git(&ws.cwd, &["ls-files", "-z", "--", WORKER_TMP])?.is_empty(), "worker scratch path is tracked");
    ensure!(git(&ws.cwd, &["ls-tree", "-z", "HEAD", "--", WORKER_TMP])?.is_empty(), "worker scratch path exists in HEAD");
    Ok(ws)
}

pub(crate) fn prepare(cwd: &Path, repo: &Path, branch: &str) -> Result<Workspace> {
    prepare_for(cwd, repo, branch, None)
}

pub(super) fn prepare_for(cwd: &Path, repo: &Path, branch: &str, owner: Option<&str>) -> Result<Workspace> {
    let checkout = inspect(cwd, repo, branch)?;
    exclude(&checkout.common)?;
    let scratch_id = scratch(&checkout.cwd, owner)?;
    Ok(Workspace { checkout, scratch_id })
}

// Append under a lock so concurrent starts preserve existing rules.
pub(super) fn exclude(common: &Path) -> Result<()> {
    let info = common.join("info");
    if let Err(e) = fs::create_dir(&info) {
        if e.kind() != std::io::ErrorKind::AlreadyExists { return Err(e.into()); }
    }
    let (_info_dir, info) = pinned(&info).context("unsafe Git info folder")?;
    let mut file = OpenOptions::new().read(true).append(true).create(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(info.join("exclude"))?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.nlink() == 1, "unsafe Git exclude file");
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    if !contents.split(|b| *b == b'\n').any(|l| l == b"/.council-tmp/") {
        file.write_all(b"\n/.council-tmp/\n")?;
    }
    Ok(())
}

// Pin the directory even when mode 000 needs repair. Never chmod or empty a symlink target.
pub(super) fn pinned(tmp: &Path) -> Result<(File, PathBuf)> {
    let dir = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW).open(tmp)?;
    ensure!(dir.metadata()?.uid() == unsafe { libc::geteuid() }, "directory belongs to a different user");
    let path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    Ok((dir, path))
}

const LEGACY_OWNER: &str = ".council-owner";
const OWNER_ATTR: &std::ffi::CStr = c"user.council.scratch";

fn receipt(dir: &File, owner: &str) -> Result<String> {
    let m = dir.metadata()?;
    Ok(format!("{}:{}:{}", owner, m.dev(), m.ino()))
}

// Store the receipt on the directory inode, outside Git's file list. Repository ignore
// rules can override info/exclude. They cannot expose this as a new untracked file.
fn set_owner(path: &Path, expected: &str) -> Result<()> {
    let dir = File::open(path)?;
    // SAFETY: the fd and both buffers stay valid for the duration of the syscall.
    let rc = unsafe {
        libc::fsetxattr(dir.as_raw_fd(), OWNER_ATTR.as_ptr(), expected.as_ptr().cast(), expected.len(), 0)
    };
    if rc != 0 { return Err(std::io::Error::last_os_error().into()); }
    Ok(())
}

fn verify_owner(path: &Path, expected: &str) -> Result<()> {
    let dir = File::open(path)?;
    let mut actual = vec![0u8; expected.len()];
    // SAFETY: actual is writable for the supplied length. Oversized attributes return ERANGE.
    let len = unsafe {
        libc::fgetxattr(dir.as_raw_fd(), OWNER_ATTR.as_ptr(), actual.as_mut_ptr().cast(), actual.len())
    };
    ensure!(len == expected.len() as isize && actual == expected.as_bytes(), "unmanaged scratch");
    Ok(())
}

fn legacy_receipt(path: &Path, expected: &str) -> Result<bool> {
    let mut marker = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.join(LEGACY_OWNER))?;
    let meta = marker.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() != expected.len() as u64 {
        return Ok(false);
    }
    let mut actual = String::new();
    marker.read_to_string(&mut actual)?;
    Ok(actual == expected)
}

pub(super) fn scratch(cwd: &Path, owner: Option<&str>) -> Result<(u64, u64)> {
    let tmp = cwd.join(WORKER_TMP);
    let created = match fs::DirBuilder::new().mode(0o700).create(&tmp) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e.into()),
    };
    let (dir, path) = pinned(&tmp).context("unsafe worker scratch directory")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let probe = path.join(format!(".probe-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&probe).context("cannot create compiler output directory")?;
    let result = (|| -> Result<()> {
        let mut output = File::create_new(probe.join("test.o"))?;
        output.write_all(b"test")?;
        output.sync_all()?;
        fs::rename(probe.join("test.o"), probe.join("test.out"))?;
        Ok(())
    })();
    fs::remove_dir_all(&probe)?;
    result.context("cannot write worker test output")?;
    let original = dir.metadata()?;
    let current = tmp.symlink_metadata()?;
    ensure!(current.is_dir() && current.dev() == original.dev() && current.ino() == original.ino()
        && current.mode() & 0o7777 == 0o700, "worker scratch changed during setup");
    if let Some(owner) = owner {
        let expected = receipt(&dir, owner)?;
        // Only migrate an exact receipt from the old format. Unknown and tracked files
        // must remain visible. If xattrs are unavailable, leave cleanup disabled.
        let legacy = !created && legacy_receipt(&path, &expected).unwrap_or(false);
        if created || legacy {
            let stored = set_owner(&path, &expected).is_ok();
            if legacy && stored {
                fs::remove_file(path.join(LEGACY_OWNER))?;
            }
        }
    }
    Ok((original.dev(), original.ino()))
}

/// Cleanup is read-only until both the checkout and the exact directory we created are confirmed.
/// Unlike preparation, this must never create, repair or adopt a folder.
pub(super) fn clean(cwd: &Path, checkout: Option<(&Path, &str)>, owner: &str) -> Result<()> {
    ensure!(cwd.is_absolute() && cwd.symlink_metadata()?.is_dir(), "unsafe worker folder");
    let tmp = cwd.join(WORKER_TMP);
    let (dir, path) = pinned(&tmp)?;
    verify_owner(&path, &receipt(&dir, owner)?)?;
    if let Some((repo, branch)) = checkout {
        inspect(cwd, repo, branch)?;
    } else {
        // A folder-only project may have become a repository since launch.
        for parent in cwd.ancestors() {
            ensure!(!parent.join(".git").try_exists()?, "unexpected repository");
        }
    }
    let current = tmp.symlink_metadata()?;
    ensure!(current.is_dir() && current.dev() == dir.metadata()?.dev() && current.ino() == dir.metadata()?.ino(), "scratch replaced");
    empty_dir(&path, 0)
}

/// Inspect each directory before touching any of its entries. A .git file can point to a
/// linked checkout elsewhere. Bare repositories have no .git entry at all.
pub(super) fn empty_dir(path: &Path, depth: usize) -> Result<()> {
    ensure!(depth < 64, "scratch directory nesting too deep");
    let entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
    let has = |name: &str| entries.iter().any(|e| e.file_name() == name);
    ensure!(!has(".git") && !(has("HEAD") && has("objects") && has("refs")), "scratch contains a repository");
    let device = path.metadata()?.dev();
    for entry in entries {
        let name = entry.file_name();
        if name == LEGACY_OWNER || name.to_string_lossy().starts_with("codex-") {
            continue;
        }
        let child = entry.path();
        if entry.file_type()?.is_dir() {
            // Keep the descriptor alive while descending. Never follow a substituted symlink
            // or recursively unlink a subtree we haven't checked.
            let Ok((dir, pinned_path)) = pinned(&child) else { continue };
            if dir.metadata()?.dev() == device && empty_dir(&pinned_path, depth + 1).is_ok() {
                let _ = fs::remove_dir(child);
            }
        } else {
            let _ = fs::remove_file(child);
        }
    }
    Ok(())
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
    fn device_restart_repairs_scratch_and_preserves_identity() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        let ws = prepare(&cwd, &repo, "test/topic")?;
        let tmp = cwd.join(WORKER_TMP);
        assert_eq!(ws.checkout.common, repo.join(".git"));
        assert_eq!(ws.checkout.cwd, cwd);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0))?;
        prepare(&cwd, &repo, "test/topic")?;
        assert_eq!(tmp.metadata()?.mode() & 0o777, 0o700);
        fs::remove_dir(&tmp)?;
        prepare(&cwd, &repo, "test/topic")?;
        fs::write(tmp.join("output"), b"test")?;
        assert_eq!(git(&cwd, &["status", "--porcelain"])?, "");
        assert_eq!(fs::read_to_string(ws.checkout.common.join("info/exclude"))?.matches("/.council-tmp/").count(), 1);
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
    fn substitution_between_validation_and_exec_cannot_redirect_temp_writes() -> Result<()> {
        let (home, repo, cwd) = fixture()?;
        let ws = prepare(&cwd, &repo, "test/topic")?;
        let pinned = ws.pin_for_exec(&cwd)?;
        let probe = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/fake_scratch_worker.py"));
        let mut command = pinned.command(Path::new(BWRAP), probe)?;
        let tmp = cwd.join(WORKER_TMP);
        let moved = home.path().join("original");
        fs::rename(&tmp, &moved)?;
        fs::create_dir(&tmp)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700))?;
        let result = command.args([ws.scratch_id.0.to_string(), ws.scratch_id.1.to_string()]).output()?;
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        assert!(fs::read_dir(&tmp)?.next().is_none());
        for key in ["TMPDIR", "TMP", "TEMP"] {
            assert_eq!(fs::read_to_string(moved.join(format!("child-{key}")))?, "ok");
        }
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
        scratch(&cwd, None)?;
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
        assert!(!cwd.join(WORKER_TMP).exists());
        Ok(())
    }

    #[test]
    fn cleanup_preserves_tracked_files_even_after_failed_prepare() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        let branch = "test/topic";
        let clean = || clean(&cwd, Some((&repo, branch)), "worker");
        prepare_for(&cwd, &repo, branch, Some("worker"))?;
        let tmp = cwd.join(WORKER_TMP);
        let file = tmp.join("keep");
        fs::write(&file, "keep")?;
        git(&cwd, &["add", "-f", ".council-tmp/keep"])?;
        assert!(prepare_for(&cwd, &repo, branch, Some("worker")).is_err());
        assert!(clean().is_err());
        assert_eq!(fs::read_to_string(&file)?, "keep");
        git(&cwd, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "tracked"])?;
        git(&cwd, &["rm", "--cached", ".council-tmp/keep"])?;
        assert!(clean().is_err(), "still tracked by HEAD");
        assert_eq!(fs::read_to_string(&file)?, "keep");
        Ok(())
    }

    #[test]
    fn cleanup_preserves_nested_checkouts_and_bare_repos() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        prepare_for(&cwd, &repo, "test/topic", Some("worker"))?;
        let build = cwd.join(WORKER_TMP).join("build");
        let nested = build.join("deep/repo");
        fs::create_dir_all(&nested)?;
        git(&nested, &["init", "-q", "-b", "main"])?;
        fs::write(nested.join("tracked"), "keep")?;
        git(&nested, &["add", "tracked"])?;
        let linked = build.join("linked");
        git(&repo, &["worktree", "add", "-qb", "linked", linked.to_str().unwrap()])?;
        fs::write(linked.join("untracked"), "keep")?;
        let bare = build.join("bare");
        fs::create_dir(&bare)?;
        git(&bare, &["init", "--bare", "-q"])?;
        fs::write(build.join("deep/output.o"), "temporary")?;
        clean(&cwd, Some((&repo, "test/topic")), "worker")?;
        assert_eq!(fs::read_to_string(nested.join("tracked"))?, "keep");
        assert_eq!(git(&nested, &["ls-files"])?, "tracked");
        assert_eq!(fs::read_to_string(linked.join("untracked"))?, "keep");
        assert_eq!(git(&linked, &["branch", "--show-current"])?, "linked");
        assert_eq!(git(&bare, &["rev-parse", "--is-bare-repository"])?, "true");
        assert!(!build.join("deep/output.o").exists());
        Ok(())
    }

    #[test]
    fn conflicting_ignore_rules_cannot_expose_a_managed_receipt_or_hide_real_changes() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        fs::write(cwd.join(".gitignore"), "!/.council-tmp/\n!/.council-tmp/**\n")?;
        git(&cwd, &["add", ".gitignore"])?;
        git(&cwd, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "reinclude"])?;
        let status = || git(&cwd, &["status", "--porcelain", "--untracked-files=all"]);
        prepare_for(&cwd, &repo, "test/topic", Some("worker"))?;
        let tmp = cwd.join(WORKER_TMP);
        assert_eq!(status()?, "");
        fs::write(tmp.join("out"), "temporary")?;
        clean(&cwd, Some((&repo, "test/topic")), "worker")?;
        assert_eq!(status()?, "");

        let marker = tmp.join(LEGACY_OWNER);
        let (dir, _) = pinned(&tmp)?;
        fs::write(&marker, receipt(&dir, "worker")?)?;
        assert!(status()?.contains(LEGACY_OWNER));
        prepare_for(&cwd, &repo, "test/topic", Some("worker"))?;
        assert_eq!(status()?, "");
        fs::write(&marker, "unrelated")?;
        fs::write(cwd.join("real-change"), "keep")?;
        prepare_for(&cwd, &repo, "test/topic", Some("worker"))?;
        assert!(status()?.contains(LEGACY_OWNER));
        assert!(status()?.contains("real-change"));
        git(&cwd, &["add", "-f", ".council-tmp/.council-owner"])?;
        assert!(prepare_for(&cwd, &repo, "test/topic", Some("worker")).is_err());
        assert_eq!(fs::read_to_string(marker)?, "unrelated");
        Ok(())
    }

    #[test]
    fn cleanup_requires_managed_directory_and_original_checkout() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        let tmp = cwd.join(WORKER_TMP);
        let clean = |branch, id| clean(&cwd, Some((&repo, branch)), id);
        prepare_for(&cwd, &repo, "test/topic", Some("worker"))?;
        fs::write(tmp.join("output"), "keep")?;
        assert!(clean("other", "worker").is_err());
        assert!(clean("test/topic", "other").is_err());
        assert!(tmp.join("output").exists());
        clean("test/topic", "worker")?;
        assert!(!tmp.join("output").exists());
        let old = cwd.join("old");
        fs::rename(&tmp, &old)?;
        fs::create_dir(&tmp)?;
        fs::write(tmp.join("unmanaged"), "keep")?;
        prepare_for(&cwd, &repo, "test/topic", Some("worker"))?;
        assert!(clean("test/topic", "worker").is_err());
        let (old_dir, _) = pinned(&old)?;
        set_owner(&tmp, &receipt(&old_dir, "worker")?)?;
        assert!(clean("test/topic", "worker").is_err());
        assert_eq!(fs::read_to_string(tmp.join("unmanaged"))?, "keep");
        Ok(())
    }

    #[test]
    fn scratch_refuses_links_files_and_tracked_entries() -> Result<()> {
        let (_home, repo, cwd) = fixture()?;
        let tmp = cwd.join(WORKER_TMP);
        symlink(&repo, &tmp)?;
        assert!(prepare(&cwd, &repo, "test/topic").is_err());
        assert!(pinned(&tmp).is_err());
        fs::remove_file(&tmp)?;
        fs::write(&tmp, b"keep")?;
        assert!(scratch(&cwd, None).is_err());
        assert_eq!(fs::read(&tmp)?, b"keep");
        fs::remove_file(&tmp)?;
        fs::create_dir(&tmp)?;
        fs::write(tmp.join("tracked"), b"keep")?;
        git(&cwd, &["add", "-f", WORKER_TMP])?;
        assert!(prepare(&cwd, &repo, "test/topic").is_err());
        Ok(())
    }
}
