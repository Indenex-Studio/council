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

/// Times Codex may refuse one worker's launch before it stays failed for the user to retry.
pub const MAX_REFUSALS: usize = 12;

fn refusals(items: &[crate::store::Item]) -> usize {
    items.iter().filter(|i| i.kind == "error" && i.text.starts_with(super::cloud_capacity::REFUSED) && !i.text.contains(super::cloud_capacity::PAUSED)).count()
}

/// Whether the queue will start this refused launch again by itself.
pub(super) fn retries(st: &AppState, t: &Thread) -> bool {
    stranded(t) && st.store.items(&t.id, None).map_or(true, |i| refusals(&i) < MAX_REFUSALS)
}

/// Put every refused launch that no monitor owns back in the cloud queue, where the ordinary
/// admission pass starts it once its account has room. Called by the queue's pass under the queue
/// lock, before it reads the queue.
pub(super) async fn requeue_refused(st: &Arc<AppState>, sink: &Sink) {
    let stranded: Vec<Thread> = st.store.threads(None).unwrap_or_default().into_iter().filter(stranded).collect();
    for t in stranded {
        let items = st.store.items(&t.id, None).unwrap_or_default();
        let refusals = refusals(&items);
        if refusals >= MAX_REFUSALS {
            const GAVE_UP: &str = "Codex kept refusing this cloud task";
            let last_refusal = items.iter().rposition(|i| i.kind == "error" && i.text.starts_with(super::cloud_capacity::REFUSED));
            let told = items.iter().enumerate().any(|(n, i)| Some(n) > last_refusal && i.text.starts_with(GAVE_UP));
            if !told {
                super::note(st, sink, &t.id, &format!("{GAVE_UP} ({refusals} times), so Council stopped retrying it. Resume or restart it when Codex has room."));
                // Its coordinator waits for this work: without a word it would wait for good.
                super::coordinator::note(st, sink, &t.project_id, format!("[Council] {GAVE_UP}: thread {} \"{}\" was refused {refusals} times and Council stopped retrying it. Start its work again another way, for example on another account.", t.number, t.title)).await;
            }
            continue;
        }
        let requeued = {
            let registry = st.workers.lock().await;
            !registry.contains_key(&t.id) && st.store.requeue_refused_cloud(&t).unwrap_or(false)
        };
        if !requeued {
            continue;
        }
        if let Err(e) = crate::optimization::admission::retry_refused(st, &t) {
            // A queued thread whose queue entry can't follow would wait forever: leave it failed
            // (stranded again) so the next pass tries the whole move once more.
            eprintln!("council: could not return refused cloud launch {} to the queue: {e:#}", t.number);
            let _ = st.store.unrequeue_refused_cloud(&t.id, t.error.as_deref());
            const STUCK: &str = "Council can't put this refused cloud task back in its queue";
            if !items.iter().any(|i| i.text.starts_with(STUCK)) {
                super::note(st, sink, &t.id, &format!("{STUCK}: {e:#}"));
                super::coordinator::note(st, sink, &t.project_id, format!("[Council] {STUCK}: thread {} \"{}\" ({e:#}). If it doesn't start soon, start its work again in a new worker.", t.number, t.title)).await;
            }
            continue;
        }
        // A fresh launch starts again at generation 0: let the app forget the dead run first.
        super::worker::emit(sink, &t.id, "process", json!({"generation":0,"running":false,"requeued":true}));
        super::note(st, sink, &t.id, if t.error.as_deref().is_some_and(|e| e.contains(super::cloud_capacity::PAUSED)) {
            "The project was paused before this cloud task was sent, so it's back in the cloud queue. It starts after the resume."
        } else {
            "Codex refused this cloud task, so it's back in the cloud queue as the same worker. It starts again when its Codex account has room."
        });
        super::worker::emit(sink, &t.id, "status", json!({"status":"queued","project_id":t.project_id}));
        super::status_changed(st, &t.id, "failed", "queued");
    }
}

