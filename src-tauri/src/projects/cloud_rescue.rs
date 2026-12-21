//! Getting Codex cloud work unstuck, in the cloud. Local is a last resort, so nothing here moves
//! work to this computer.
//!
//! * A cloud worker whose task Codex never created (refused at launch, see `cloud_capacity`) goes
//!   back into the cloud queue as the *same* worker: same thread, branch, task and dependencies,
//!   so the work waiting on it still starts when it is done. It launches again once its account's
//!   cooldown has passed and it has room under the running-task limit.
//! * Codex cloud environments often can't push to GitHub, so a finished task's branch never gets
//!   there and its work can't be reviewed. Each cloud task is told to end its reply with its work
//!   as a patch when it can't push. Council applies that patch here, on top of the branch's base
//!   (or its last pushed commit), in a throwaway worktree, and pushes the branch itself. Only git
//!   runs here, never the work.
use super::{git, AppState, Project, Sink, Thread};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PATCH_BEGIN: &str = "COUNCIL-PATCH-BEGIN";
pub const PATCH_END: &str = "COUNCIL-PATCH-END";

/// What a cloud task is told about the patch fallback (its brief, push requests, corrections).
pub fn patch_help(since: &str) -> String {
    format!(
        "If this environment can't push to GitHub (no credentials or no network), don't keep retrying: commit your work and end your reply with it as a patch, exactly between these two lines:\n{PATCH_BEGIN}\n<the output of `git format-patch --stdout {since}`>\n{PATCH_END}\nCouncil applies that patch on this computer and pushes the branch for you."
    )
}

/// A Codex cloud worker whose task Codex never created, so nothing of it exists in the cloud yet.
pub fn stranded(t: &Thread) -> bool {
    t.kind == "worker"
        && t.cloud
        && t.backend == "codex"
        && t.status == "failed"
        && t.session_id.is_none()
        && t.branch.is_some()
        && t.base.is_some()
        && !t.visual
        && matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push")
        && super::cloud_capacity::never_created(t.error.as_deref())
}

/// Put every refused launch that no monitor owns back in the cloud queue. Called by the queue's
/// pass under the queue lock, before it reads the queue. Returns the workers put back.
pub(super) async fn requeue_refused(st: &Arc<AppState>, sink: &Sink) -> Vec<Thread> {
    let stranded: Vec<Thread> = st.store.threads(None).unwrap_or_default().into_iter().filter(stranded).collect();
    let mut out = vec![];
    for t in stranded {
        let requeued = {
            let registry = st.workers.lock().await;
            !registry.contains_key(&t.id) && st.store.requeue_refused_cloud(&t).unwrap_or(false)
        };
        if !requeued {
            continue;
        }
        let why = t.error.as_deref().unwrap_or_default().lines().next().unwrap_or_default().to_string();
        super::note(st, sink, &t.id, &format!("{why}\nIt's back in the cloud queue as the same worker and starts again when its Codex account has room."));
        super::worker::emit(sink, &t.id, "status", json!({"status":"queued","generation":0,"project_id":t.project_id}));
        super::status_changed(st, &t.id, "failed", "queued");
        if let Ok(saved) = st.store.thread(&t.id) {
            out.push(saved);
        }
    }
    out
}

/// The patch between the markers in a reply, if any. Code fences around it are dropped.
pub fn extract_patch(text: &str) -> Option<String> {
    let start = text.rfind(PATCH_BEGIN)? + PATCH_BEGIN.len();
    let end = start + text[start..].find(PATCH_END)?;
    let body: Vec<&str> = text[start..end].lines().filter(|l| !l.trim_start().starts_with("```")).collect();
    let patch = body.join("\n").trim().to_string();
    (patch.starts_with("From ") && patch.contains("diff --git")).then(|| patch + "\n")
}

/// The patch in the worker's latest reply, if that reply has one.
pub fn latest_patch(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let items = st.store.items(&t.id, None)?;
    Ok(items.iter().rev().find(|i| i.kind == "assistant").and_then(|i| extract_patch(&i.text)))
}

/// A short stable key for a patch, so each one is applied once.
pub fn key(patch: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(patch.as_bytes());
    format!("patch:{:x}", digest)[..22].to_string()
}

