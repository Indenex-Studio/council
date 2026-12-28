//! Cloud overflow (opt-in, Settings → Workers, `cloud_overflow`). When every local worker slot is
//! busy, the queue moves waiting work to a Codex cloud worker instead of letting it wait, as long
//! as a Codex account has room for it (`cloud_overflow_limit` cloud tasks at once, not at a usage
//! limit, allowed by routing policy).
//!
//! Only plain work that has never run moves: a writable worker on this computer with no model,
//! routing pin or device of its own, not graphical, not a review, whose project is on GitHub and
//! whose worktree is still untouched. It keeps its identity, branch, task, dependencies and place
//! in the queue; only its runner changes, so dependents, autonomous handoffs (cloud work is
//! reviewed on this computer) and the coordinator see the same worker. Once moved it stays in the
//! cloud. Off, nothing here runs and the queue behaves exactly as before.

use super::{coordinator, dispatch, git, note, status, worker, AppState, Sink, Thread};
use crate::backends::{Account, BackendKind};
use crate::orchestration::review_host;
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_LIMIT: u32 = 2;

/// Codex cloud tasks on this account that are starting, running or waiting to start.
fn cloud_load(st: &AppState, account: &str) -> usize {
    st.store
        .threads(None)
        .unwrap_or_default()
        .iter()
        .filter(|t| {
            t.kind == "worker"
                && t.cloud
                && t.backend == "codex"
                && t.account_id.as_deref() == Some(account)
                && (status::RUNNING.contains(&t.status.as_str())
                    || matches!(t.status.as_str(), "queued" | "cloud_pending"))
        })
        .count()
}

/// Why this worker can't move, or None when it can (before choosing an account).
fn unsuitable(st: &AppState, t: &Thread) -> Result<Option<&'static str>> {
    if t.kind != "worker" || t.cloud || t.status != "queued" || t.generation != 0 || t.session_id.is_some() {
        return Ok(Some("not a new local worker"));
    }
    if review_host::assigned(t) || t.created_by == review_host::OWNER_REVIEW {
        return Ok(Some("reviews run on this computer"));
    }
    if t.visual {
        return Ok(Some("graphical work is placed when it starts (cloud first), not moved"));
    }
    if t.model.is_some() {
        return Ok(Some("a model was chosen for it"));
    }
    if !matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push") {
        return Ok(Some("read-only work can't be enforced in the cloud"));
    }
    let facts = dispatch::facts(&st.store, &t.id)?;
    // Work that needs this computer (a GPU, art software, local hardware) never moves.
    let request = json!({"title": t.title, "task": super::player_reports::without_report(&t.task), "task_kind": facts["task_kind"]});
    if super::placement::local_only(&request).is_some() {
        return Ok(Some("it needs this computer"));
    }
    if facts["review_of"].is_string()
        || matches!(facts["task_kind"].as_str(), Some("review" | "code_review" | "design_review"))
    {
        return Ok(Some("reviews run on this computer"));
    }
    let project = st.store.project(&t.project_id)?;
    if project.github_repo.is_none() || project.repo_path.is_none() {
        return Ok(Some("the project isn't on GitHub"));
    }
    let (Some(branch), Some(base), Some(wt)) = (t.branch.as_deref(), t.base.as_deref(), t.worktree_path.as_deref()) else {
        return Ok(Some("no branch of its own"));
    };
    if crate::devices::split(wt).is_some() {
        return Ok(Some("it runs on another computer"));
    }
    // Never strand local work: the worktree must be exactly its base.
    if project.base_branch.as_deref().unwrap_or("main") != base {
        return Ok(Some("the project's base branch changed"));
    }
    let wt = Path::new(wt);
    if !wt.exists() {
        return Ok(Some("its worktree is missing"));
    }
    let d = git::delivery(wt, branch, base)?;
    if d.uncommitted || d.commits > 0 {
        return Ok(Some("its worktree already has changes"));
    }
    // The cloud task starts from the base on GitHub. A local start with commits GitHub doesn't
    // have (an unpushed base) would silently lose them, so it must be contained in the last
    // known GitHub base.
    let pushed = format!("refs/remotes/origin/{base}");
    if git::git(wt, &["merge-base", "--is-ancestor", "HEAD", &pushed]).is_err() {
        return Ok(Some("it starts from commits that aren't on GitHub"));
    }
    Ok(None)
}