/// The patch between the markers in a reply, if any. Code fences around it are dropped.
pub fn extract_patch(text: &str) -> Option<String> {
    let start = text.rfind(PATCH_BEGIN)? + PATCH_BEGIN.len();
    let end = start + text[start..].find(PATCH_END)?;
    // Only the optional fences around the patch go: a fence line inside it is patch content.
    let mut body: Vec<&str> = text[start..end].lines().collect();
    // Before the patch's "From " line, blank lines and fences (indented or not) are wrapping.
    // Remember the indentation of the opening fence: only its matching closing fence is wrapping
    // at the end, since a fence line inside the patch can carry any indentation.
    let mut opening: Option<&str> = None;
    while let Some(l) = body.first().copied() {
        let fence = l.trim_start().starts_with("```");
        if !(fence || l.trim().is_empty()) {
            break;
        }
        if fence {
            opening = Some(&l[..l.len() - l.trim_start().len()]);
        }
        body.remove(0);
    }
    let closing = |l: &str| {
        let text = l.trim_end_matches('\r');
        let fence = text.trim();
        fence.len() >= 3 && fence.chars().all(|c| c == '`') && &text[..text.len() - text.trim_start().len()] == opening.unwrap_or("")
    };
    while body.last().is_some_and(|l| l.trim_end_matches('\r').is_empty()) {
        body.pop();
    }
    if body.last().is_some_and(|l| closing(l)) {
        body.pop();
    }
    while body.last().is_some_and(|l| l.trim_end_matches('\r').is_empty()) {
        body.pop();
    }
    let patch = body.join("\n");
    (patch.starts_with("From ") && patch.contains("diff --git")).then(|| patch + "\n")
}

/// The patch in the worker's latest reply, if that reply came after `after` (ms) and has one.
pub fn latest_patch(st: &AppState, t: &Thread, after: i64) -> Result<Option<String>> {
    let items = st.store.items(&t.id, None)?;
    Ok(items.iter().rev().find(|i| i.kind == "assistant").filter(|i| i.created_at > after).and_then(|i| extract_patch(&i.text)))
}

/// A fetch or push that failed for a reason that may pass (network, sign-in): try the patch again.
#[derive(Debug)]
pub struct Transient(pub String);
impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Transient {}

/// A git network failure: transient (network, sign-in) unless GitHub definitively refused it.
fn classify(what: &str, e: &anyhow::Error) -> anyhow::Error {
    let detail = e.to_string().lines().last().unwrap_or_default().to_string();
    let lower = detail.to_ascii_lowercase();
    let message = format!("{what}: {detail}");
    let permanent = ["rejected", "non-fast-forward", "protected", "denied", "not found", "couldn't find remote ref", "fetch first"]
        .iter()
        .any(|p| lower.contains(p));
    if permanent { anyhow::anyhow!(message) } else { anyhow::Error::new(Transient(message)) }
}

