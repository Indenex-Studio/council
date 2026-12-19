//! Keep created worktrees recoverable even if the target goes offline during setup.

use super::git;
use crate::store::{Store, Thread};
use anyhow::{ensure, Result};
use std::path::Path;

pub(super) mod device;

pub(super) enum Folder {
    Device(device::Target),
    Scratch(String),
    Git { path: String, branch: String, base: String },
}

/// Only a failure before creation can discard the placeholder thread. Persist the
/// target first so a failed HEAD probe leaves the same thread available to resume.
pub(super) fn attach(store: &Store, thread: &Thread, setup: Result<Folder>, head: impl FnOnce(&Path) -> Result<String>) -> Result<()> {
    let (path, branch, base) = match setup {
        Err(e) => {
            store.delete_thread(&thread.id)?;
            return Err(e);
        }
        Ok(Folder::Device(target)) => return target.create(store, thread),
        Ok(Folder::Scratch(path)) => return store.set_thread_worktree(&thread.id, &path, None, None),
        Ok(Folder::Git { path, branch, base }) => (path, branch, base),
    };
    let result = store.set_thread_worktree(&thread.id, &path, Some(&branch), Some(&base))
        .and_then(|_| head(Path::new(&path)))
        .and_then(|sha| store.record_thread_start(&thread.id, &sha));
    if let Err(e) = result {
        let message = format!("Thread {} kept branch {branch} at {path}. Could not record the starting commit. Resume this thread when the folder is available. {e:#}", thread.number);
        store.set_thread_status(&thread.id, "failed", Some(&message))?;
        anyhow::bail!("{message}");
    }
    Ok(())
}

/// Recovery before the first launch only. Never use a later HEAD as the starting
/// commit. With no creation record, keep the boundary unknown.
pub(super) fn first_message(store: &Store, thread: &Thread, message: Option<String>) -> Result<Option<String>> {
    first_message_with(store, thread, message, device::reconcile)
}

fn first_message_with(
    store: &Store, thread: &Thread, message: Option<String>,
    reconcile: impl FnOnce(&Thread, &str, &str) -> Result<()>,
) -> Result<Option<String>> {
    if thread.cloud || thread.kind != "worker" || device::established(thread) {
        return Ok(message);
    }
    let path = thread.worktree_path.as_deref().ok_or_else(|| anyhow::anyhow!("Missing worker folder"))?;
    if let Some((name, dir)) = crate::devices::split(path) {
        reconcile(thread, name, dir)?;
    } else if let Some(branch) = &thread.branch {
        recover_local(store, thread, Path::new(path), branch)?;
    }
    // Session creation can precede the first payload. Conversely a failed
    // write may have delivered it without a session or acknowledgement.
    if thread.dispatch_attempted {
        return Ok(message);
    }
    Ok(Some(match message {
        Some(extra) => format!("{}\n\nFollow-up:\n{extra}", thread.task),
        None => thread.task.clone(),
    }))
}

/// Repeat against the exact target in the prepared command, after async
/// setup and again before the first payload. Never re-resolve a device name.
pub(super) fn validate_execution(thread: &Thread, spec: &crate::backends::LaunchSpec) -> Result<()> {
    ensure!(spec.branch == thread.branch, "Worker branch changed during preparation");
    if let Some(remote) = &spec.remote {
        return device::verify_execution(thread, remote);
    }
    let path = thread.worktree_path.as_deref().ok_or_else(|| anyhow::anyhow!("Missing worker folder"))?;
    ensure!(crate::devices::split(path).is_none() && spec.cwd == Path::new(path), "Worker target changed during preparation");
    validate_queued(thread)
}

/// Dequeue must inspect the saved checkout without recreating it.
pub(super) fn validate_queued(thread: &Thread) -> Result<()> {
    let path = thread.worktree_path.as_deref().ok_or_else(|| anyhow::anyhow!("Missing queued worker folder"))?;
    if crate::devices::split(path).is_some() {
        return device::validate_queued(thread);
    }
    if let Some(branch) = &thread.branch {
        let wt = Path::new(path);
        ensure!(git::repo_root(wt)?.canonicalize()? == wt.canonicalize()?, "Queued worker folder is no longer a worktree");
        ensure!(git::current_branch(wt)? == branch.as_str(), "Queued worker checkout is no longer on {branch}");
    }
    Ok(())
}