/// A Codex account with room for one more cloud task that routing allows for this work, the
/// worker's own account first, then the least busy.
fn account_for(st: &AppState, t: &Thread) -> Result<Option<Account>> {
    let facts = dispatch::facts(&st.store, &t.id)?;
    codex_account(st, &t.project_id, &facts, t.account_id.as_deref(), false)
}

/// A Codex account with room for one more cloud task (`cloud_overflow_limit`), not at a usage
/// limit or in a launch cooldown or at its running-task limit (`cloud_capacity`), whose cloud route routing allows for work with these task facts without an effort
/// override. `prefer` is tried first, then the least busy; `only` tries `prefer` alone.
pub(super) fn codex_account(st: &AppState, project_id: &str, facts: &serde_json::Value, prefer: Option<&str>, only: bool) -> Result<Option<Account>> {
    pick_codex(st, project_id, facts, prefer, only, true)
}

/// Every Codex account is at a usage limit or close to one.
pub(super) fn codex_nearly_out(st: &AppState) -> Result<bool> {
    Ok(nearly_out_among(st, &st.store.accounts()?))
}

/// [`codex_nearly_out`], for the Codex accounts among these.
pub(super) fn nearly_out_among(st: &AppState, accounts: &[Account]) -> bool {
    let mut codex = accounts.iter().filter(|a| a.kind == BackendKind::Codex).peekable();
    codex.peek().is_some() && codex.all(|a| crate::chats::nearly_out(st, &a.id))
}

/// Like `codex_account`, but past the cloud task limit and usage limits too: cloud first work
/// waits in the cloud queue for an account instead of running on this computer. Accounts with room
/// and no usage limit still come first, then the least busy. Only routing policy can refuse.
pub(super) fn codex_account_waiting(st: &AppState, project_id: &str, facts: &serde_json::Value, prefer: Option<&str>, only: bool) -> Result<Option<Account>> {
    pick_codex(st, project_id, facts, prefer, only, false)
}

fn pick_codex(st: &AppState, project_id: &str, facts: &serde_json::Value, prefer: Option<&str>, only: bool, room: bool) -> Result<Option<Account>> {
    let settings = st.settings();
    let limit = settings.cloud_overflow_limit.max(1) as usize;
    let limits = crate::chats::limits(st);
    let options = json!({"cloud": true, "task": facts});
    // A review only goes to an account the project allows.
    let project = super::worker_accounts::is_review(facts).then(|| st.store.project(project_id)).transpose()?;
    let mut accounts: Vec<(bool, usize, bool, Account)> = st
        .store
        .accounts()?
        .into_iter()
        .filter(|a| a.kind == BackendKind::Codex && (!only || prefer == Some(a.id.as_str())))
        .filter(|a| project.as_ref().is_none_or(|p| super::worker_accounts::allows(p, &a.id)))
        .map(|a| {
            let load = cloud_load(st, &a.id);
            let busy = load >= limit
                || limits.iter().any(|l| l.account_id == a.id && l.limited)
                || !matches!(crate::orchestration::has_exhausted_window(&st.store, &a.id), Ok(false))
                // Codex refused a launch on it recently (cooldown), or its running-task limit is
                // reached: a new task there would only be refused or wait.
                || super::cloud_capacity::account_hold(st, &a.id).is_some();
            (busy, load, prefer != Some(a.id.as_str()), a)
        })
        .collect();
    accounts.sort_by_key(|(busy, load, other, _)| (*busy, *other, *load));
    for (busy, _, _, a) in accounts {
        if busy && room {
            continue;
        }
        // Validate the cloud route without the worker's agent scope, which a mover never has.
        match crate::orchestration::launch(&st.store, &settings, &a, Some(project_id), None, None, Some(&options)) {
            Ok(choice) if choice.effort.is_none() => return Ok(Some(a)),
            _ => continue,
        }
    }
    Ok(None)
}

/// The worker as it would be in the cloud. Its stored row must end up exactly like this.
fn as_cloud(t: &Thread, account: &Account, env: Option<&str>) -> Thread {
    let mut moved = t.clone();
    moved.cloud = true;
    moved.backend = "codex".into();
    moved.account_id = Some(account.id.clone());
    moved.model = None;
    moved.worktree_path = None;
    moved.cloud_env = env.map(str::to_owned);
    moved
}