/// Apply `patch` (git format-patch output) on top of the branch's last pushed commit `onto`, or
/// on its base on GitHub when it isn't there yet, and push the result to the branch. Never forces:
/// the push fails if the branch moved. Returns the pushed commit.
pub fn push_patch(st: &AppState, project: &Project, t: &Thread, patch: &str, onto: Option<&str>) -> Result<String> {
    let repo = Path::new(project.repo_path.as_deref().context("Applying a cloud patch needs the project's local repository (Project → Settings)")?);
    let branch = t.branch.as_deref().context("Missing branch")?;
    let base = t.base.as_deref().context("Missing base")?;
    let refs = format!("refs/council/publish/{}", t.id);
    let start = match onto {
        Some(head) => {
            git::git(repo, &["fetch", "--quiet", "--no-tags", "origin", &format!("+refs/heads/{branch}:{refs}/start")])?;
            let fetched = git::git(repo, &["rev-parse", "--verify", &format!("{refs}/start^{{commit}}")])?.trim().to_string();
            ensure!(fetched == head, "The branch moved on GitHub since it was reviewed");
            fetched
        }
        None => {
            git::git(repo, &["fetch", "--quiet", "--no-tags", "origin", &format!("+refs/heads/{base}:{refs}/start")])?;
            git::git(repo, &["rev-parse", "--verify", &format!("{refs}/start^{{commit}}")])?.trim().to_string()
        }
    };
    let dir = scratch(st, &t.id);
    let result = (|| -> Result<String> {
        clear(repo, &dir);
        std::fs::create_dir_all(dir.parent().context("Bad scratch path")?)?;
        git::git(repo, &["worktree", "add", "--quiet", "--detach", dir.to_str().context("Bad path")?, &start])?;
        let file = dir.with_extension("patch");
        std::fs::write(&file, patch)?;
        let file = file.to_str().context("Bad path")?;
        let mut args = vec!["-c", "core.hooksPath=/dev/null"];
        if git::git(&dir, &["config", "user.email"]).is_err() {
            args.extend(["-c", "user.name=Council", "-c", "user.email=council@localhost"]);
        }
        args.extend(["am", "--quiet", "--3way", file]);
        if let Err(e) = git::git(&dir, &args) {
            let _ = git::git(&dir, &["am", "--abort"]);
            bail!("The patch doesn't apply: {}", e.to_string().lines().last().unwrap_or_default());
        }
        let head = git::git(&dir, &["rev-parse", "HEAD"])?.trim().to_string();
        ensure!(head != start, "The patch has no commits");
        git::git(repo, &["push", "--quiet", "origin", &format!("{head}:refs/heads/{branch}")])?;
        Ok(head)
    })();
    clear(repo, &dir);
    let _ = std::fs::remove_file(dir.with_extension("patch"));
    let _ = git::git(repo, &["update-ref", "-d", &format!("{refs}/start")]);
    result
}

fn scratch(st: &AppState, id: &str) -> PathBuf {
    st.paths.data.join("cloud-patches").join(id)
}

fn clear(repo: &Path, dir: &Path) {
    if dir.exists() {
        if let Some(d) = dir.to_str() {
            let _ = git::git(repo, &["worktree", "remove", "--force", d]);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
    let _ = git::git(repo, &["worktree", "prune"]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_is_read_from_between_the_markers_only() {
        let patch = "From 1234 Mon Sep 17 00:00:00 2001\nSubject: [PATCH] x\n\ndiff --git a/a b/a\n";
        let reply = format!("Done.\n{PATCH_BEGIN}\n```diff\n{patch}```\n{PATCH_END}\nBye");
        assert_eq!(extract_patch(&reply).as_deref(), Some(patch));
        assert_eq!(extract_patch("no patch here"), None);
        assert_eq!(extract_patch(&format!("{PATCH_BEGIN}\nnot a patch\n{PATCH_END}")), None);
        assert_eq!(extract_patch(&format!("{PATCH_BEGIN}\n{patch}")), None, "unterminated");
        assert_ne!(key("a"), key("b"));
    }
}