fn recover_local(store: &Store, thread: &Thread, wt: &Path, branch: &str) -> Result<()> {
    ensure!(git::current_branch(wt)? == branch, "Worker checkout is no longer on {branch}");
    if thread.start_sha.is_none() {
        let reference = format!("refs/heads/{branch}");
        let log = git::git(wt, &["reflog", "show", "--format=%H %gs", &reference])?;
        if let Some((sha, action)) = log.lines().last().and_then(|line| line.split_once(' ')) {
            if action.starts_with("branch: Created from ") && git::valid_sha(sha) {
                git::git(wt, &["merge-base", "--is-ancestor", sha, "HEAD"])?;
                store.record_thread_start(&thread.id, sha)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ProjectInput;

    fn worker(store: &Store) -> Thread {
        let project = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        store.create_thread(&project.id, "Fix", "original task", "codex", "a", None, "edit_in_worktree", "user").unwrap()
    }

    #[test]
    fn failed_head_probe_keeps_worktree_and_recovers_creation_commit() {
        let store = Store::in_memory().unwrap();
        let t = worker(&store);
        let repo = git::tests::temp_repo();
        let wt = repo.path().join("worker");
        git::add_worktree(repo.path(), &wt, "worker", "main").unwrap();
        let start = git::head_sha(&wt).unwrap();
        std::fs::write(wt.join("new.txt"), "keep me").unwrap();
        let path = wt.to_string_lossy().into_owned();
        let folder = Folder::Git { path: path.clone(), branch: "worker".into(), base: "main".into() };
        let result = attach(&store, &t, Ok(folder), |_| {
            assert_eq!(store.thread(&t.id)?.worktree_path.as_deref(), Some(path.as_str()));
            anyhow::bail!("fixture probe failed")
        });
        assert!(result.is_err());
        let failed = store.thread(&t.id).unwrap();
        assert_eq!(failed.status, "failed");
        assert!(failed.error.as_deref().unwrap().contains("fixture probe failed"));
        assert_eq!((failed.branch.as_deref(), failed.base.as_deref()), (Some("worker"), Some("main")));
        assert!(failed.start_sha.is_none() && failed.started_at.is_none());
        assert_eq!(std::fs::read_to_string(wt.join("new.txt")).unwrap(), "keep me");
        git::git(&wt, &["commit", "--allow-empty", "-qm", "later work"]).unwrap();
        let first = first_message(&store, &failed, Some("extra".into())).unwrap().unwrap();
        assert!(first.contains("original task") && first.ends_with("extra"));
        let pending = store.thread(&t.id).unwrap();
        assert_eq!(pending.start_sha.as_deref(), Some(start.as_str()));
        assert_eq!(first_message(&store, &pending, None).unwrap().as_deref(), Some("original task"));
        store.set_thread_started(&t.id).unwrap();
        let retry = store.thread(&t.id).unwrap();
        assert_eq!(retry.start_sha, Some(start));
        assert!(retry.started_at.is_some());
        assert_eq!(first_message(&store, &retry, None).unwrap(), None);
    }

    #[test]
    fn session_before_send_recovers_task_but_uncertain_dispatch_only_sends_followup() {
        let store = Store::in_memory().unwrap();
        let t = worker(&store);
        store.plan_device_worktree(&t.id, "@fake:~/fixture", "worker", "main", &"1".repeat(40)).unwrap().finish_setup(&store, None).unwrap();
        store.set_thread_session(&t.id, Some("empty-session")).unwrap();
        store.set_thread_status(&t.id, "failed", Some("failed before write")).unwrap();
        let retry = |msg: Option<String>, ready: bool| {
            let row = store.thread(&t.id)?;
            first_message_with(&store, &row, msg, |_, _, _| {
                ensure!(ready, "checkout damaged");
                Ok(())
            })
        };
        assert!(retry(None, false).is_err());
        assert_eq!(retry(None, true).unwrap().as_deref(), Some("original task"));
        let launch = store.begin_local_launch(&store.thread(&t.id).unwrap()).unwrap();
        launch.confirm(&store).unwrap();
        assert!(store.thread(&t.id).unwrap().started_at.is_none());
        launch.reserve_first(&store).unwrap();
        store.set_thread_session(&t.id, None).unwrap();
        assert!(retry(None, false).is_err());
        assert_eq!(retry(None, true).unwrap(), None);
        assert_eq!(retry(Some("follow-up".into()), true).unwrap().as_deref(), Some("follow-up"));
        launch.confirm(&store).unwrap();
        assert!(store.thread(&t.id).unwrap().started_at.is_some());
        assert_eq!(retry(None, false).unwrap(), None);
    }

    #[test]
    fn disconnected_device_preserves_target_without_contacting_it() {
        let store = Store::in_memory().unwrap();
        let t = worker(&store);
        let target = "@fixture:~/work/worker";
        let folder = Folder::Git { path: target.into(), branch: "worker".into(), base: "main".into() };
        assert!(attach(&store, &t, Ok(folder), |path| {
            assert_eq!(path, Path::new(target));
            anyhow::bail!("fixture offline")
        }).is_err());
        let failed = store.thread(&t.id).unwrap();
        assert_eq!(failed.worktree_path.as_deref(), Some(target));
        assert_eq!(failed.status, "failed");
        assert!(failed.start_sha.is_none());
    }
}
