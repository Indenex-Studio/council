//! Runs on the machine that owns the checkout. Never interpret a device path on the controller.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Checkout {
    pub cwd: PathBuf,
    pub common: PathBuf,
    pub own: PathBuf,
    pub branch: String,
    pub repo: PathBuf,
    // Detect a replacement even if Git reports the same paths and branch name.
    pub directories: [(u64, u64); 3],
    // Never accept a project identity from a device response.
    #[serde(skip)]
    pub(super) local_project: Option<LocalProject>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct LocalProject {
    repo: PathBuf,
    common: PathBuf,
    own: PathBuf,
    directories: [(u64, u64); 3],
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

/// The stored locator is transport metadata. Only the device knows what "~/" means.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DeviceWorktree {
    pub project: String,
    pub branch: String,
    pub cwd: String,
    pub repo: String,
}

pub(crate) fn device_dir(project: &str, branch: &str) -> Result<String> {
    ensure!(!project.contains('/') && !project.is_empty(), "invalid device project");
    check_branch(branch)?;
    let dir = format!("~/.local/share/council/device-worktrees/{project}/{}", branch.replace('/', "-"));
    check_path(&dir)?;
    Ok(dir)
}

impl DeviceWorktree {
    pub fn paths(&self, home: &Path) -> Result<(PathBuf, PathBuf)> {
        ensure!(home.is_absolute() && home.parent().is_some(), "missing device home");
        check_path(home.to_str().context("invalid device home")?)?;
        let cwd = target_path(&self.cwd, home)?;
        let expected = device_dir(&self.project, &self.branch)?;
        ensure!(cwd == target_path(&expected, home)?, "wrong device worktree for this project and branch");
        Ok((cwd, target_path(&self.repo, home)?))
    }

    // Check the response without consulting the controller's filesystem.
    pub fn validate(&self, home: &Path, checkout: &Checkout) -> Result<()> {
        let (cwd, repo) = self.paths(home)?;
        ensure!(checkout.cwd == cwd && checkout.repo == repo, "device workspace does not match the requested mapping");
        checkout.validate(&self.branch)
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
        if let Some(project) = &self.local_project {
            ensure!(self.repo == project.repo && self.common == project.common, "worker belongs to a different repository");
            ensure!(self.cwd != self.repo && self.own != project.own
                && self.directories[0] != project.directories[0] && self.directories[2] != project.directories[2],
                "worker must have its own worktree");
            ensure!(self.directories[1] == project.directories[1], "shared Git directory changed");
        } else {
            ensure!(self.common == self.repo.join(".git"), "unexpected shared Git directory");
        }
        Ok(())
    }

    /// Hold the checked directory through chdir/exec, including on retries.
    pub fn pin_for_exec(&self, cwd: &Path) -> Result<(File, PathBuf)> {
        ensure!(cwd == self.cwd, "worker launch directory mismatch");
        let (dir, path) = pinned(cwd)?;
        let meta = dir.metadata()?;
        ensure!((meta.dev(), meta.ino()) == self.directories[0], "worker folder was replaced");
        Ok((dir, path))
    }

    pub fn recheck(&self) -> Result<()> {
        let current = if self.local_project.is_some() {
            inspect_local(&self.cwd, &self.repo, &self.branch)?
        } else {
            inspect(&self.cwd, &self.repo, &self.branch)?
        };
        ensure!(current == *self, "worker workspace changed since preparation");
        Ok(())
    }

    /// Remove a worktree verified by inspect_local, which also accepts a linked
    /// project checkout. `force` only discards changes, never an identity check.
    pub(super) fn remove_local(&self, force: bool) -> Result<()> {
        let project = self.local_project.as_ref().context("expected a local worktree")?;
        let (_guard, root) = pinned(&self.repo)?;
        ensure!(local_project(&root, &self.repo)? == *project, "project repository changed since verification");
        self.recheck()?;
        remove_at(&root, &self.cwd, force)
    }
}

