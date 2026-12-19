//! An SSH failure cannot distinguish a rejected request from a lost reply.
//! Reconcile with the remote repository before starting or removing a worker.
use crate::devices::{self, DeviceConfig};
use crate::projects::git::valid_sha;
use crate::store::{Store, Thread};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};

pub(crate) struct Target {
    device: DeviceConfig,
    repo: String,
    common: String,
    dir: String,
    branch: String,
    base: String,
    pin: String,
}

fn root(thread: &Thread) -> String {
    format!("~/.local/share/council/device-worktrees/{}/{}/", thread.project_id, thread.id)
}

pub(crate) fn plan(d: &DeviceConfig, thread: &Thread, branch: String, base: String, pin: String) -> Result<Target> {
    let repo = devices::repo_on(d, &thread.project_id)?;
    let common = devices::git_on(d, &repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    Target::new(d, thread, repo, common.trim().into(), branch, base, pin)
}

impl Target {
    fn new(d: &DeviceConfig, thread: &Thread, repo: String, common: String, branch: String, base: String, pin: String) -> Result<Self> {
        ensure!(valid_sha(&pin) && common.starts_with('/'), "Invalid device repository or commit");
        // Bind the stored destination to the specific device and checkout. A
        // changed Settings mapping must never redirect a pending operation.
        let key = Sha256::digest(format!("{}\0{common}\0{branch}\0{pin}", d.host).as_bytes());
        let dir = format!("{}{key:x}", root(thread));
        Ok(Self { device: d.clone(), repo, common, dir, branch, base, pin })
    }

    fn verify_saved(&self, thread: &Thread) -> Result<()> {
        let path = devices::remote_path(&self.device.name, &self.dir);
        ensure!(thread.worktree_path.as_deref() == Some(path.as_str()), "Device or project repository changed since setup");
        Ok(())
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        devices::git_on(&self.device, &self.repo, args)
    }

    pub(super) fn create(&self, store: &Store, thread: &Thread) -> Result<()> {
        self.create_with(store, thread, &|args| self.git(args))
    }

    fn create_with(&self, store: &Store, thread: &Thread, git: &impl Fn(&[&str]) -> Result<String>) -> Result<()> {
        let path = devices::remote_path(&self.device.name, &self.dir);
        store.plan_device_worktree(&thread.id, &path, &self.branch, &self.base, &self.pin)?;
        if let Err(e) = self.add(git) {
            let message = format!("Thread {} saved {} at {path}. Creation could not be confirmed. Resume this thread to check the device. {e:#}", thread.number, self.branch);
            store.set_thread_status(&thread.id, "failed", Some(&message))?;
            anyhow::bail!("{message}");
        }
        Ok(())
    }

    fn add(&self, git: &impl Fn(&[&str]) -> Result<String>) -> Result<()> {
        // Never reuse an existing branch or override a locked or occupied path.
        git(&["worktree", "add", "-q", "-b", &self.branch, &self.dir, &self.pin])?;
        ensure!(self.registered(git)?, "New worktree was not registered");
        Ok(())
    }

    /// Only a successful listing can establish absence. An identity mismatch,
    /// incomplete checkout or transport error must stop the retry.
    fn registered(&self, git: &impl Fn(&[&str]) -> Result<String>) -> Result<bool> {
        let list = git(&["worktree", "list", "--porcelain", "-z"])?;
        ensure!(list.starts_with("worktree ") && list.ends_with("\0\0"), "Incomplete worktree list");
        let suffix = self.dir.strip_prefix('~').context("Expected a home-relative device path")?;
        let expected = format!("branch refs/heads/{}", self.branch);
        for record in list.split("\0\0") {
            let mut fields = record.split('\0');
            let Some(path) = fields.next().and_then(|line| line.strip_prefix("worktree ")) else { continue };
            let matches_branch = fields.any(|line| line == expected);
            if !path.ends_with(suffix) {
                ensure!(!matches_branch, "Worker branch is checked out elsewhere");
                continue;
            }
            ensure!(matches_branch, "Device folder belongs to another branch");
            // Run from the project repo with -C. The device runner creates its
            // cwd if missing, which would turn a missing target into a folder.
            let info = git(&["-C", &self.dir, "rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir", "--symbolic-full-name", "HEAD"])?;
            let mut lines = info.lines();
            let branch = format!("refs/heads/{}", self.branch);
            ensure!(lines.next() == Some(path) && lines.next() == Some(self.common.as_str()) &&
                lines.next() == Some(branch.as_str()) && lines.next().is_none(), "Device checkout identity changed");
            git(&["-C", &self.dir, "merge-base", "--is-ancestor", &self.pin, "HEAD"])?;
            // A branch created independently at a later descendant is not this
            // launch. Check the original creation entry if the worktree advanced.
            if !record.split('\0').any(|line| line == format!("HEAD {}", self.pin)) {
                let log = git(&["reflog", "show", "--format=%H %gs", &branch])?;
                let expected = format!("{} branch: Created from {}", self.pin, self.pin);
                ensure!(log.lines().last() == Some(expected.as_str()), "Unconfirmed device branch creation");
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn retry(&self, git: &impl Fn(&[&str]) -> Result<String>) -> Result<()> {
        if !self.registered(git)? {
            self.add(git)?;
        }
        Ok(())
    }
}

fn saved(thread: &Thread, name: &str, dir: &str) -> Result<Target> {
    let d = devices::get(name)?;
    let branch = thread.branch.clone().context("Missing device branch")?;
    let base = thread.base.clone().context("Missing device base")?;
    let pin = thread.start_sha.clone().context("Missing device launch commit")?;
    let target = plan(&d, thread, branch, base, pin)?;
    target.verify_saved(thread)?;
    ensure!(target.dir == dir, "Unexpected device target");
    Ok(target)
}

pub(super) fn reconcile(thread: &Thread, name: &str, dir: &str) -> Result<()> {
    let target = saved(thread, name, dir)?;
    target.retry(&|args| target.git(args))
}

pub(crate) fn verify_removal(thread: &Thread, name: &str, dir: &str) -> Result<DeviceConfig> {
    if thread.started_at.is_some() && !dir.starts_with(&root(thread)) {
        return devices::get(name); // Existing workers from before per-thread device folders.
    }
    let target = saved(thread, name, dir)?;
    ensure!(target.registered(&|args| target.git(args))?, "Device worktree is missing");
    Ok(target.device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::git::{git, head_sha, tests::temp_repo};
    use crate::store::ProjectInput;
    use std::cell::Cell;

    #[test]
    fn disconnect_during_add_reconciles_only_the_saved_device_worktree() {
        for lost_ack in [true, false] {
            let store = Store::in_memory().unwrap();
            let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
            let thread = store.create_thread(&p.id, "Fix", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
            let fixture = temp_repo();
            let repo = fixture.path().canonicalize().unwrap();
            let tmp_home = tempfile::tempdir().unwrap();
            let home = tmp_home.path().canonicalize().unwrap();
            let pin = head_sha(&repo).unwrap();
            let device = DeviceConfig { name: "fake".into(), host: "fixture".into(), ..Default::default() };
            let target = Target::new(&device, &thread, repo.to_string_lossy().into_owned(),
                repo.join(".git").to_string_lossy().into_owned(), "worker".into(), "main".into(), pin.clone()).unwrap();
            let path = devices::remote_path(&device.name, &target.dir);
            let wt = home.join(target.dir.strip_prefix("~/").unwrap());
            let adds = Cell::new(0);
            // Emulate the node's home expansion and execute Git only in the fixture.
            let fake = |args: &[&str]| -> Result<String> {
                let add = args.starts_with(&["worktree", "add"]);
                if add {
                    let saved = store.thread(&thread.id)?;
                    assert_eq!(saved.worktree_path.as_deref(), Some(path.as_str()));
                    assert_eq!(saved.start_sha.as_deref(), Some(pin.as_str()));
                    assert_eq!(saved.branch.as_deref(), Some("worker"));
                    adds.set(adds.get() + 1);
                    if !lost_ack && adds.get() == 1 {
                        anyhow::bail!("disconnected before executing add");
                    }
                }
                let args: Vec<_> = args.iter().map(|a| if *a == target.dir.as_str() { wt.to_str().unwrap() } else { *a }).collect();
                let output = git(&repo, &args)?;
                if add && lost_ack && adds.get() == 1 {
                    anyhow::bail!("device disconnected after creation before ACK");
                }
                Ok(output)
            };
            assert!(target.create_with(&store, &thread, &fake).is_err());
            let failed = store.thread(&thread.id).unwrap();
            assert_eq!(failed.status, "failed");
            assert!(failed.started_at.is_none());
            assert_eq!(wt.is_dir(), lost_ack);
            target.verify_saved(&failed).unwrap();
            let other = DeviceConfig { host: "different-host".into(), ..device.clone() };
            let wrong = Target::new(&other, &failed, target.repo.clone(), target.common.clone(),
                target.branch.clone(), target.base.clone(), target.pin.clone()).unwrap();
            assert!(wrong.verify_saved(&failed).is_err());
            if lost_ack {
                std::fs::write(wt.join("keep"), "untouched").unwrap();
                git(&wt, &["commit", "--allow-empty", "-qm", "work before retry"]).unwrap();
            }
            git(&repo, &["commit", "--allow-empty", "-qm", "base moved"]).unwrap();
            assert!(target.retry(&|_| anyhow::bail!("still offline")).is_err());
            target.retry(&fake).unwrap();
            target.retry(&fake).unwrap();
            assert_eq!(adds.get(), if lost_ack { 1 } else { 2 });
            if lost_ack {
                assert_eq!(std::fs::read_to_string(wt.join("keep")).unwrap(), "untouched");
                assert_ne!(head_sha(&wt).unwrap(), pin);
            } else {
                assert_eq!(head_sha(&wt).unwrap(), pin);
            }
            // A branch substitution must neither be adopted nor removed on retry.
            git(&wt, &["checkout", "-qb", "unrelated"]).unwrap();
            std::fs::write(wt.join("other-work"), "unrelated").unwrap();
            assert!(target.retry(&fake).is_err());
            assert!(target.registered(&fake).is_err());
            assert_eq!(std::fs::read_to_string(wt.join("other-work")).unwrap(), "unrelated");
            assert_eq!(adds.get(), if lost_ack { 1 } else { 2 });
        }
    }
}