/// The project's local repository's `origin` is the project's GitHub repository.
fn check_origin(repo: &Path, github: &str) -> Result<()> {
    // The configured URL, as written (before any insteadOf rewriting).
    let url = git::git(repo, &["config", "--get", "remote.origin.url"])?.trim().to_ascii_lowercase();
    let want = github.to_ascii_lowercase();
    let ok = [format!("https://github.com/{want}"), format!("git@github.com:{want}"), format!("ssh://git@github.com/{want}")]
        .iter()
        .any(|u| url == *u || url == format!("{u}.git"));
    ensure!(ok, "The local repository's origin isn't {github} on GitHub, so Council won't push the patch there");
    Ok(())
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
    // A push Council makes on its own, like every other: never with "Ask before changing GitHub" on.
    ensure!(!st.settings().github_confirm_writes, "Council asks before writing to GitHub (Settings), so it doesn't push a cloud patch by itself");
    let repo = Path::new(project.repo_path.as_deref().context("Applying a cloud patch needs the project's local repository (Project → Settings)")?);
    ensure!(crate::devices::split(&repo.to_string_lossy()).is_none(), "Cloud patches are applied only in a repository on this computer");
    check_origin(repo, project.github_repo.as_deref().context("The project isn't on GitHub")?)?;
    let branch = t.branch.as_deref().context("Missing branch")?;
    let base = t.base.as_deref().context("Missing base")?;
    let refs = format!("refs/council/publish/{}", t.id);
    // Fetch from and push to the project's GitHub URL itself, never whatever `origin` (or a
    // pushurl or pushInsteadOf) points at.
    let url = format!("https://github.com/{}.git", project.github_repo.as_deref().unwrap_or_default());
    let fetch = |src: &str| git::git(repo, &["fetch", "--quiet", "--no-tags", "--recurse-submodules=no", &url, &format!("+refs/heads/{src}:{refs}/start")])
        .map_err(|e| classify("Couldn't fetch from GitHub", &e));
    let start = match onto {
        Some(head) => {
            fetch(branch)?;
            let fetched = git::git(repo, &["rev-parse", "--verify", &format!("{refs}/start^{{commit}}")])?.trim().to_string();
            ensure!(fetched == head, "The branch moved on GitHub since it was reviewed");
            fetched
        }
        None => {
            fetch(base)?;
            git::git(repo, &["rev-parse", "--verify", &format!("{refs}/start^{{commit}}")])?.trim().to_string()
        }
    };
    let dir = scratch(st, &t.id);
    let result = (|| -> Result<String> {
        clear(repo, &dir);
        std::fs::create_dir_all(dir.parent().context("Bad scratch path")?)?;
        // Never run the repository's hooks on worker-authored commits.
        git::git(repo, &["-c", "core.hooksPath=/dev/null", "worktree", "add", "--quiet", "--detach", dir.to_str().context("Bad path")?, &start])?;
        let file = dir.with_extension("patch");
        std::fs::write(&file, patch)?;
        let file = file.to_str().context("Bad path")?;
        let mut args = vec!["-c", "core.hooksPath=/dev/null", "-c", "commit.gpgSign=false"];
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
        git::git(repo, &["-c", "core.hooksPath=/dev/null", "push", "--quiet", "--no-verify", "--no-follow-tags", "--recurse-submodules=no", &url, &format!("{head}:refs/heads/{branch}")])
            .map_err(|e| classify("Couldn't push to GitHub", &e))?;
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
        // Fence lines inside the patch (context in a Markdown file) are patch content.
        let fenced = "From 1234 Mon Sep 17 00:00:00 2001\nSubject: [PATCH] x\n\ndiff --git a/README.md b/README.md\n@@ -1,3 +1,3 @@\n ```python\n-a\n+b\n ```\n";
        let reply = format!("{PATCH_BEGIN}\n```\n{fenced}```\n{PATCH_END}");
        assert_eq!(extract_patch(&reply).as_deref(), Some(fenced));
        // A --no-signature patch ending in an indented fence context line keeps it.
        let listed = "From 1234 Mon Sep 17 00:00:00 2001\nSubject: [PATCH] x\n\ndiff --git a/README.md b/README.md\n@@ -1,3 +1,3 @@\n    ```python\n-a\n+b\n    ```\n";
        assert_eq!(extract_patch(&format!("{PATCH_BEGIN}\n{listed}{PATCH_END}")).as_deref(), Some(listed));
        assert_eq!(extract_patch(&format!("{PATCH_BEGIN}\n```diff\n{listed}```\n{PATCH_END}")).as_deref(), Some(listed));
        // Indented outer fences are wrapping too.
        let reply = format!("{PATCH_BEGIN}\n  ```diff\n{fenced}  ```\n{PATCH_END}");
        assert_eq!(extract_patch(&reply).as_deref(), Some(fenced));
        assert_ne!(key("a"), key("b"));
    }
}