/// The last existing ancestor must be a real directory. In particular an
/// absent leaf under a symlink, or a dangling symlink, is not a free target.
pub(crate) fn check_destination(dir: &Path) -> Result<()> {
    ensure!(dir.is_absolute(), "worktree must be absolute");
    check_path(dir.to_str().context("invalid worktree path")?)?;
    for path in dir.ancestors() {
        match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(path != dir, "{} already exists", dir.display());
                ensure!(meta.is_dir() && path.canonicalize()? == path, "unsafe worktree parent");
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("missing worktree parent")
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = std::process::Command::new("git");
    command.current_dir(dir).args(args)
        .env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE").stdin(std::process::Stdio::null());
    let out = super::git::output(&mut command, args)?;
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
    check_dir(repo)?;
    let (dir, path) = pinned(repo)?;
    verify_root(&path, repo)?;
    Ok((dir, path))
}

fn verify_root(path: &Path, repo: &Path) -> Result<()> {
    ensure!(path.canonicalize()? == repo, "worker repository changed");
    let (common, own) = metadata_at(path, repo)?;
    ensure!(common == repo.join(".git") && own == common, "expected the mapped repository root");
    let metadata = common.join("worktrees");
    match metadata.symlink_metadata() {
        Ok(_) => check_dir(&metadata)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

// Git resolves symlinks before reporting --git-dir. Check the actual files too.
// Relative worktree links can start with a run of ../ components. After those
// the path must be the exact canonical target, without a detour through an alias.
fn verify_link(file: &Path, prefix: &str, expected: &Path) -> Result<()> {
    let meta = file.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= 8192, "unsafe worktree marker");
    let text = fs::read_to_string(file)?;
    let line = text.strip_suffix('\n').unwrap_or(&text);
    let link = line.strip_suffix('\r').unwrap_or(line).strip_prefix(prefix).context("invalid worktree marker")?;
    ensure!(!link.is_empty() && !link.chars().any(char::is_control), "malformed worktree link");
    let parent = file.parent().context("missing marker directory")?;
    let mut base = parent;
    let mut rest = Path::new(link);
    while let Ok(tail) = rest.strip_prefix("..") {
        base = base.parent().context("worktree link escapes the filesystem root")?;
        rest = tail;
    }
    ensure!(base.join(rest) == expected && parent.join(link).canonicalize()? == expected,
        "unexpected worktree link at {}", file.display());
    Ok(())
}

fn verify_registration(cwd: &Path, common: &Path, own: &Path) -> Result<()> {
    ensure!(own.parent() == Some(common.join("worktrees").as_path()), "unexpected worktree Git directory");
    check_dir(own)?;
    let marker = cwd.join(".git");
    verify_link(&marker, "gitdir: ", own)?;
    verify_link(&own.join("commondir"), "", common)?;
    verify_link(&own.join("gitdir"), "", &marker)?;

    // A second admin directory can still claim the same path after a move.
    let list = git(cwd, &["worktree", "list", "--porcelain", "-z"])?;
    let matches = list.split('\0').filter_map(|field| field.strip_prefix("worktree "))
        .filter(|p| Path::new(p).canonicalize().ok().as_deref() == Some(cwd)).count();
    ensure!(matches == 1, "missing or ambiguous worktree registration");
    Ok(())
}

fn local_project(path: &Path, repo: &Path) -> Result<LocalProject> {
    check_dir(repo)?;
    let marker = repo.join(".git");
    let (common, own) = if marker.symlink_metadata()?.is_file() {
        ensure!(path.canonicalize()? == repo, "worker repository changed");
        let (common, own) = metadata_at(path, repo)?;
        // Only support a linked checkout of an ordinary, independently verified
        // main checkout. Bare repositories and separate gitdirs fail closed.
        let main = common.parent().context("missing main checkout")?;
        ensure!(common == main.join(".git"), "unexpected shared Git directory");
        check_dir(main)?;
        verify_root(main, main)?;
        verify_registration(repo, &common, &own)?;
        (common, own)
    } else {
        verify_root(path, repo)?;
        (marker.clone(), marker)
    };
    let directories = [identity(repo)?, identity(&common)?, identity(&own)?];
    Ok(LocalProject { repo: repo.to_owned(), common, own, directories })
}

pub(crate) fn check_dir(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "worker folder must be absolute");
    check_path(path.to_str().context("invalid worker folder")?)?;
    ensure!(path.symlink_metadata()?.is_dir() && path.canonicalize()? == path, "unsafe worker folder: {}", path.display());
    Ok(())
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

pub(crate) fn add_from_commit(
    repo: &Path, dir: &Path, branch: &str, resolve: impl FnOnce(&Path) -> Result<String>,
) -> Result<()> {
    add_checked(repo, dir, branch, resolve, |path, repo| {
        verify_root(path, repo)?;
        identity(&repo.join(".git"))
    })
}

pub(super) fn add_local_from_commit(
    repo: &Path, dir: &Path, branch: &str, resolve: impl FnOnce(&Path) -> Result<String>,
) -> Result<()> {
    add_checked(repo, dir, branch, resolve, local_project)
}

/// Let Git forget a worktree whose folder is gone.
pub(super) fn forget_missing(repo: &Path, dir: &Path) -> Result<()> {
    check_dir(repo)?;
    let (_guard, root) = pinned(repo)?;
    local_project(&root, repo)?;
    forget_at(&root, dir)
}

fn forget_at(root: &Path, dir: &Path) -> Result<()> {
    check_destination(dir)?;
    let list = git(root, &["--git-dir=.git", "worktree", "list", "--porcelain", "-z"])?;
    if list.split('\0').filter_map(|f| f.strip_prefix("worktree ")).any(|p| Path::new(p) == dir) {
        // Git touches only its own record of it: there is no folder.
        remove_at(root, dir, false)?;
    }
    Ok(())
}

/// Make the worktree of an existing branch again, at the commit the branch had when it was removed.
pub(super) fn restore_local(repo: &Path, dir: &Path, branch: &str, head: &str) -> Result<()> {
    check_branch(branch)?;
    check_destination(dir)?;
    check_dir(repo)?;
    let (_guard, root) = pinned(repo)?;
    local_project(&root, repo)?;
    let now = git(&root, &["rev-parse", "--verify", "--end-of-options", &format!("refs/heads/{branch}^{{commit}}")])
        .with_context(|| format!("branch {branch} is gone"))?;
    ensure!(now == head, "branch {branch} has moved since, from {head} to {now}");
    forget_at(&root, dir)?;
    git(&root, &["--git-dir=.git", "worktree", "add", "-q", dir.to_str().context("invalid worktree path")?, branch])?;
    Ok(())
}

/// Pin the configured checkout across fetch and worktree creation. Recheck
/// the destination after a potentially slow fetch. Never reuse an existing tree.
fn add_checked<T: PartialEq>(
    repo: &Path, dir: &Path, branch: &str, resolve: impl FnOnce(&Path) -> Result<String>,
    verify: impl Fn(&Path, &Path) -> Result<T>,
) -> Result<()> {
    check_branch(branch)?;
    check_destination(dir)?;
    check_dir(repo)?;
    let (_guard, root) = pinned(repo)?;
    let metadata = verify(&root, repo)?;
    ensure!(git(&root, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_err(),
        "Branch {branch} already exists; pick another title or remove the old branch yourself");
    let start = resolve(&root)?;
    ensure!(verify(&root, repo)? == metadata, "repository metadata changed during fetch");
    let commit = git(&root, &["rev-parse", "--verify", "--end-of-options", &format!("{start}^{{commit}}")])?;
    check_destination(dir)?;
    git(&root, &["--git-dir=.git", "worktree", "add", "-q", "-b", branch,
        dir.to_str().context("invalid worktree path")?, &commit])?;
    Ok(())
}

/// Device side only: the mapped repository must be an ordinary main checkout.
/// Local workers use Checkout::remove_local.
pub(crate) fn remove_worktree(repo: &Path, dir: &Path, branch: &str, force: bool) -> Result<()> {
    let (_guard, root) = verified_repo(repo)?;
    inspect(dir, repo, branch)?;
    remove_at(&root, dir, force)
}

fn remove_at(root: &Path, dir: &Path, force: bool) -> Result<()> {
    let mut args = vec!["--git-dir=.git", "worktree", "remove"];
    if force { args.push("--force"); }
    args.push(dir.to_str().context("invalid worktree path")?);
    git(root, &args)?;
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

pub(crate) fn inspect(cwd: &Path, repo: &Path, branch: &str) -> Result<Checkout> {
    inspect_worker(cwd, repo, branch, None)
}

pub(super) fn inspect_local(cwd: &Path, repo: &Path, branch: &str) -> Result<Checkout> {
    inspect_worker(cwd, repo, branch, Some(local_project(repo, repo)?))
}

fn inspect_worker(cwd: &Path, repo: &Path, branch: &str, local_project: Option<LocalProject>) -> Result<Checkout> {
    check_dir(cwd)?;
    check_dir(repo)?;
    ensure!(cwd.join(".git").symlink_metadata()?.is_file(), "expected a linked worktree");
    let (common, own) = metadata_at(cwd, cwd)?;
    if local_project.is_none() {
        let (expected, main) = metadata_at(repo, repo)?;
        ensure!(common == expected && main == expected, "worker belongs to a different repository");
    }
    let head = git(cwd, &["symbolic-ref", "HEAD"])?;
    let directories = [identity(cwd)?, identity(&common)?, identity(&own)?];
    let ws = Checkout {
        branch: head.strip_prefix("refs/heads/").context("invalid worker ref")?.into(),
        cwd: cwd.to_owned(), common, own, repo: repo.to_owned(), directories, local_project,
    };
    ws.validate(branch)?;
    if ws.local_project.is_some() {
        verify_registration(&ws.cwd, &ws.common, &ws.own)?;
    } else {
        verify_backlink(&ws.own, &ws.cwd.join(".git"))?;
    }
    git(&ws.cwd, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    Ok(ws)
}

pub(super) fn pinned(directory: &Path) -> Result<(File, PathBuf)> {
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
        let repo = home.path().join("repo space");
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "init"])?;
        let cwd = target_path("~/worker space", home.path())?;
        git(&repo, &["worktree", "add", "-qb", "test/topic", cwd.to_str().unwrap()])?;
        Ok((home, repo, cwd))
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
    fn only_the_expected_project_and_branch_are_accepted() -> Result<()> {
        let home = Path::new("/home/Linux Laptop");
        let mut req = DeviceWorktree {
            project: "one".into(), branch: "codex/task".into(),
            cwd: device_dir("one", "codex/task")?, repo: "~/Project Files/".into(),
        };
        let (cwd, repo) = req.paths(home)?;
        assert_eq!(repo, home.join("Project Files"));
        req.cwd = cwd.to_str().unwrap().to_owned();
        assert_eq!(req.paths(home)?.0, cwd);
        for wrong in [
            device_dir("one-extra", "codex/task")?, device_dir("one", "codex/task-extra")?,
            format!("{}/../codex-task", req.cwd), format!("{}{}", req.cwd, req.cwd),
            format!("@laptop:{}", req.cwd),
        ] {
            req.cwd = wrong;
            assert!(req.paths(home).is_err());
        }
        Ok(())
    }

    #[test]
    fn local_workers_require_a_distinct_checkout_of_the_mapped_repository() -> Result<()> {
        let (home, main, project) = fixture()?;
        let (_other, _, foreign) = fixture()?;
        let worker = home.path().join("second worker");
        add_local_from_commit(&main, &worker, "second", |_| Ok("main".into()))?;
        inspect_local(&worker, &main, "second")?.recheck()?;
        let checkout = inspect_local(&worker, &project, "second")?;
        checkout.recheck()?;
        assert!(inspect_local(&worker, &foreign, "second").is_err());
        assert!(inspect_local(&foreign, &project, "test/topic").is_err());
        assert!(inspect_local(&project, &project, "test/topic").is_err());
        assert!(inspect_local(&worker, &project, "test/topic").is_err());
        // Device requests cannot supply a local project identity.
        assert!(inspect(&worker, &project, "second").is_err());
        let wire: Checkout = serde_json::from_value(serde_json::to_value(&checkout)?)?;
        assert!(wire.validate("second").is_err());
        // Git still reports the same worker directory through a symlink.
        let alias = home.path().join("worker alias");
        symlink(&checkout.own, &alias)?;
        fs::write(worker.join(".git"), format!("gitdir: {}\n", alias.display()))?;
        assert!(checkout.recheck().is_err());
        Ok(())
    }

    #[test]
    fn refuse_foreign_stale_ambiguous_and_aliased_project_links_before_resolving() -> Result<()> {
        let (home, _, project) = fixture()?;
        let (_other, _, foreign) = fixture()?;
        let (common, own) = metadata_at(&project, &project)?;
        let marker = project.join(".git");
        let original = fs::read(&marker)?;
        let dest = home.path().join("new worker");
        let rejected = || {
            assert!(add_local_from_commit(&project, &dest, "new", |_| panic!("must not resolve")).is_err());
            assert!(!dest.exists());
        };
        fs::copy(foreign.join(".git"), &marker)?;
        rejected();
        let alias = home.path().join("alias");
        symlink(&own, &alias)?;
        fs::write(&marker, format!("gitdir: {}\n", alias.display()))?;
        rejected();
        fs::write(&marker, original)?;
        let backlink = own.join("gitdir");
        let original = fs::read(&backlink)?;
        fs::write(&backlink, format!("{}/missing/.git\n", home.path().display()))?;
        rejected();
        fs::write(&backlink, original)?;
        let duplicate = common.join("worktrees/duplicate");
        fs::create_dir(&duplicate)?;
        fs::copy(backlink, duplicate.join("gitdir"))?;
        rejected();
        Ok(())
    }

    #[test]
    fn recheck_linked_project_identity_after_resolution_and_before_exec() -> Result<()> {
        let (home, main, project) = fixture()?;
        let worker = home.path().join("second worker");
        add_local_from_commit(&main, &worker, "second", |_| Ok("main".into()))?;
        let prepared = inspect_local(&worker, &project, "second")?;
        let dest = home.path().join("new worker");
        let (_, own) = metadata_at(&project, &project)?;
        let retained = home.path().join("retained");
        let result = add_local_from_commit(&project, &dest, "new", |_| {
            // Same paths, branch, common directory and valid backlinks, new inode.
            fs::rename(&own, &retained)?;
            fs::create_dir(&own)?;
            for file in ["HEAD", "gitdir", "commondir"] {
                fs::copy(retained.join(file), own.join(file))?;
            }
            Ok("main".into())
        });
        assert!(result.is_err());
        assert!(!dest.exists());
        inspect_local(&worker, &project, "second")?;
        assert!(prepared.recheck().is_err());
        Ok(())
    }

    #[test]
    fn remove_local_workers_of_main_and_linked_projects() -> Result<()> {
        let (home, main, linked) = fixture()?;
        for (project, branch) in [(&main, "from-main"), (&linked, "from-linked")] {
            let worker = home.path().join(branch);
            add_local_from_commit(project, &worker, branch, |_| Ok("main".into()))?;
            let checkout = inspect_local(&worker, project, branch)?;
            fs::write(worker.join("new.txt"), "unsaved")?;
            assert!(checkout.remove_local(false).is_err(), "dirty worktree is kept");
            assert_eq!(fs::read(worker.join("new.txt"))?, b"unsaved");
            checkout.remove_local(true)?;
            assert!(!worker.exists());
            git(&main, &["rev-parse", "--verify", &format!("refs/heads/{branch}")])?;
            assert!(checkout.remove_local(true).is_err(), "already removed");
            assert!(main.join(".git").is_dir() && linked.join(".git").is_file());
        }
        Ok(())
    }

    #[test]
    fn forced_removal_refuses_devices_and_changed_identities() -> Result<()> {
        let (home, main, project) = fixture()?;
        let (_other, _, foreign) = fixture()?;
        let worker = home.path().join("second worker");
        add_local_from_commit(&main, &worker, "second", |_| Ok("main".into()))?;
        let checkout = inspect_local(&worker, &project, "second")?;
        let refused = || {
            assert!(checkout.remove_local(true).is_err());
            assert!(worker.join(".git").symlink_metadata().is_ok(), "worker is kept");
        };
        // Devices still require the mapped main checkout.
        assert!(remove_worktree(&project, &worker, "second", true).is_err());
        assert!(inspect(&worker, &main, "second")?.remove_local(true).is_err());
        assert!(worker.join(".git").is_file());

        git(&worker, &["switch", "-qc", "other"])?;
        refused();
        git(&worker, &["switch", "-q", "second"])?;

        // Both the worker and the project must keep their own exact links.
        let alias = home.path().join("alias");
        for (dir, own) in [(&worker, &checkout.own), (&project, &metadata_at(&project, &project)?.1)] {
            let marker = dir.join(".git");
            let original = fs::read(&marker)?;
            fs::copy(foreign.join(".git"), &marker)?;
            refused();
            symlink(own, &alias)?;
            fs::write(&marker, format!("gitdir: {}\n", alias.display()))?;
            refused();
            fs::remove_file(&alias)?;
            fs::write(&marker, original)?;

            let backlink = own.join("gitdir");
            let original = fs::read(&backlink)?;
            fs::write(&backlink, format!("{}/missing/.git\n", home.path().display()))?;
            refused();
            fs::write(&backlink, original)?;

            let duplicate = checkout.common.join("worktrees/duplicate");
            fs::create_dir(&duplicate)?;
            for file in ["HEAD", "gitdir", "commondir"] {
                fs::copy(own.join(file), duplicate.join(file))?;
            }
            refused();
            fs::remove_dir_all(duplicate)?;
        }

        // A replacement at the same path is a different project.
        let moved = home.path().join("moved");
        fs::rename(&project, &moved)?;
        refused();
        symlink(&moved, &project)?;
        refused();
        fs::remove_file(&project)?;
        fs::create_dir(&project)?;
        fs::copy(moved.join(".git"), project.join(".git"))?;
        inspect_local(&worker, &project, "second")?;
        refused();
        fs::remove_dir_all(&project)?;
        fs::rename(&moved, &project)?;

        checkout.remove_local(true)?;
        assert!(!worker.exists());
        Ok(())
    }

    #[test]
    fn reject_unsafe_targets_before_resolving_the_base() -> Result<()> {
        let (home, repo, existing) = fixture()?;
        let nested = repo.join("nested");
        fs::create_dir(&nested)?;
        let dest = home.path().join("new/worker");
        let alias = home.path().join("alias");
        symlink(&repo, &alias)?;
        let escaped = alias.join("new/worker");
        for (root, path) in [(&nested, &dest), (&repo, &existing), (&repo, &escaped)] {
            assert!(add_from_commit(root, path, "new", |_| panic!("must not fetch")).is_err());
        }
        assert!(remove_worktree(&nested, &existing, "test/topic", false).is_err());
        assert!(existing.join(".git").is_file());
        assert!(!dest.exists() && !escaped.exists());
        Ok(())
    }

    #[test]
    fn recheck_metadata_after_fetch_before_creating_worktree() -> Result<()> {
        let (home, repo, cwd) = fixture()?;
        let dest = home.path().join("new worker");
        let metadata = repo.join(".git/worktrees");
        let retained = home.path().join("retained metadata");
        let result = add_from_commit(&repo, &dest, "new", |_| {
            fs::rename(&metadata, &retained)?;
            symlink(&retained, &metadata)?;
            Ok("main".to_owned())
        });
        assert!(result.is_err());
        assert!(!dest.exists());
        assert!(cwd.join(".git").is_file());
        Ok(())
    }

    #[test]
    fn refuse_escapes_and_stale_or_replaced_worktrees() -> Result<()> {
        let (home, repo, cwd) = fixture()?;
        let (_other, other, _) = fixture()?;
        let ws = inspect(&cwd, &repo, "test/topic")?;
        let (_guard, pinned) = ws.pin_for_exec(&cwd)?;
        assert_eq!(pinned.canonicalize()?, cwd);
        assert!(inspect(&cwd, &other, "test/topic").is_err());
        assert!(inspect(&cwd, &repo, "main").is_err());
        assert!(inspect(&repo, &repo, "main").is_err());
        assert!(check_destination(&cwd).is_err());
        let alias = home.path().join("alias");
        symlink(home.path(), &alias)?;
        assert!(inspect(&alias.join("worker space"), &repo, "test/topic").is_err());
        assert!(inspect(&cwd, &alias.join("repo space"), "test/topic").is_err());
        assert!(check_destination(&alias.join("new/worker")).is_err());
        symlink(home.path().join("absent"), home.path().join("dangling"))?;
        assert!(check_destination(&home.path().join("dangling")).is_err());
        git(&cwd, &["switch", "-qc", "other"])?;
        assert!(ws.recheck().is_err());
        git(&cwd, &["switch", "-q", "test/topic"])?;
        let original = home.path().join("original");
        fs::rename(&cwd, &original)?;
        fs::create_dir(&cwd)?;
        fs::copy(original.join(".git"), cwd.join(".git"))?;
        assert_eq!(pinned.canonicalize()?, original);
        assert!(ws.pin_for_exec(&cwd).is_err());
        Ok(())
    }
}