/// Called by the queue, under its lock, for a waiting local worker. Moves it to the cloud when
/// overflow is on, every local slot is busy and the move is safe. Returns the moved worker, read
/// back from the store, ready for the queue's ordinary cloud launch.
pub(super) fn offload(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Option<Thread> {
    let settings = st.settings();
    if !settings.cloud_overflow
        || t.cloud
        || coordinator::running_workers(st, None) + super::autopilot::reserved_slots(st) < settings.max_workers as usize
    {
        return None;
    }
    match try_offload(st, sink, t) {
        Ok(moved) => moved,
        Err(e) => {
            eprintln!("council: cloud overflow skipped for worker {}: {e:#}", t.number);
            None
        }
    }
}

fn try_offload(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<Option<Thread>> {
    // The account check is cheap; the worktree check runs git.
    let Some(account) = account_for(st, t)? else { return Ok(None) };
    if unsuitable(st, t)?.is_some() {
        return Ok(None);
    }
    let project = st.store.project(&t.project_id)?;
    let env = project.worker_tools.codex_cloud_env.trim();
    let env = (!env.is_empty()).then_some(env);
    let moved = as_cloud(t, &account, env);
    // Codex refused a launch on this account moments ago, or it filled up: moving the work now
    // would only be refused again and requeued. It stays local and waits for a local slot.
    if super::cloud_capacity::hold(st, &moved).is_some() {
        return Ok(None);
    }
    // Only the cloud capacity or a dependency should be able to hold it now; anything else (an
    // overlapping file reservation, a planner cap) means it would wait in the cloud queue too.
    if dispatch::hold(st, &moved)?.is_some() {
        return Ok(None);
    }
    let facts = dispatch::facts(&st.store, &t.id)?;
    let done = st.store.move_queued_to_cloud(t, &account.id, env, |tx| {
        crate::optimization::admission::reassign_in(tx, &moved, &facts)
    })?;
    if !done {
        return Ok(None);
    }
    let saved = st.store.thread(&t.id)?;
    if saved.cloud != moved.cloud || saved.account_id != moved.account_id || saved.backend != moved.backend {
        bail!("Moved worker does not match its cloud assignment");
    }
    let cleanup = release_worktree(&project, t);
    let busy = st.settings().max_workers;
    let mut msg = format!(
        "All {busy} local worker slots are busy, so Council moved this work to a Codex cloud task on {} (branch `{}`). From here it runs like any Codex cloud worker.",
        account.name,
        saved.branch.as_deref().unwrap_or_default()
    );
    if let Err(e) = cleanup {
        msg.push_str(&format!(" The unused local worktree is still on disk: {e:#}"));
    }
    note(st, sink, &t.id, &msg);
    worker::emit(
        sink,
        &t.id,
        "status",
        json!({"status":"queued","generation":saved.generation,"project_id":saved.project_id,
            "account_id":saved.account_id,"cloud":true}),
    );
    // The note touches the row: hand the queue the worker as stored now.
    Ok(Some(crate::store::Store::thread_in(&st.store.conn(), &t.id)?))
}

/// Remove the untouched local worktree and its local branch. The reservation stays with the
/// worker; the cloud task pushes the same branch name to GitHub.
fn release_worktree(project: &super::Project, t: &Thread) -> Result<()> {
    let (Some(wt), Some(repo), Some(branch)) = (t.worktree_path.as_deref(), project.repo_path.as_deref(), t.branch.as_deref()) else {
        return Ok(());
    };
    let (wt, repo) = (Path::new(wt), Path::new(repo));
    if wt.exists() {
        git::remove_worktree(repo, wt, false).context("Could not remove the local worktree")?;
    }
    drop_empty_branch(repo, branch, t);
    Ok(())
}

/// Delete the local branch of a worker that never ran, unless it holds commits of its own.
pub(super) fn drop_empty_branch(repo: &Path, branch: &str, t: &Thread) {
    // Best effort: a leftover local branch with no commits of its own is harmless.
    let local = format!("refs/heads/{branch}");
    let base = t.base.as_deref().unwrap_or("main");
    let ahead = git::git(repo, &["rev-list", "--count", &format!("{base}..{local}")]);
    if ahead.is_ok_and(|n| n.trim() == "0") {
        let _ = git::git(repo, &["branch", "-D", branch]);
    }
}
