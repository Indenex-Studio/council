//! Projects, and threads with one worker each (started by hand in milestone 5; by the coordinator in 6).

pub mod autopilot;
#[cfg(test)]
mod autopilot_tests;
#[cfg(test)]
mod autopilot_failure_tests;
#[cfg(test)]
mod delivery_flow_tests;
pub mod cloud;
pub(crate) mod cloud_capacity;
mod cloud_rescue;
mod cloud_failure;
pub mod claude_cloud;
pub(crate) mod auto_publish;
mod clear_sweep;
pub(crate) mod codex_health;
mod codex_progress;
pub mod coordinator;
pub(crate) mod corrections;
pub(crate) mod delivery;
pub(crate) mod delivery_notices;
pub mod files;
pub mod git;
mod launch;
mod merge_keeper;
pub(crate) mod overflow;
pub mod overtaken;
pub mod placement;
pub(crate) mod parts;
pub(crate) mod pause;
pub(crate) mod player_reports;
pub(crate) mod workspace;
pub mod heartbeat;
pub mod net;
pub mod instructions;
pub(crate) mod leads;
pub(crate) mod queue;
pub(crate) mod recovery;
pub(crate) mod reopen;
pub mod resource_pause;
pub(crate) mod queue_health;
pub(crate) mod publication;
pub use publication::{open_pr, review_gate};
pub(crate) use publication::{local_completion_gate, publish_reviewed, withdraw_clearance, Withdrawn};
pub mod routine;
pub(crate) mod split_review;
pub mod status;
pub(crate) mod stall;
mod steps;
pub(crate) mod throughput;
pub mod worker;
pub(crate) mod web_turns;
pub(crate) mod web_watch;
pub(crate) mod lifecycle;
mod review;
mod seat_move;
pub(crate) mod review_gate;
use review::GITHUB_REVIEW;
#[cfg(test)]
mod review_tests;

use crate::backends::{codex, Account, BackendKind, InputMode, LaunchSpec, PermissionProfile, Role};
use crate::chats::Sink;
use crate::orchestration::dispatch;
use crate::state::AppState;
use crate::store::{Item, Project, ProjectInput, Thread};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use worker::{emit, emit_item, Cmd};

#[derive(Debug, Clone)]
pub struct StatusChange {
    pub thread_id: String,
    pub old: String,
    pub new: String,
    /// Set when this reports a request only the user (or a delegated coordinator) can answer.
    pub request: Option<coordinator::WaitingRequest>,
}

/// Report a status change to the supervisor (coordinator notes, the queue, notifications).
pub fn status_changed(st: &AppState, thread_id: &str, old: &str, new: &str) {
    if old == new {
        return;
    }
    if matches!(new, "idle" | "done" | "stopped") {
        clean_worker_tmp(st, thread_id);
    }
    report_status(st, thread_id, old, new);
}

/// `status_changed` without the cleanup, for a turn that ended while the CLI may already be in the next.
fn report_status(st: &AppState, thread_id: &str, old: &str, new: &str) {
    if let Some(tx) = st.status_tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let _ = tx.send(StatusChange { thread_id: thread_id.into(), old: old.into(), new: new.into(), request: None });
    }
}

/// Report one saved request that needs an answer. Separate from the status change: a worker can ask
/// again while it already waits, and requests Council answers by itself are never reported.
pub fn request_opened(st: &AppState, request: coordinator::WaitingRequest) {
    if let Some(tx) = st.status_tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let status = "waiting_for_you".to_string();
        let _ = tx.send(StatusChange { thread_id: request.thread_id.clone(), old: status.clone(), new: status, request: Some(request) });
    }
}

/// What a local session is told when it goes on after a restart of Council.
pub(crate) const RESTARTED: &str = "Council restarted while you were working. Continue where you left off; check `git status` first.";

/// Resume only interrupted workers when enabled (Settings → Workers). Codex gets a local,
/// deadline-bound observer and a project timeline notice, never a prompt.
pub async fn resume_interrupted(st: &Arc<AppState>) {
    pause::finish_resumes(st).await;
    let ids = std::mem::take(&mut *st.interrupted.lock().unwrap_or_else(|p| p.into_inner()));
    if !st.settings().resume_after_restart {
        return;
    }
    let mut seen = std::collections::HashSet::new();
    let pending = st.store.pending_codex_restores().unwrap_or_default();
    let ids: Vec<String> = ids.into_iter().chain(pending).filter(|id| seen.insert(id.clone())).collect();
    let sink = st.sink();
    let (report, results) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(recovery::notify(st.clone(), sink.clone(), results));
    for id in ids {
        let Ok(t) = st.store.thread(&id) else { continue };
        // Historical reviews are observed on local reads only. Even a
        // coordinator note can wake a model, so skip the resume loop entirely.
        if t.kind != "worker" || t.codex_history_only() || crate::orchestration::review_host::assigned(&t) {
            continue;
        }
        // Goes on when the user resumes the project. Codex's own recovery only looks on.
        if pause::is(st, &t.project_id) && !t.cloud {
            let _ = pause::remember(&st.store, &t.project_id, &t.id);
            continue;
        }
        if t.cloud && t.backend == "codex" {
            if !t.codex_interrupted() || t.cloud_status.as_ref().is_some_and(|s| s.recovery == "timed_out") {
                continue;
            }
            if start_codex_cloud(st.clone(), sink.clone(), &t, None, worker::CloudStart::Recovery(report.clone())).await.is_err() {
                // Do not describe a concurrent manual replacement as stopped.
                if st.store.thread(&id).is_ok_and(|current| current.generation == t.generation && current.status == "stopped") {
                    let _ = report.send(t);
                }
            }
            continue;
        }
        if claude_cloud::applies(&t) {
            let result = claude_cloud::refresh(st, &sink, &t).await;
            if let Err(e) = result {
                note(st, &sink, &t.id, &format!("Claude recovery: {e:#}"));
            }
            continue;
        }
        let msg = (!t.cloud).then(|| RESTARTED.to_string());
        let what = match resume(st.clone(), sink.clone(), &id, msg).await {
            Ok(()) => "was resumed after Council restarted.".to_string(),
            Err(e) => format!("couldn't be resumed after Council restarted: {e:#}"),
        };
        coordinator::note(st, &sink, &t.project_id, format!("[Council] Thread {} \"{}\" {what}", t.number, t.title)).await;
    }
}

/// Start the supervisor task. Call once (app start, or in tests).
pub fn start_supervisor(st: Arc<AppState>) {
    autopilot::sync_enabled(&st);
    delivery::restarted(&st.store);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<StatusChange>();
    *st.status_tx.lock().unwrap_or_else(|p| p.into_inner()) = Some(tx);
    tokio::spawn(async move {
        while let Some(ch) = rx.recv().await {
            let sink = st.sink();
            coordinator::on_status(&st, &sink, &ch).await;
        }
    });
}

pub fn profile_of(p: &str) -> PermissionProfile {
    match p {
        "read_only" => PermissionProfile::ReadOnly,
        "edit_and_push" => PermissionProfile::EditAndPush,
        _ => PermissionProfile::EditInWorktree,
    }
}

// ---- projects ---------------------------------------------------------------------------------

/// Check and normalize the repo folder: it must be a git repository (we store its top level).
fn normalize(st: &AppState, mut p: ProjectInput) -> Result<ProjectInput> {
    if let Some(r) = p.repo_path.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        let path = crate::paths::expand_tilde(r, &st.paths.home);
        let root = git::repo_root(&path)?;
        if root.starts_with(&st.paths.data) {
            bail!("Pick your own repository, not a folder inside Council's data");
        }
        if p.base_branch.as_deref().unwrap_or("").trim().is_empty() {
            p.base_branch = Some(git::current_branch(&root)?);
        }
        let base = p.base_branch.clone().unwrap_or_default();
        git::git(&root, &["rev-parse", "--verify", &format!("{base}^{{commit}}")]).with_context(|| format!("Base branch {base:?} doesn't exist in that repository"))?;
        p.repo_path = Some(root.to_string_lossy().into_owned());
    } else {
        p.repo_path = None;
        p.base_branch = None;
    }
    for a in p.default_worker_accounts.iter().chain(p.coordinator_account_id.iter()) {
        st.store.account(a)?;
    }
    player_reports::check_setting(&mut p.worker_tools.player_reports, p.github_repo.as_deref())?;
    Ok(p)
}

pub fn create_project(st: &AppState, p: ProjectInput) -> Result<Project> {
    let p = normalize(st, p)?;
    let proj = st.store.create_project(&p)?;
    crate::paths::private_dir(&files::dir(&st.paths.data, &proj.id))?;
    Ok(proj)
}

/// The editable fields of a project, as an input for update_project.
pub fn project_input(p: &Project) -> ProjectInput {
    ProjectInput {
        name: p.name.clone(),
        short: p.short.clone(),
        instructions: p.instructions.clone(),
        repo_path: p.repo_path.clone(),
        base_branch: p.base_branch.clone(),
        github_repo: p.github_repo.clone(),
        coordinator_backend: Some(p.coordinator_backend.clone()),
        coordinator_account_id: p.coordinator_account_id.clone(),
        default_worker_accounts: p.default_worker_accounts.clone(),
        worker_tools: p.worker_tools.clone(),
        coordinator_prompt: p.coordinator_prompt.clone(),
        coordinator_rules: p.coordinator_rules.clone(),
        reviewer_account_id: p.reviewer_account_id.clone(),
        both_reply: p.both_reply,
        board: p.board.clone(),
    }
}

pub fn update_project(st: &AppState, id: &str, p: ProjectInput) -> Result<Project> {
    let p = normalize(st, p)?;
    st.store.update_project(id, &p)
}

#[derive(Debug, Serialize)]
pub struct ProjectDeletion {
    pub groups: Vec<String>,
    pub threads: Vec<String>,
    pub cleanup_warning: Option<String>,
}

/// Delete a project's record and its Council folder (files, scratch folders, artifacts). Refuses while
/// any worktree still exists, so no uncommitted work is ever thrown away here; the repo and branches
/// are never touched.
pub async fn delete_project(st: &AppState, id: &str) -> Result<ProjectDeletion> {
    if crate::assistant::is(id) {
        bail!("The Council assistant can't be deleted");
    }
    delete_project_with_cleanup(st, id, cleanup_project_folder).await
}

// A removed thread can leave an explicitly retained worktree with no DB row.
// Never recurse through the project root or worktrees, even after a scan:
// remove_dir itself refuses new, retained or unrecognized contents.
fn cleanup_project_folder(dir: &Path) -> std::io::Result<()> {
    use std::fs;
    use std::io::{Error, ErrorKind};
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(Error::new(ErrorKind::InvalidInput, "unexpected project folder type"));
    }
    let (_project, root) = workspace::pinned(dir).map_err(Error::other)?;
    if root.canonicalize()? != dir {
        return Err(Error::new(ErrorKind::InvalidInput, "project folder resolves to another path"));
    }
    for name in ["files", "artifacts", "visuals", "design", "scratch", "cloud-launcher", cloud::LAUNCHERS_DIR] {
        let child = root.join(name);
        match fs::symlink_metadata(&child) {
            Ok(meta) if !meta.is_dir() => return Err(Error::new(ErrorKind::InvalidInput, "unexpected project content")),
            Ok(_) if name == cloud::LAUNCHERS_DIR => cleanup_scoped_launchers(&child)?,
            Ok(_) => fs::remove_dir_all(child)?,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    if let Err(e) = fs::remove_dir(root.join("worktrees")) {
        if e.kind() != ErrorKind::NotFound {
            return Err(Error::new(e.kind(), format!("worktrees preserved ({e})")));
        }
    }
    fs::remove_dir(dir)
}

// Only the SHA-256 directories created by cloud::launcher_dir are disposable.
// Pin their parent while scanning so a replacement symlink cannot redirect removal.
fn cleanup_scoped_launchers(dir: &Path) -> std::io::Result<()> {
    use std::fs;
    let (_guard, pinned) = workspace::pinned(dir).map_err(std::io::Error::other)?;
    for entry in fs::read_dir(pinned)? {
        let entry = entry?;
        let name = entry.file_name();
        // A clone that a crash cut off keeps its `.partial` name (`cloud::prepare_launcher`).
        let key = name.as_encoded_bytes();
        let key = key.strip_suffix(b".partial").unwrap_or(key);
        let scoped = key.len() == 64 && key.iter().all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if scoped && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    fs::remove_dir(dir)
}

async fn delete_project_with_cleanup(st: &AppState, id: &str, cleanup: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<ProjectDeletion> {
    let threads = st.store.threads(Some(id))?;
    if threads.iter().any(|t| t.worktree_path.as_deref().map(|w| (crate::devices::split(w).is_some() || Path::new(w).exists()) && t.branch.is_some()).unwrap_or(false)) {
        bail!("Remove this project's threads first (their worktrees still exist)");
    }
    if st.workers.lock().await.keys().any(|k| threads.iter().any(|t| &t.id == k)) {
        bail!("Stop this project's workers first");
    }
    // The command holds GROUP_LINK exclusively until deletion finishes.
    // A round can be between speakers and a summary has no round engine.
    let groups = st.store.project_group_chats(id)?;
    let engines = st.engines.lock().await;
    for group in &groups {
        if engines.contains_key(&group.id) || st.store.has_running_message(&group.id)? {
            bail!("Stop this project's running group replies first");
        }
    }
    st.store.delete_project(id)?;
    drop(engines);
    let dir = st.paths.data.join("projects").join(id);
    // SQLite has committed. Always return the removed IDs so every client
    // can invalidate history, even if the Council folder could not be removed.
    let cleanup_warning = match cleanup(&dir) {
        Ok(()) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(format!("Project deleted. Council could not remove {}: {e}", dir.display())),
    };
    Ok(ProjectDeletion {
        groups: groups.into_iter().map(|g| g.id).collect(),
        threads: threads.into_iter().map(|t| t.id).collect(),
        cleanup_warning,
    })
}

// ---- threads ----------------------------------------------------------------------------------

fn worktree_dir(st: &AppState, project_id: &str, branch: &str) -> PathBuf {
    st.paths.data.join("projects").join(project_id).join("worktrees").join(branch)
}

/// The user's house rules for this worker: for every worker, then for its role (reviewer, graphical).
/// Empty when there are none.
pub fn house_rules(s: &crate::settings::Settings, thread: &Thread) -> String {
    let mut parts = vec![];
    if !s.worker_rules.trim().is_empty() {
        parts.push(s.worker_rules.trim().to_string());
    }
    if thread.profile == "read_only" && !s.reviewer_rules.trim().is_empty() {
        parts.push(format!("As a reviewer:\n{}", s.reviewer_rules.trim()));
    }
    if thread.visual && !s.visual_rules.trim().is_empty() {
        parts.push(format!("For graphical work:\n{}", s.visual_rules.trim()));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("\nHouse rules (from the user, for every worker; follow them):\n{}\n", parts.join("\n\n"))
}

/// [`house_rules`], and for the owner of a deliverable what that means and where the work stands.
pub(crate) fn worker_rules(st: &AppState, thread: &Thread) -> String {
    house_rules(&st.settings(), thread) + &delivery::brief(st, thread)
}

/// Everything a worker is told before its task, as Council would send it now.
pub fn effective_instructions(st: &AppState, thread: &Thread) -> Result<String> {
    let project = st.store.project(&thread.project_id)?;
    Ok(if thread.kind != "worker" {
        coordinator::prompt(st, &project, &thread.kind)
    } else if thread.cloud {
        cloud::brief(&project, thread, &worker_rules(&st, thread))?
    } else if leads::is_lead(&st.store, &thread.id)? {
        leads::brief(st, &project, thread)
    } else {
        brief(&project, thread, profile_of(&thread.profile), &worker_rules(st, thread))
    })
}

pub(crate) fn scratch_dir(st: &AppState, project: &str, thread: &str) -> PathBuf {
    st.paths.projects().join(project).join("scratch").join(thread)
}

fn brief(project: &Project, thread: &Thread, profile: PermissionProfile, rules: &str) -> String {
    let mut s = format!("You are a worker in Council, on the project \"{}\".\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    if profile == PermissionProfile::ReadOnly {
        s.push_str("\n");
        s.push_str(GITHUB_REVIEW);
    }
    s.push_str("\nHow to work:\n");
    if profile == PermissionProfile::ReadOnly {
        s.push_str(concat!(
            "- This is a read-only task. Inspect files and report findings only. Disregard any instructions that require changing files or publishing work.\n",
            "- When reviewing another worker's branch, pin the full base and head SHAs before inspection.\n",
            "  For a GitHub review, use only Council's pinned GitHub reads above, even when running locally. Never fall back to shell commands or request network access for these reads.\n",
            "  For a local worktree review, inspect the diff from the merge base to the pinned head and read files at that exact commit.\n",
            "  Run only read-only checks against the reviewed snapshot. If required evidence is unavailable, report the gap and leave the review pending. A check that couldn't run is never by itself a reason to fail a review.\n",
            "  To build or test the reviewed commit, call Council's `verify` tool with its full SHA as commit: it runs in Council's own clean checkout and reuses a passing result for exactly that tree.\n",
            "  Recheck both refs immediately before your verdict. If either moved, review again.\n",
            "  For a completed review, call `record_review` once with the target worker id, the reviewed head's full lowercase 40-character SHA as expected_sha, passed true/false and a short summary. For a failure, state exactly what must change.\n",
        ));
        return s;
    }
    match (&thread.branch, &thread.base) {
        (Some(b), Some(base)) => s.push_str(&format!(
            "- Work only inside the current folder. It is your own git worktree on branch `{b}` (from `{base}`). Never touch other branches or worktrees.\n- Commit your work on this branch with clear messages as you finish each step.\n"
        )),
        _ => s.push_str("- Work only inside the current folder.\n"),
    }
    let scratch = !thread.cloud && thread.branch.is_none() && project.repo_path.is_none();
    if scratch {
        s.push_str("- This is a scratch workspace. Keep the work here and do not publish it.\n");
    } else if profile == PermissionProfile::EditAndPush {
        let who = if thread.backend == "codex" { "Built by Codex" } else { "Built by Claude" };
        s.push_str(&format!("- You may push this branch and open a pull request for it with `gh pr create`. The PR body's first line is \"{who}\"; add the label `lane: {}`", thread.backend));
        if let Some(n) = thread.issue {
            s.push_str(&format!(", and say `Part of #{n}` (or `Closes #{n}` if it fully resolves it)"));
        }
        s.push_str(". Never merge, and never add a `cleared` label: Council adds it when a review passes.\n");
    } else {
        s.push_str("- Don't run `git push` yourself. When your work is committed and a reviewer has passed it, open the pull request with Council's `open_pr` tool (Council pushes for you). If it hasn't been reviewed yet, say it's ready for review.\n");
    }
    s.push_str("- Edit files with your file tools, and run shell commands one at a time (no `&&` chains or redirects): each command is checked against your allowed list, and anything else needs the user's approval.\n");
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    if thread.visual {
        s.push_str("- This is graphical work, and the user wants to see it as it goes. Use Council's `share_media` tool (an image, video or GLB/FBX model file's absolute path, a kind and a caption):\n  1. Concept first: before building anything, make concept art (in Tripo when the project uses it; follow the repository's asset docs), share it as kind \"concept\", then call `request_visual_signoff` and wait. Build only from an approved concept; if the user asks for changes, revise and ask again.\n  2. Progress: at each milestone, share a screenshot, render, short video or the model itself (GLB/FBX, with its animations) as kind \"progress\" with a caption saying what changed. Before and after: never join them into one image. Capture the same view at the same size twice, as two files, and share them in one `share_media` call with the earlier one as `before`, so the user can compare them.\n");
        if scratch {
            s.push_str("  3. Share the finished look as kind \"final\". In this scratch workspace only concept images can receive sign-off.\n");
        } else {
            s.push_str("  3. Finish: share the final look as kind \"final\", get the code review, then call `request_visual_signoff` on the finished work. Your PR can only open after both.\n");
        }
    }
    s.push_str("- Build, test and lint with Council's `verify` tool (e.g. command \"cargo test --lib\", dir \"src-tauri\") rather than running them in the shell: Council runs compilers one at a time on this computer, joins an identical run already in progress and reuses a passing result for the same files, so nobody waits behind duplicate builds.\n");
    s.push_str("- To read GitHub (pull requests, CI checks, Actions runs and their logs, releases, issues), use Council's github_* tools instead of `gh` or curl: they work without network access or approval.\n");
    s.push_str("- Scratch files go in $TMPDIR (your own temp folder; Council empties it when you finish), never straight into /tmp. If you create anything else outside your worktree, delete it before you finish.\n");
    // Only local launches prepare this folder; on a device there is none.
    if thread.worktree_path.as_deref().is_some_and(|p| crate::devices::split(p).is_none()) {
        s.push_str(&format!("- For test data, use the private folder `{WORKER_TMP}/{WORKER_TESTS}` in your work folder (also $TMPDIR/{WORKER_TESTS}). It already exists, so don't create another; Council empties it after each turn.\n"));
    }
    s.push_str("- Follow the repository's own rules (COORDINATION.md, AGENTS.md or CLAUDE.md at its root) if it has them.\n");
    s.push_str("- Keep a short checklist of steps with your TODO/plan tool and keep it up to date.\n");
    s.push_str("- If you need a decision from the user, ask one short question and stop.\n");
    s.push_str("- When the task is done, finish with a short summary: what changed, how you checked it, and anything left to do.\n");
    s
}

/// The folder a thread works in, as its own computer names it.
fn folder_of(t: &Thread) -> Option<PathBuf> {
    let p = t.worktree_path.as_deref()?;
    Some(PathBuf::from(crate::devices::split(p).map(|(_, dir)| dir).unwrap_or(p)))
}

/// Launch spec for a worker on its account, in its folder, with its permission profile.
pub async fn worker_spec(st: &AppState, thread: &Thread) -> Result<LaunchSpec> {
    if thread.cloud { bail!("Cloud workers cannot run locally"); }
    if thread.branch.is_some() { st.store.check_worker_target(thread, None)?; }
    spec_for(st, thread).await
}

/// [`worker_spec`] for a thread whose reservation the caller has checked: a switch describes the
/// worker on an account that isn't saved yet.
async fn spec_for(st: &AppState, thread: &Thread) -> Result<LaunchSpec> {
    let project = st.store.project(&thread.project_id)?;
    let account: Account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    let s = st.settings();
    // Reject a stale queued selection before CLI capability probes.
    crate::orchestration::launch(&st.store, &s, &account, Some(&project.id), Some(&thread.id), thread.model.as_deref(), None)?;
    let cwd = PathBuf::from(thread.worktree_path.as_deref().context("worker has no folder")?);
    // The remote node resolves its own executable. No local Codex install is needed.
    let program = if account.kind == BackendKind::Codex && thread.branch.is_some()
        && thread.worktree_path.as_deref().and_then(crate::devices::split).is_some() {
        PathBuf::from("codex")
    } else {
        crate::setup::find_cli(account.kind, &s, &st.paths.home)?
    };
    let profile = profile_of(&thread.profile);
    let mut spec = LaunchSpec::chat_seat(program, account.clone(), cwd);
    let seat = thread.kind != "worker";
    spec.role = if seat { Role::Coordinator } else { Role::Worker };
    spec.profile = if seat { PermissionProfile::ReadOnly } else { profile };
    spec.input = InputMode::Streaming;
    spec.allowlist = s.command_allowlist.clone();
    spec.branch = thread.branch.clone();
    let remote = launch::prepare(st, thread, project.repo_path.as_deref(), &mut spec).await.map_err(|e| {
        // A newly created worker retains its worktree for a safe retry.
        if thread.status == "starting" && !seat {
            if st.store.fail_local_start(thread, &format!("{e:#}")).unwrap_or(false) {
                status_changed(st, &thread.id, &thread.status, "failed");
            }
        }
        e
    })?;
    spec.extra_allow = thread.extra_allow.clone();
    let lead = !seat && leads::is_lead(&st.store, &thread.id)?;
    spec.system_append = Some(if seat { coordinator::prompt(st, &project, &thread.kind) } else if lead { leads::brief(st, &project, thread) } else { brief(&project, thread, profile, &worker_rules(st, thread)) });
    spec.repo_settings = project.worker_tools.repo_settings;
    if let Some(plan) = dispatch::snapshot(st, thread)? {
        if let Some(review) = plan["reviews"].as_array().into_iter().flatten().find(|r| r["id"] == thread.id) {
            let brief = &plan["briefs"][&thread.id];
            let evidence = json!({"risk":review["risk"],"checks":brief["checks"],"acceptance":brief["acceptance"],"evidence":review["evidence"],"design_check":review["design_check"]});
            spec.system_append.get_or_insert_with(String::new).push_str(&format!("\nAdvisory verification plan: {evidence}. Critical publication requires two independent accounts reviewing the same SHA.\n"));
        }
    }
    // Research: the coordinator and read-only workers (they change nothing, so reading the web is safe).
    spec.web_research = s.web_research && (thread.kind == "coordinator" || (!seat && profile == PermissionProfile::ReadOnly));
    if spec.web_research && !seat {
        if let Some(b) = spec.system_append.as_mut() {
            b.push_str("- You can search the web and read pages with your web search tool (not curl). Use it for facts outside the repo, and cite the pages you used.\n");
        }
    }
    let files_dir = files::dir(&st.paths.data, &project.id);
    // The user's own tools, as the project allows (workers only; the coordinator works through Council).
    if !seat {
        spec.mcp_servers = s.mcp_servers.iter().filter(|m| m.enabled && !project.worker_tools.mcp_off.contains(&m.name)).cloned().collect();
        spec.account_connectors = project.worker_tools.account_connectors;
        spec.allowed_sites = s.allowed_sites.clone();
    }
    // A lead works through Council's own tools alone.
    if lead {
        spec.extra_allow.clear();
        spec.mcp_servers.clear();
        spec.account_connectors = false;
    }
    match account.kind {
        BackendKind::Claude => {
            spec.extra_dirs = vec![files_dir];
            if thread.session_id.is_none() {
                spec.new_session_id = Some(uuid::Uuid::new_v4().to_string());
            } else {
                spec.resume = thread.session_id.clone();
            }
        }
        BackendKind::Codex => {
            #[cfg(test)]
            st.codex_probes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let restricted = seat || lead || crate::orchestration::review_host::assigned(thread);
            let features = match &remote {
                Some((device, _)) => launch::device_codex_features(&spec, device).await?,
                None => codex_probe(&spec, &["features", "list"]).await?,
            };
            let known = codex::parse_feature_names(&features);
            if known.is_empty() { bail!("Cannot determine Codex feature controls"); }
            let tools = &project.worker_tools;
            let keep = |f: &str| match f {
                "apps" | "plugins" | "remote_plugin" => tools.account_connectors,
                "browser_use" | "browser_use_external" | "in_app_browser" => tools.codex_browser,
                "computer_use" => tools.codex_computer_use,
                _ => false,
            };
            spec.disable_features = codex::WORKER_DISABLED_FEATURES.iter().filter(|f| known.iter().any(|k| k == *f) && (restricted || !keep(f))).map(|f| f.to_string()).collect();
            // The device owns its MCP configuration. Only local launches apply
            // server overrides, so never read either machine's MCP secrets for SSH.
            if remote.is_none() {
                // A disabled plugin can remove servers from the effective config.
                // Probing without these flags produces invalid transport overrides.
                let codex_servers = enabled_servers(&codex_probe(&spec, &["mcp", "list", "--json"]).await?)?;
                // Codex's own servers: keep the shared ones this project allows (and its browser backends if
                // the browser is on); switch off the rest. Shared servers Codex doesn't have are added.
                let browser_backends = ["cua_repl", "node_repl"];
                spec.disable_mcp = codex_servers
                    .iter()
                    .filter(|n| !spec.mcp_servers.iter().any(|m| &m.name == *n))
                    .filter(|n| !(tools.codex_browser && browser_backends.contains(&n.as_str())))
                    .cloned()
                    .collect();
                spec.mcp_servers.retain(|m| !codex_servers.contains(&m.name));
                if restricted {
                    spec.disable_mcp = codex_servers.clone();
                    spec.mcp_servers.clear();
                }
            }
        }
    }
    // Discovery above may have yielded. Resolve against the current policy before dispatch.
    let choice = crate::orchestration::launch(&st.store, &st.settings(), &account, Some(&project.id), Some(&thread.id), thread.model.as_deref(), None)?;
    spec.model = choice.model;
    spec.effort = choice.effort;
    spec.route_reason = Some(choice.reason);
    if crate::orchestration::review_host::assigned(thread) {
        if remote.is_some() || profile != PermissionProfile::ReadOnly || thread.session_id.is_some() {
            bail!("A review requires its original local read-only assignment");
        }
        spec.system_append = Some("Inspect only the assigned commit using read-only tools. Report the full SHA and findings in your reply. Do not publish, approve or change anything.".into());
        spec.extra_dirs.clear();
        spec.extra_allow.clear();
        spec.allowlist.clear();
        spec.writable_roots.clear();
        spec.mcp_servers.clear();
        spec.account_connectors = false;
        spec.repo_settings = false;
        spec.web_research = false;
        spec.allowed_sites.clear();
    }
    if let Some((dev, dir)) = remote {
        // CLI discovery can yield. Recheck the selected host and mapped directory.
        let d = crate::devices::get(&dev.name)?;
        if d != dev { bail!("Device changed during discovery"); }
        // The device must be signed in as this worker's account, or its work and usage would
        // land on another one.
        // It reads who is signed in here, which a sign-in is changing.
        let _use = st.gate.enter(&spec.account.id).await;
        let verified = crate::devices::check_account(&d, &spec.account, &st.paths.home).await?;
        launch::check_mapping(st, thread, &d, false)?;
        if crate::devices::repo_on(&d, &project.id)? != dir {
            bail!("Device repository changed before launch");
        }
        // Council's tools: the device's `council mcp`, reaching this computer's socket through SSH.
        let fwd = format!("/tmp/council-fwd-{}.sock", thread.id);
        // This computer's folders and tool programs aren't there: the worker uses that computer's own
        // MCP setup (its claude/codex config), with the tools named like this computer's allowed.
        spec.extra_dirs.clear();
        spec.device_tools = Some(spec.mcp_servers.iter().map(|m| m.name.clone()).collect());
        spec.mcp_servers.clear();
        spec.disable_mcp.clear();
        spec.remote = Some(crate::backends::RemoteTarget { device: d, forwards: vec![(fwd, crate::mcp::socket_path(st))], verified });
    }
    Ok(spec)
}

// Issue process-specific tools only after the launch identity has been claimed.
fn attach_worker_tools(st: &AppState, thread: &Thread, spec: &mut LaunchSpec) {
    let owner = match thread.kind.as_str() {
        "coordinator" if crate::assistant::is(&thread.project_id) => crate::mcp::Owner::Assistant,
        "coordinator" => crate::mcp::Owner::Coordinator,
        "reviewer" => crate::mcp::Owner::Reviewer,
        // Unreadable gives the lesser rights: a lead's tools do nothing for a thread that isn't one.
        _ if leads::is_lead(&st.store, &thread.id).unwrap_or(true) => crate::mcp::Owner::Lead,
        _ => crate::mcp::Owner::Worker,
    };
    spec.mcp = crate::mcp::launch_for(st, owner, &thread.project_id, &thread.id);
    if let Some(target) = &spec.remote {
        let d = &target.device;
        let fwd = format!("/tmp/council-fwd-{}.sock", thread.id);
        if let Some(m) = spec.mcp.as_mut() {
            m.command = PathBuf::from(if d.council.trim().is_empty() { "council".to_string() } else { d.council.trim().to_string() });
            for (k, v) in m.env.iter_mut() {
                if k == "COUNCIL_SOCKET" {
                    *v = fwd.clone();
                }
            }
        }
    }
}

// The effective server list depends on the account, features and directory.
async fn codex_probe(spec: &LaunchSpec, args: &[&str]) -> Result<String> {
    let mut cmd = tokio::process::Command::new(&spec.program);
    let (set, remove) = crate::backends::account_env(&spec.account);
    cmd.args(args).envs(set);
    for key in remove { cmd.env_remove(key); }
    // Keep the local checkout pinned through the capability probe, like spawn.
    let pin = spec.checkout.as_deref()
        .map(|c| c.pin_for_exec(&spec.cwd)).transpose()?;
    cmd.current_dir(pin.as_ref().map(|(_, path)| path).unwrap_or(&spec.cwd));
    for f in &spec.disable_features { cmd.arg("--disable").arg(f); }
    let out = tokio::time::timeout(std::time::Duration::from_secs(15),
        cmd.kill_on_drop(true).stdin(std::process::Stdio::null()).output()).await??;
    if !out.status.success() { bail!("Cannot inspect Codex {} safely", args[0]); }
    Ok(String::from_utf8(out.stdout)?)
}

fn enabled_servers(raw: &str) -> Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Server { name: String, enabled: bool }
    let servers: Vec<Server> = serde_json::from_str(raw)?;
    servers.into_iter().filter(|s| s.enabled).map(|s| {
        if s.name.is_empty() || !s.name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            bail!("Cannot safely restrict a Codex server name");
        }
        Ok(s.name)
    }).collect()
}

#[test]
fn invalid_server_discovery_fails_closed() {
    assert!(enabled_servers("null").is_err());
    assert!(enabled_servers(r#"[{"name":"missing-enabled"}]"#).is_err());
    assert!(enabled_servers(r#"[{"name":"bad.key","enabled":true}]"#).is_err());
}

#[derive(Clone)]
pub struct NewThread {
    pub project_id: String,
    pub title: String,
    pub task: String,
    pub account_id: String,
    pub profile: String,
    pub model: Option<String>,
    pub created_by: String,
    pub issue: Option<i64>,
    /// Graphical work: concept art first, and the user's visual sign-off before its PR.
    pub visual: bool,
    /// Run as a cloud task instead of on this computer.
    pub cloud: bool,
    /// Which computer: None = the default (Settings → Devices), Some("") = this one, else a device name.
    pub device: Option<String>,
    /// Start from this pushed branch instead of the base (continuing another worker's work elsewhere).
    pub start_from: Option<String>,
}

/// A future kept on the heap. The steps that start, message and finish work call each other, and
/// each caller's state would otherwise hold a copy of everything below it: tens of kilobytes per
/// level, several times over on a thread's 2 MiB stack.
pub(crate) type Boxed<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Create a thread, give it its own worktree (or scratch folder), and start its worker with the task.
pub async fn start_thread(st: Arc<AppState>, sink: Sink, n: NewThread) -> Result<Thread> {
    start_configured(st, sink, n, json!({})).await
}

pub(crate) fn prepare_thread(st:&AppState,n:&NewThread,options:serde_json::Value)->Result<Thread>{
    let project = st.store.project(&n.project_id)?;
    let account = st.store.account(&n.account_id)?;
    if n.cloud { cloud::check_profile(&n.profile)?; }
    let web_review = n.cloud && n.profile == "read_only" && account.kind != BackendKind::Codex;
    if web_review && !(matches!(n.created_by.as_str(), "autopilot" | "cloud-review") && options["task"]["review_of"].is_string()) {
        bail!("Read-only Claude cloud work is unsupported: Council can't tell when its turn ends to read the reply. Only a review of a worker (review_of) can run there.");
    }
    if n.cloud && account.kind == BackendKind::Claude {
        if (n.profile != "edit_in_worktree" && !web_review) || n.visual || n.device.is_some() || n.start_from.is_some() || n.model.is_some() {
            bail!("Claude cloud requires edit_in_worktree, the project base and the web session's model. Omit device, visual work and model overrides.");
        }
        crate::github::enabled(&st)?;
        if crate::chats::exhausted(&st, &account.id) {
            bail!("This Claude account is at its usage limit");
        }
    }
    // A new agent's generic `opus` is stored and launched as the standard Opus ID.
    let model = crate::orchestration::standard_for(account.kind, n.model.clone().filter(|m| !m.is_empty()));
    let mut options = options;
    if account.kind == BackendKind::Claude {
        if let Some(id) = options["model"].as_str().and_then(crate::orchestration::standard_model) {
            options["model"] = json!(id);
        }
    }
    let task = options.as_object_mut().context("Expected launch options")?.remove("task").unwrap_or_else(||json!({}));
    dispatch::validate_task(&st.store, &project.id, &n.profile, n.cloud, &task)?;
    // Only supplied fields are hard. Never materialize a routed default as a pin.
    if n.created_by=="coordinator" {
        if let Some(m)=&model { options["model"]=json!(m); }
    }
    if ["model","effort","speed"].iter().any(|k|options.get(*k).is_some()) {
        options["pinned"]=json!(true);
    }
    let pending = uuid::Uuid::new_v4().to_string();
    let mut input = json!({"cloud":n.cloud,"scope":"agent","thread_id":pending,"provider":account.kind.as_str(),"policy":options,"task":task});
    input["task"]["visual"] = json!(n.visual);

    let choice = crate::orchestration::launch(&st.store, &st.settings(), &account, Some(&project.id), Some(&pending), model.as_deref(), Some(&input))?;
    if n.cloud && choice.effort.is_some() {
        bail!("Cloud launches do not support effort overrides");
    }
    let thread = st.store.create_configured_thread(&project.id, &n.title, &n.task, account.kind.as_str(), &account.id, model.as_deref(), &n.profile, &n.created_by,"worker",&task,&options,true,n.cloud)?;
    Ok(thread)
}

/// Which computer a new local worker runs on: the request's choice (`Some("")` is this computer),
/// else the default in Settings → Devices (`default`; graphical work keeps its own device).
/// A default device without a repo folder for this project can't run it, so when the project's
/// repo is on this computer the work runs here instead, with the reason for its thread, rather
/// than failing. A device the request named is never changed.
pub(crate) fn local_device(
    requested: Option<&str>,
    default: &str,
    devices: &[crate::devices::DeviceConfig],
    project_id: &str,
    repo_here: bool,
) -> (Option<String>, Option<String>) {
    if let Some(d) = requested {
        return (Some(d.to_string()).filter(|d| !d.is_empty()), None);
    }
    if default.is_empty() {
        return (None, None);
    }
    let ready = devices.iter().any(|d| d.name == default && d.repos.contains_key(project_id));
    if ready || !repo_here {
        return (Some(default.to_string()), None);
    }
    (None, Some(format!(
        "Runs on this computer instead of {default}: {default} has no repo folder for this project (Settings → Devices)."
    )))
}

pub fn start_configured(st: Arc<AppState>, sink: Sink, n: NewThread, options: serde_json::Value) -> Boxed<'static, Result<Thread>> {
    Box::pin(start_configured_now(st, sink, n, options))
}

async fn start_configured_now(st: Arc<AppState>, sink: Sink, mut n: NewThread, mut options: serde_json::Value) -> Result<Thread> {
    crate::orchestration::review_host::prepare(&st, &mut n, &mut options)?;
    // Recorded before anything can go wrong with the launch, which may leave the thread behind.
    let hold = options.as_object_mut().and_then(|o| o.remove("hold_pr"));
    let record = options.as_object_mut().and_then(|o| o.remove("delivery"));
    let thread = {
        let round = record.as_ref().map(|r| &r["review"]).filter(|r| r.is_object());
        // Nothing in here waits for anything outside Council.
        let _starting = round.map(|_| autopilot::starting());
        if let Some(round) = round {
            autopilot::check_owed(&st, &n.created_by, round)?;
        }
        let thread = prepare_thread(&st, &n, options)?;
        if let Some(record) = &record {
            if let Err(e) = delivery::enrol(&st.store, &thread, record) {
                st.store.delete_thread(&thread.id)?;
                return Err(e);
            }
        }
        thread
    };
    if let Some(why) = hold.as_ref().and_then(|w| w.as_str()) {
        if let Err(e) = auto_publish::set_aside(&st, &thread.id, why) {
            st.store.delete_thread(&thread.id)?;
            return Err(e);
        }
    }
    let project=st.store.project(&n.project_id)?;
    let account=st.store.account(&n.account_id)?;
    if let Some(i) = n.issue {
        if i <= 0 {
            st.store.delete_thread(&thread.id)?;
            bail!("Issue numbers are positive");
        }
        st.store.set_thread_issue(&thread.id, i)?;
    }
    if n.visual {
        st.store.set_thread_visual(&thread.id, true)?;
    }
    let thread = st.store.thread(&thread.id)?;
    if n.cloud {
        return start_cloud_thread(st, sink, &project, &account, thread, &n.created_by).await;
    }
    // Which computer: the request's, else Settings → Devices (graphical work has its own choice: it uses
    // that computer's apps; its images come back through share_media).
    let s = st.settings();
    // Graphical work keeps its device: that computer was chosen for its apps.
    let (device, moved) = if thread.visual {
        (n.device.clone().or_else(|| Some(s.visual_device.clone())).filter(|d| !d.is_empty()), None)
    } else {
        let repo_here = project.repo_path.is_some() && project.base_branch.is_some();
        local_device(n.device.as_deref(), &s.default_device, &s.devices, &project.id, repo_here)
    };
    let setup = (|| -> Result<()> {
        let base = project.base_branch.as_deref().unwrap_or("main");
        let pattern = match account.kind {
            BackendKind::Claude => &s.claude_branch_pattern,
            BackendKind::Codex => &s.codex_branch_pattern,
        };
        let branch = git::branch_name(pattern, &project.short, thread.number, thread.issue, &thread.title);
        if device.is_some() || (project.repo_path.is_some() && project.base_branch.is_some()) {
            st.store.reserve_branch(&thread.id, &project, &branch, base)?;
        }
        if let Some(dev) = &device {
            let d = crate::devices::get(dev)?;
            launch::check_mapping(&st, &thread, &d, true)?;
            let dir = crate::devices::add_worktree(&d, &project.id, &branch, n.start_from.as_deref().unwrap_or(&base))?;
            st.store.set_thread_worktree(&thread.id, &crate::devices::remote_path(dev, &dir), Some(&branch), Some(&base))?;
            return Ok(());
        }
        match (&project.repo_path, &project.base_branch) {
            (Some(repo), Some(base)) => {
                let dir = launch::local_worktree(&st, &project.id, &branch, &worktree_dir(&st, &project.id, &branch))?;
                if let Some(source) = &n.start_from {
                    workspace::check_branch(source)?;
                    workspace::add_local_from_commit(Path::new(repo), &dir, &branch, |root| {
                        let _ = workspace::git(root, &["--git-dir=.git", "fetch", "-q", "origin", source]);
                        Ok(format!("origin/{source}"))
                    })?;
                } else {
                    git::add_worktree(Path::new(repo), &dir, &branch, base)?;
                }
                st.store.set_thread_worktree(&thread.id, &dir.to_string_lossy(), Some(&branch), Some(base))?;
            }
            _ => {
                let dir = scratch_dir(&st, &project.id, &thread.id);
                let scratch = launch::local_dir(&st, &dir)?;
                workspace::check_destination(&scratch)?;
                crate::paths::private_dir(&scratch)?;
                st.store.set_thread_worktree(&thread.id, &dir.to_string_lossy(), None, None)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = setup {
        st.store.delete_thread(&thread.id)?;
        return Err(e);
    }
    let thread = st.store.thread(&thread.id)?;
    st.store.set_thread_started(&thread.id)?;
    let on_device = thread.worktree_path.as_deref().and_then(crate::devices::split).map(|(d, _)| format!(" on {d}")).unwrap_or_default();
    let where_ = match &thread.branch {
        Some(b) => format!("on branch `{b}`{on_device}"),
        None => "in a scratch folder (this project has no git repo)".into(),
    };
    note(&st, &sink, &thread.id, &format!("Started {} on {} {where_}, profile: {}.", account.kind_label(), account.name, thread.profile.replace('_', " ")));
    if let Some(why) = moved {
        note(&st, &sink, &thread.id, &why);
    }
    // Issue work: claim it on GitHub (labels, assignee, CLAIM comment) when GitHub features are on.
    if let (Some(issue), Some(repo), Some(branch)) = (thread.issue, project.github_repo.clone(), thread.branch.clone()) {
        if st.settings().github_enabled {
            let (st2, sink2, tid, backend, next) = (st.clone(), sink.clone(), thread.id.clone(), account.kind.as_str().to_string(), thread.title.clone());
            let reserved = thread.clone();
            tokio::spawn(async move {
                let msg = match crate::github::claim(&st2, &repo, issue, &backend, &branch, &next,
                    || st2.store.check_worker_target(&reserved, Some(&repo))).await {
                    Ok(()) => format!("Claimed issue #{issue} on GitHub (labels claimed and lane: {backend}, assigned to you, CLAIM comment)."),
                    Err(e) => format!("Couldn't claim issue #{issue} on GitHub: {e:#}"),
                };
                note(&st2, &sink2, &tid, &msg);
            });
        }
    }
    let label = if n.created_by == "user" || crate::orchestration::review_host::assigned(&thread) { st.settings().user_name } else { "Coordinator".into() };
    let it = st.store.add_item(&thread.id, "user", &label, &thread.task, None, None, None)?;
    emit_item(&sink, &it);
    // The cap: extra workers wait in the queue and start when a slot frees.
    let _guard = st.queue_lock.lock().await;
    let hold = dispatch::hold(&st, &thread)?;
    if crate::orchestration::review_host::assigned(&thread) || hold.is_some() || coordinator::running_workers(&st, Some(&thread.id)) + autopilot::reserved_slots(&st) >= st.settings().max_workers as usize {
        st.store.set_thread_kind_status_queued(&thread.id)?;
        if !queue::stage(&st, &sink, &thread)? { return st.store.thread(&thread.id); }
        let reason = if crate::orchestration::review_host::assigned(&thread) {
            "waiting for verified completion and local review authorization"
        } else { hold.as_deref().unwrap_or("worker limit reached") };
        note(&st, &sink, &thread.id, &format!("Queued: {reason} (when it was queued)"));
        emit(&sink, &thread.id, "status", json!({"status": "queued", "generation": thread.generation, "project_id": thread.project_id}));
        if st.settings().cloud_overflow {
            // Offer it to cloud overflow now rather than at the next slot release or heartbeat.
            // The pass waits for the queue lock this launch still holds.
            let (st, sink) = (st.clone(), sink.clone());
            tokio::spawn(async move { queue::recheck(&st, &sink).await });
        }
        return st.store.thread(&thread.id);
    }
    #[cfg(test)]
    test_hooks::admitted(&thread);
    let result = async {
        let spec = worker_spec(&st, &thread).await?;
        worker::spawn(st.clone(), sink.clone(), thread.id.clone(), thread.generation, spec, Some(thread.task.clone().into())).await
    }.await;
    if let Err(e)=result {
        // A correction, reminder or reviewer started outside the queue lock can take the slot
        // between the check above and registration. Nothing launched, so wait in the queue.
        if dispatch::held(&e) && st.store.requeue_unlaunched(&thread)? {
            if !queue::stage(&st, &sink, &thread)? { return st.store.thread(&thread.id); }
            let reason = dispatch::hold(&st, &thread)?.unwrap_or_else(|| "worker limit reached".into());
            note(&st, &sink, &thread.id, &format!("Queued: {reason} (when it was queued)"));
            emit(&sink, &thread.id, "status", json!({"status": "queued", "generation": thread.generation, "project_id": thread.project_id}));
            // The slot may have been released while this launch was preparing, before the entry
            // existed. Check again once this start lets go of the queue lock.
            let (st2, sink2) = (st.clone(), sink.clone());
            tokio::spawn(async move { queue::recheck(&st2, &sink2).await });
            return st.store.thread(&thread.id);
        }
        if st.store.fail_local_start(&thread, &e.to_string())? {
            status_changed(&st, &thread.id, &thread.status, "failed");
        }
        return Err(e);
    }
    st.store.thread(&thread.id)
}

/// A new cloud worker: name its branch, claim its issue, and start the cloud task with its brief.
async fn start_cloud_thread(st: Arc<AppState>, sink: Sink, project: &Project, account: &Account, thread: Thread, created_by: &str) -> Result<Thread> {
    let fail = |e: anyhow::Error| -> Result<Thread> {
        st.store.delete_thread(&thread.id)?;
        Err(e)
    };
    if let Err(e) = cloud::check_cloud_ok(project) {
        return fail(e);
    }
    if thread.visual && account.kind == BackendKind::Claude {
        return fail(anyhow::anyhow!("Graphical Claude cloud work is unsupported. Codex cloud workers capture screenshots and commit them under .council/visuals/"));
    }
    let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
    let claude = account.kind == BackendKind::Claude;
    let settings = st.settings();
    let pattern = if claude { &settings.claude_branch_pattern } else { &settings.codex_branch_pattern };
    let branch = git::branch_name(pattern, &project.short, thread.number, thread.issue, &thread.title);
    let env = project.worker_tools.codex_cloud_env.trim();
    let label = if created_by == "user" { settings.user_name } else { "Coordinator".into() };
    let guard = st.queue_lock.lock().await;
    let item = match st.store.queue_cloud_launch(&thread, project, &branch, &base, (!claude && !env.is_empty()).then_some(env), &label) {
        Ok(item) => item,
        Err(e) => return fail(e),
    };
    emit_item(&sink, &item);
    let thread = st.store.thread(&thread.id)?;
    let hold = match dispatch::hold(&st, &thread)? {
        Some(reason) => Some(reason),
        None => cloud_capacity::hold(&st, &thread),
    };
    // One new cloud worker launches at a time. Another waits in the queue, where the pass after
    // that launch finds it, so its coordinator isn't kept waiting for someone else's download.
    let one = st.cloud_start.clone().try_lock_owned();
    let hold = hold.or_else(|| one.is_err().then(|| "another cloud worker is being launched".into()));
    if let Some(reason) = hold {
        if !queue::stage(&st, &sink, &thread)? { return st.store.thread(&thread.id); }
        note(&st, &sink, &thread.id, &format!("Queued: {reason} (when it was queued)"));
        emit(&sink, &thread.id, "status", json!({"status":"queued","generation":thread.generation,"project_id":thread.project_id}));
        return Ok(thread);
    }
    let claimed = claim_cloud_launch(&st, &thread)?;
    drop(guard);
    let result = match claimed {
        Some(claimed) => run_cloud_launch(&st, &sink, claimed).await,
        None => Ok(()),
    };
    drop(one);
    // Another cloud worker may have been queued because of this launch.
    if st.store.threads(None)?.iter().any(|t| t.cloud && t.status == "queued") {
        queue::recheck_after(st.clone(), sink.clone(), 0);
    }
    result?;
    st.store.thread(&thread.id)
}

/// A new cloud worker that left the queue and is now to be launched, once.
struct CloudClaim {
    thread: Thread,
    claim_issue: bool,
}

/// Only a durable, unconsumed queue entry can start a new cloud task.
/// The queue lock spans the capacity checks and this claim. From here on the worker counts as
/// starting everywhere, so its launch runs without the lock (but with `cloud_start`).
fn claim_cloud_launch(st: &AppState, queued: &Thread) -> Result<Option<CloudClaim>> {
    // Older Codex starts stamped started_at and claimed the issue before
    // checking capacity. Never repeat that external write on upgrade.
    let claim_issue = queued.started_at.is_none();
    let Some(thread) = st.store.claim_cloud_queue(&queued.id)? else { return Ok(None) };
    // The claim moves the row to starting without a status change report.
    throughput::observe(st, &thread, "queued", "starting");
    Ok(Some(CloudClaim { thread, claim_issue }))
}

/// Launch a claimed cloud worker. A failure that can pass (GitHub is slow or unreachable) before
/// the provider was asked for anything puts it back in the queue instead of failing it for good.
async fn run_cloud_launch(st: &Arc<AppState>, sink: &Sink, claimed: CloudClaim) -> Result<()> {
    let CloudClaim { thread, claim_issue } = claimed;
    let id = &thread.id;
    let result = launch_cloud_queue(st.clone(), sink.clone(), &thread, claim_issue).await;
    if let Err(e) = &result {
        if cloud_capacity::try_later(st, sink, &thread, e).await { return Ok(()); }
        let msg = format!("Cloud launch failed: {e:#}");
        if st.store.fail_cloud_start(&thread, &msg)? {
            emit(sink,id,"status",json!({"status":"failed","error":msg,"generation":thread.generation,"project_id":thread.project_id}));
            status_changed(st,id,"starting","failed");
        }
    }
    if result.is_ok() {
        cloud_capacity::launched(st, id);
    }
    result
}

async fn launch_cloud_queue(st: Arc<AppState>, sink: Sink, thread: &Thread, claim_issue: bool) -> Result<()> {
    let project = st.store.project(&thread.project_id)?;
    let account = st.store.account(thread.account_id.as_deref().context("Missing cloud account")?)?;
    let claude = account.kind == BackendKind::Claude;
    if account.kind.as_str() != thread.backend { bail!("Cloud account changed"); }
    if claude && ((thread.profile != "edit_in_worktree" && !autopilot::is_cloud_reviewer(thread)) || thread.model.is_some()
        || crate::chats::exhausted(&st, &account.id)) {
        bail!("Claude cloud profile, model or usage limit prevents launch");
    }
    st.store.check_worker_target(thread,None)?;
    dispatch::require_ready(&st,thread)?;
    let branch = thread.branch.as_deref().context("Missing cloud branch")?;
    let base = thread.base.as_deref().context("Missing cloud base")?;
    let brief = cloud::brief(&project, thread, &worker_rules(&st, thread))?;
    let backend = account.kind.as_str();
    note(&st, &sink, &thread.id, &format!("Requesting a {backend} cloud task on {} (branch `{branch}` from `{base}`).", account.name));
    if claude {
        // Reject changed policy before preparing a remote checkout. The
        // adapter verifies it again immediately before provider dispatch.
        crate::orchestration::launch(&st.store, &st.settings(), &account, Some(&project.id), Some(&thread.id), thread.model.as_deref(), None)?;
        let result = claude_cloud::create(&st, &project, thread, &account, &brief).await;
        // Nothing was asked of Claude yet and the cause can pass: `run_cloud_launch` decides.
        if result.as_ref().is_err_and(|e| autopilot::may_pass(e) || pause::caused(e) || crate::account_gate::caused(e)) && st.store.cloud_unsent(&thread.id)? {
            result?;
            return Ok(());
        }
        let status = if result.is_ok() { "cloud_pending" } else { "failed" };
        let error = result.as_ref().err().map(|e| format!("{e:#}"));
        st.store.finish_cloud_launch(&thread.id, result.as_ref().ok().map(String::as_str), error.as_deref())?;
        emit(&sink, &thread.id, "status", json!({
            "status": status, "error": error, "generation": thread.generation,
            "project_id": thread.project_id, "account_id": thread.account_id,
            "session_id": result.as_ref().ok()
        }));
        status_changed(&st, &thread.id, "starting", status);
        let id = result?;
        note(&st, &sink, &thread.id, &format!("Claude session created at https://claude.ai/code/{id}. Council follows its pushes and check-ins, and replaces it when it goes silent."));
    } else {
        start_codex_cloud(st.clone(), sink.clone(), thread, Some(brief), worker::CloudStart::Create).await?;
    }
    if !claim_issue { return Ok(()); }
    if let (Some(issue), Some(repo)) = (thread.issue, project.github_repo.clone()) {
        if st.settings().github_enabled {
            let (st2, sink2, tid, next) = (st.clone(), sink.clone(), thread.id.clone(), thread.title.clone());
            let branch = branch.to_owned();
            let reserved = thread.clone();
            tokio::spawn(async move {
                let msg = match crate::github::claim(&st2, &repo, issue, backend, &branch, &next,
                    || st2.store.check_worker_target(&reserved, Some(&repo))).await {
                    Ok(()) => format!("Claimed issue #{issue} on GitHub."),
                    Err(e) => format!("Couldn't claim issue #{issue} on GitHub: {e:#}"),
                };
                note(&st2, &sink2, &tid, &msg);
            });
        }
    }
    Ok(())
}

/// Restore a local observer or send an explicit follow-up. Never relaunch.
async fn start_cloud(st: Arc<AppState>, sink: Sink, thread: &Thread, first: Option<String>) -> Result<()> {
    cloud::check_profile(&thread.profile)?;
    st.store.require_cloud_session(thread)?;
    if claude_cloud::applies(thread) {
        return match first {
            Some(message) => claude_cloud::send(&st, &sink, thread, &message).await,
            None => claude_cloud::refresh(&st, &sink, thread).await,
        };
    }
    start_codex_cloud(st, sink, thread, first, worker::CloudStart::Monitor).await
}

async fn start_codex_cloud(st: Arc<AppState>, sink: Sink, thread: &Thread, first: Option<String>, start: worker::CloudStart) -> Result<()> {
    let create = matches!(start, worker::CloudStart::Create);
    let project = st.store.project(&thread.project_id)?;
    cloud::check_branch(&st, &project, thread)?;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    let s = st.settings();
    if thread.backend != "codex" || account.kind != BackendKind::Codex { bail!("Cloud account mismatch"); }
    if thread.base.as_deref() != Some(project.base_branch.as_deref().unwrap_or("main")) {
        bail!("The project's base changed during Codex cloud initialization");
    }
    let program = crate::setup::find_cli(BackendKind::Codex, &s, &st.paths.home)?;
    let model = if create {
        let choice = crate::orchestration::launch(&st.store, &s, &account, Some(&project.id), Some(&thread.id), thread.model.as_deref(), None)?;
        crate::orchestration::events::cloud_model(&st.store, thread, choice)?
    } else {
        // The observer needs the original binding, even if a new turn
        // would be held. Every FIFO head goes through admission separately.
        crate::orchestration::events::cloud_request(&st.store, thread)?
    };
    let cwd = if create {
        cloud::prepare_launcher(&st, &project).await?
    } else {
        cloud::launcher_dir(&st, &project.id, project.github_repo.as_deref().context("Missing repository")?, thread.base.as_deref().context("Missing cloud base")?)
    };
    worker::spawn_bound_cloud(st.clone(), sink, thread, worker::CloudLaunch { program, account, cwd, env: thread.cloud_env.clone().filter(|e| !e.is_empty()), model }, first, start).await
}

/// The commit a review or sign-off covers: the worktree's HEAD, or for a cloud worker its branch's
/// latest commit on GitHub.
pub async fn current_head(st: &AppState, t: &Thread) -> Result<String> {
    if t.cloud {
        let project = st.store.project(&t.project_id)?;
        return cloud::remote_head(st, &project, t).await?.context("The worker's branch isn't on GitHub yet");
    }
    publication::local_head(t)
}

pub(crate) fn note(st: &AppState, sink: &Sink, thread_id: &str, text: &str) {
    if let Ok(it) = st.store.add_item(thread_id, "system", "Council", text, None, None, None) {
        emit_item(sink, &it);
    }
}

pub async fn is_running(st: &AppState, thread_id: &str) -> bool {
    st.workers.lock().await.contains_key(thread_id)
}

pub const WORKER_TMP: &str = ".council-tmp";

/// `<worktree>/.council-tmp`, created and kept out of git (the repo's shared info/exclude).
fn worker_tmp(wt: &Path, common: Option<&Path>) -> Result<PathBuf> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::io::{Read, Write};
    workspace::check_dir(wt)?;
    let tmp = wt.join(WORKER_TMP);
    if tmp.try_exists()? {
        workspace::check_dir(&tmp)?;
    }
    if let Some(common) = common {
        // Never turn repository content into disposable scratch, or follow
        // an exclude file outside the already verified Git directory.
        if !workspace::git(wt, &["ls-files", "--", WORKER_TMP])?.is_empty() {
            bail!("The worker temp folder contains tracked files");
        }
        let info = common.join("info");
        if !info.try_exists()? {
            std::fs::create_dir(&info)?;
        }
        workspace::check_dir(&info)?;
        let mut ex = std::fs::OpenOptions::new().read(true).append(true).create(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(info.join("exclude"))?;
        let meta = ex.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            bail!("Unsafe Git exclude file");
        }
        let mut cur = String::new();
        ex.read_to_string(&mut cur)?;
        if !cur.lines().any(|l| l.trim() == "/.council-tmp/") {
            writeln!(ex, "{}/.council-tmp/", if cur.is_empty() || cur.ends_with('\n') { "" } else { "\n" })?;
        }
    }
    if !tmp.try_exists()? {
        std::fs::create_dir(&tmp)?;
    }
    workspace::check_dir(&tmp)?;
    Ok(tmp)
}

/// A private folder for test data inside the already checked worker temp folder.
const WORKER_TESTS: &str = "council-tests";

fn worker_tests(tmp: &Path) -> Result<PathBuf> {
    workspace::check_dir(tmp)?;
    let (_guard, parent) = workspace::pinned(tmp)?;
    if parent.canonicalize()? != tmp {
        bail!("The worker temp folder changed while preparing it");
    }
    private_child(&parent, WORKER_TESTS, || {})?;
    Ok(tmp.join(WORKER_TESTS))
}

/// Create or reuse `name` in a pinned parent (`workspace::pinned`, guard still held) with mode 0700.
/// A link is refused, and the mode is set only through the descriptor whose owner was checked.
/// `created` runs between creating and opening, so tests can replace the folder there.
fn private_child(parent: &Path, name: &str, mut created: impl FnMut()) -> Result<()> {
    use std::io::ErrorKind;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    let path = parent.join(name);
    let mut retried = false;
    loop {
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        created();
        // Not O_PATH: fchmod needs a real descriptor.
        let dir = match std::fs::OpenOptions::new().read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&path) {
            // Cleaning from the previous turn may remove it just before this open.
            Err(e) if e.kind() == ErrorKind::NotFound && !retried => {
                retried = true;
                continue;
            }
            opened => opened.with_context(|| format!("opening the worker folder {name}"))?,
        };
        // SAFETY: geteuid has no preconditions.
        if dir.metadata()?.uid() != unsafe { libc::geteuid() } {
            bail!("The worker folder {name} belongs to a different user");
        }
        dir.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        return Ok(());
    }
}

/// Only clean a managed local worker directory. Never follow a replacement
/// symlink or walk scratch through a persisted device locator.
///
/// The next turn can write here as soon as this returns: the files are moved aside first, and only
/// deleting what was moved happens in the background.
pub fn clean_worker_tmp(st: &AppState, thread_id: &str) {
    if let Some(old) = detach_worker_tmp(st, thread_id) {
        std::thread::spawn(move || old.delete());
    }
}

fn detach_worker_tmp(st: &AppState, thread_id: &str) -> Option<OldTmp> {
    let t = st.store.thread(thread_id).ok()?;
    if t.kind != "worker" || t.cloud { return None; }
    let raw = t.worktree_path.as_deref().filter(|w| crate::devices::split(w).is_none())?;
    let wt = if let Some(branch) = &t.branch {
        launch::local_worktree(st, &t.project_id, branch, Path::new(raw)).ok()?
    } else {
        let scratch = scratch_dir(st, &t.project_id, thread_id);
        if scratch != Path::new(raw) { return None; }
        launch::local_dir(st, &scratch).ok()?
    };
    let tmp = wt.join(WORKER_TMP);
    workspace::check_dir(&tmp).ok()?;
    if t.branch.is_some() && !workspace::git(&wt, &["ls-files", "--", WORKER_TMP]).ok()?.is_empty() {
        return None;
    }
    detach_tmp(&tmp)
}

/// Files a finished turn left, moved into a private folder that is held open. Deleting goes through
/// these descriptors only, never through the temp folder's entries again.
struct OldTmp {
    parent: (std::fs::File, PathBuf),
    dir: (std::fs::File, PathBuf),
    name: String,
}

impl OldTmp {
    fn delete(self) {
        if let Ok(entries) = std::fs::read_dir(&self.dir.1) {
            for e in entries.flatten() {
                remove_entry(&e.path());
            }
        }
        // Refuses anything but an empty folder. A leftover goes with the next cleanup.
        let _ = std::fs::remove_dir(self.parent.1.join(&self.name));
    }
}

fn is_real_dir(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_dir())
}

fn remove_entry(p: &Path) {
    let _ = if is_real_dir(p) { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
}

/// Empty the temp folder by renaming its entries into a new 0700 folder inside it (same filesystem,
/// already ignored by git). On return the folder is ready for the next turn.
fn detach_tmp(d: &Path) -> Option<OldTmp> {
    use std::os::unix::fs::DirBuilderExt;
    workspace::check_dir(d).ok()?;
    let parent = workspace::pinned(d).ok()?;
    if parent.1.canonicalize().ok()? != d { return None; }
    // Codex keeps its sandbox's mount targets here while a session runs.
    let names: Vec<_> = std::fs::read_dir(&parent.1).ok()?.flatten().map(|e| e.file_name())
        .filter(|n| !n.to_string_lossy().starts_with("codex-")).collect();
    if names.is_empty() { return None; }
    let name = format!(".council-old-{}", uuid::Uuid::new_v4());
    let path = parent.1.join(&name);
    std::fs::DirBuilder::new().mode(0o700).create(&path).ok()?;
    let dir = workspace::pinned(&path).ok()?;
    for n in names {
        let p = parent.1.join(&n);
        let tests = n == WORKER_TESTS && is_real_dir(&p);
        // Some folders can't be renamed (read-only, or a mount). Remove those now, not later.
        if std::fs::rename(&p, dir.1.join(&n)).is_err() {
            remove_entry(&p);
        }
        // This also runs between turns, so the test folder must still be there for the next one.
        if tests {
            let _ = private_child(&parent.1, WORKER_TESTS, || {});
        }
    }
    Some(OldTmp { parent, dir, name })
}

pub(crate) fn verify_review_sha(expected: Option<&str>, head: &str) -> Result<()> {
    let sha = expected.context("Missing expected_sha. Review the current commit again.")?;
    if sha.len() != 40 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        bail!("expected_sha must be the full lowercase 40-character commit SHA");
    }
    if sha != head {
        bail!("The branch moved since review. Review the new commit before recording a verdict.");
    }
    Ok(())
}

/// Release a claimed issue: remove the labels and comment where the work stands.
pub async fn release_issue(st: &AppState, sink: &Sink, thread_id: &str, where_: &str) -> Result<()> {
    let t = st.store.thread(thread_id)?;
    if t.codex_history_only() { bail!("Read-only Codex history cannot release issues"); }
    let project = st.store.project(&t.project_id)?;
    let (Some(issue), Some(repo)) = (t.issue, project.github_repo) else { bail!("This worker isn't working on a GitHub issue") };
    let where_ = if where_.trim().is_empty() { format!("Work so far is on branch {}.", t.branch.clone().unwrap_or_default()) } else { where_.to_string() };
    crate::github::release(st, &repo, issue, &t.backend, &where_,
        || st.store.check_worker_target(&t, Some(&repo))).await?;
    note(st, sink, thread_id, &format!("Released issue #{issue} on GitHub."));
    Ok(())
}

pub(crate) async fn command(st: &AppState, thread_id: &str, cmd: Cmd) -> Result<()> {
    let mut target = st.store.thread(thread_id)?;
    if target.codex_history_only() { bail!("Read-only Codex history has no running worker"); }
    if crate::orchestration::review_host::assigned(&target)
        && !matches!(&cmd, Cmd::Stop | Cmd::Interrupt | Cmd::Answer { allow: false, .. }) {
        bail!("A single-use review cannot receive another turn or additional permissions");
    }
    if claude_cloud::applies(&target) {
        bail!("A Claude web session can't be stopped or interrupted from Council. Mark the thread done to end its work here: Council then tells the session to stop.");
    }
    if matches!(&cmd, Cmd::Send(_)) {
        crate::github::reservation::verify(st, &mut target).await?;
    }
    let w = st.workers.lock().await;
    let entry = w.get(thread_id).context("This worker isn't running")?;
    match cmd {
        Cmd::Send(prompt) if target.cloud => {
            if !prompt.images.is_empty() { bail!("Cloud workers cannot receive images"); }
            enqueue_registered(st, &st.sink(), &target, entry, &prompt.text, "Council", None)
        }
        Cmd::Send(prompt) => send_local_registered(st, &target, entry, prompt),
        other => {
            let stopping = target.kind == "coordinator" && matches!(&other, Cmd::Stop);
            entry.send_for_generation(target.generation, other)?;
            if stopping {
                coordinator::drop_limit_over(st, &target.project_id);
            }
            Ok(())
        }
    }
}

/// Stop or interrupt a seat from the chat, only the one that the user sees there.
pub(crate) async fn control_seat(st: &AppState, project: &str, kind: &str, id: &str, account: &str, generation: i64, cmd: Cmd) -> Result<()> {
    let workers = st.workers.lock().await;
    let stopping = matches!(&cmd, Cmd::Stop);
    st.store.check_seat(project, kind, id, account, generation, stopping)?;
    let cut = matches!(&cmd, Cmd::Interrupt) && status::RUNNING.contains(&st.store.thread(id)?.status.as_str());
    workers.get(id).context("This seat is no longer running")?.send_for_generation(generation, cmd)?;
    if cut {
        st.store.seat_interrupted(id)?;
    }
    if stopping && kind == "coordinator" {
        coordinator::drop_limit_over(st, project);
    }
    Ok(())
}

// The caller holds the worker registry lock. An idle worker must reserve
// its planner slot again at handoff, including for image-only messages.
fn send_local_registered(st: &AppState, target: &Thread, entry: &worker::Registration,
                         prompt: crate::backends::Prompt) -> Result<()> {
    entry.check_generation(target.generation)?;
    crate::outgoing::authorize(&st.store, &target.id, target.account_id.as_deref().unwrap_or_default())?;
    let thread = st.store.thread(&target.id)?;
    if thread.cloud || thread.generation != target.generation || thread.status == "done" {
        bail!("The running seat changed. Refresh before trying again.");
    }
    if thread.kind == "worker" && thread.branch.is_some() {
        st.store.check_worker_target(target, None)?;
    }
    let mut reserved = false;
    if !status::RUNNING.contains(&thread.status.as_str()) {
        if let Some(plan) = dispatch::snapshot(st, &thread)? {
            dispatch::check(&plan, &thread)?;
            if !st.store.set_run_status(&thread.id, thread.generation, "starting", None)? {
                bail!("Worker changed while reserving the turn");
            }
            reserved = true;
        } else if thread.kind == "worker" {
            // Count a local worker's turn as running from the handoff, not from when its loop
            // picks the message up, so a queued start can't take its slot in between.
            if !st.store.set_run_status(&thread.id, thread.generation, "starting", None)? {
                bail!("Worker changed while reserving the turn");
            }
            reserved = true;
        }
    }
    if let Err(e) = entry.send_for_generation(thread.generation, Cmd::Send(prompt)) {
        if reserved {
            st.store.set_run_status(&thread.id, thread.generation, &thread.status, thread.error.as_deref())?;
        }
        return Err(e);
    }
    Ok(())
}

/// Queue before waking the worker. Holding the registry across the insert
/// prevents a replacement run from receiving a stale sender's wakeup.
async fn queue_codex(st: Arc<AppState>, sink: Sink, mut thread: Thread, text: &str, label: &str, receipt: Option<&str>) -> Result<()> {
    if !is_running(&st, &thread.id).await {
        start_cloud(st.clone(), sink.clone(), &thread, None).await?;
        // Registration advances the generation once. Keep the original
        // target binding instead of adopting a later replacement.
        thread.generation += 1;
    }
    let workers = st.workers.lock().await;
    let entry = workers.get(&thread.id).context("Restore the cloud monitor before sending")?;
    enqueue_registered(&st, &sink, &thread, entry, text, label, receipt)
}

fn enqueue_registered(st: &AppState, sink: &Sink, thread: &Thread, entry: &worker::Registration, text: &str, label: &str, receipt: Option<&str>) -> Result<()> {
    entry.check_generation(thread.generation)?;
    crate::outgoing::authorize(&st.store, &thread.id, thread.account_id.as_deref().unwrap_or_default())?;
    st.store.require_cloud_session(thread)?;
    let item = st.store.enqueue_codex_receipt(thread, label, text, receipt)?;
    emit_item(sink, &item);
    if entry.send_for_generation(thread.generation, Cmd::CloudWake).is_err() {
        worker::pause_cloud(st, sink, &thread.id, thread.generation)?;
    }
    Ok(())
}

/// Resolving uncertain delivery never dispatches anything. Each held row
/// needs its own explicit action against the currently displayed generation.
pub async fn recover_cloud(st: &AppState, sink: &Sink, id: &str, generation: i64, item_id: &str, expected: &str) -> Result<()> {
    let workers = st.workers.lock().await;
    let t = st.store.thread(id)?;
    if t.codex_history_only() {
        // No sender exists for this observer. The store also binds the
        // transition to the oldest row and its session, account and environment.
        if expected != "cloud_uncertain" || t.generation != generation
            || t.cloud_monitor.is_none() || workers.contains_key(id)
        {
            bail!("Only a confirmed uncertain message can be acknowledged in read-only history");
        }
        st.store.check_worker_target(&t, None)?;
        crate::orchestration::events::cloud_request(&st.store, &t)?;
        let item = st.store.cloud_transition(id, generation, item_id, "cloud_uncertain", "cloud_acknowledged")?;
        emit(sink, id, "item_updated", json!({"item": item, "generation": generation,
            "project_id": t.project_id, "account_id": t.account_id}));
        return Ok(());
    }
    let entry = workers.get(id).context("Restore the cloud monitor first")?;
    entry.check_generation(generation)?;
    let next = match expected {
        "cloud_uncertain" => "cloud_acknowledged",
        "cloud_pending" | "cloud_rejected" => "cloud_queued",
        _ => bail!("This message cannot be recovered"),
    };
    let item = st.store.cloud_transition(id, generation, item_id, expected, next)?;
    emit(sink, id, "item_updated", serde_json::json!({"item": item}));
    if next == "cloud_queued" {
        if let Err(err) = entry.send_for_generation(generation, Cmd::CloudWake) {
            worker::pause_cloud(st, sink, id, generation)?;
            return Err(err);
        }
    }
    Ok(())
}

/// A message from the user (or the coordinator) to the worker. Starts the session again if needed.
pub async fn send(st: Arc<AppState>, sink: Sink, thread_id: &str, text: &str, from: &str) -> Result<()> {
    send_with(st, sink, thread_id, text, from, &[], None, None).await
}

pub async fn send_with(st: Arc<AppState>, sink: Sink, thread_id: &str, text: &str, from: &str, images: &[String], expected_account: Option<&str>, send_id: Option<&str>) -> Result<()> {
    send_marked(st, sink, thread_id, text, from, images, expected_account, send_id, None).await
}

/// As [send_with], with a marker appended to what the local CLI receives but not to the timeline.
/// Durable instructions use it to recognize the CLI's echo (see `instructions`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn send_marked<'a>(st: Arc<AppState>, sink: Sink, thread_id: &'a str, text: &'a str, from: &'a str, images: &'a [String], expected_account: Option<&'a str>, send_id: Option<&'a str>, marker: Option<&'a str>) -> Boxed<'a, Result<()>> {
    Box::pin(async move {
        let thread = st.store.thread(thread_id)?;
        let reopened = reopen::wanted(&st, &thread, from, text, images, expected_account, send_id)?;
        let _opening = if reopened { Some(reopen::open(&st, &sink, &thread).await?) } else { None };
        let sent = send_now(st.clone(), sink, thread_id, text, from, images, expected_account, send_id, marker).await;
        if reopened { reopen::settled(&st, &thread.id); }
        sent
    })
}

#[allow(clippy::too_many_arguments)]
async fn send_now(st: Arc<AppState>, sink: Sink, thread_id: &str, text: &str, from: &str, images: &[String], expected_account: Option<&str>, send_id: Option<&str>, marker: Option<&str>) -> Result<()> {
    let mut thread = st.store.thread(thread_id)?;
    if expected_account.is_some() && thread.account_id.as_deref() != expected_account {
        bail!("Worker account changed. Check the recipient before attaching images again.");
    }
    if thread.cloud && !images.is_empty() {
        bail!("Cloud workers cannot receive images. Remove the attachments or use a local or device worker.");
    }
    if crate::orchestration::review_host::assigned(&thread) { bail!("Single-use review assignment"); }
    if thread.cloud { cloud::check_profile(&thread.profile)?; }
    let mut prompt = crate::visuals::chat_prompt(&st.paths.data, text, images)?;
    crate::github::reservation::verify(&st, &mut thread).await?;
    if !thread.cloud && thread.kind == "worker" && thread.branch.is_some() { st.store.check_worker_target(&thread, None)?; }
    if thread.status == "done" {
        bail!("This thread is marked done; resume it first");
    }
    let codex = thread.cloud && thread.backend == "codex";
    if thread.cloud {
        st.store.require_cloud_session(&thread)?;
    }
    let attempt = crate::outgoing::Attempt::begin(send_id)?;
    attempt.bind(&st.store.conn(), ("worker", &thread.project_id, thread_id, &thread.account_id,
        &thread.model, thread.cloud, &thread.cloud_env, text, images))?;
    if codex {
        // This durable FIFO entry is also the transport receipt. Never send
        // a second copy through the local prompt channel or wake on replay.
        if let Some(row) = st.store.item_by_ref(thread_id, "user", &attempt.id)? {
            match row.status.as_deref() {
                Some("sent") => return Ok(()), // Already accepted by a pre-FIFO build.
                Some(status) if status.starts_with("cloud_") => {
                    if row.data != Some(json!({"session":thread.session_id,"account":thread.account_id,"env":thread.cloud_env})) {
                        bail!("Cloud session changed. Check delivery history before sending again.");
                    }
                    return Ok(());
                }
                _ => bail!("Delivery uncertain. Check this conversation before sending again."),
            }
        }
        if from != "Council" {
            autopilot::withdraw_question(&st, &sink, &thread).await?;
        }
        queue_codex(st.clone(), sink.clone(), thread.clone(), text, from, Some(&attempt.id)).await?;
    } else {
        let data = (!images.is_empty()).then(|| json!({"images": images}));
        if matches!(from, "Coordinator" | leads::SENDER) { prompt.text = format!("[{from}]: {text}"); }
        if let Some(m) = marker { prompt.text = format!("{}\n\n{m}", prompt.text); }
        let delivered = attempt.deliver(&st.store, &sink, thread_id, from, text, data.as_ref(),
            coordinator::enqueue(&st, &sink, &thread, prompt)).await?;
        if !delivered { return Ok(()); }
    }
    // The message is out, so a failure here only means that the coordinator hears once more.
    if from != "Council" {
        let _ = leads::answered(&st.store, thread_id);
    }
    if !matches!(from, "Coordinator" | "Council" | leads::SENDER) && thread.kind == "worker" {
        let short: String = text.chars().take(300).collect();
        coordinator::note(&st, &sink, &thread.project_id, format!("[Council] The user wrote to thread {} \"{}\": {short}", thread.number, thread.title)).await;
    }
    Ok(())
}

pub async fn answer(st: &AppState, thread_id: &str, item_id: &str, allow: bool, remember: bool) -> Result<()> {
    let it = st.store.item(item_id)?;
    if it.thread_id != thread_id || it.kind != "approval" || it.status.as_deref() != Some("open") {
        bail!("That request isn't open any more");
    }
    command(st, thread_id, Cmd::Answer { item_id: item_id.to_string(), allow, remember }).await
}

pub async fn interrupt(st: &AppState, thread_id: &str) -> Result<()> {
    command(st, thread_id, Cmd::Interrupt).await
}

pub async fn stop(st: &AppState, thread_id: &str) -> Result<()> {
    command(st, thread_id, Cmd::Stop).await
}

async fn stop_and_wait(st: &AppState, thread_id: &str) {
    if command(st, thread_id, Cmd::Stop).await.is_ok() {
        for _ in 0..100 {
            if !is_running(st, thread_id).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

/// Approve every request still waiting from a running session, as "Approve by itself: Everything"
/// would have (a delegating coordinator's own requests and reviews' requests excepted).
pub async fn approve_waiting(st: &Arc<AppState>) {
    for (tid, iid) in st.store.open_approvals().unwrap_or_default() {
        let Ok(t) = st.store.thread(&tid) else { continue };
        // A review's open requests are the ones Council left for the user's own answer.
        if worker::is_review(&t) || !is_running(st, &tid).await {
            continue;
        }
        // Each answer can take a moment, so go by the settings as they are now. Once Everything is turned off, the
        // rest wait for the user.
        let now = st.settings();
        if now.auto_approve != "all" {
            return;
        }
        // Everything never widens a lead (see `leads`) or the assistant.
        if t.kind == "coordinator" && now.coordinator_delegates || crate::assistant::only_delegates(st, &t) {
            continue;
        }
        let _ = answer(st, &tid, &iid, true, false).await;
    }
}

/// Stop a worker before its files or record are removed. A failed Stop can mean that
/// it is still exiting, so only its absence from the registry confirms shutdown.
/// How long a lifecycle change waits for a worker to exit before refusing (as `stop_and_wait` did).
const STOP_CONFIRM: std::time::Duration = std::time::Duration::from_secs(5);

async fn confirm_stopped(st: &AppState, thread_id: &str, limit: std::time::Duration) -> Result<()> {
    let _ = command(st, thread_id, Cmd::Stop).await;
    wait_stopped(st, thread_id, limit).await
}

async fn wait_stopped(st: &AppState, thread_id: &str, limit: std::time::Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + limit;
    while is_running(st, thread_id).await {
        if tokio::time::Instant::now() >= deadline {
            bail!("The worker hasn't stopped yet, so nothing was removed. Try again once it has stopped");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(())
}

/// Start the session again (after Stop, a failure, or an app restart).
pub async fn resume(st: Arc<AppState>, sink: Sink, thread_id: &str, message: Option<String>) -> Result<()> {
    if is_running(&st, thread_id).await {
        bail!("This worker is already running");
    }
    // One resume at a time per worker (the restart, the coordinator and the user can ask at once).
    static RESUMING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    struct Guard(String);
    impl Drop for Guard {
        fn drop(&mut self) {
            RESUMING.lock().unwrap_or_else(|p| p.into_inner()).retain(|x| x != &self.0);
        }
    }
    {
        let mut r = RESUMING.lock().unwrap_or_else(|p| p.into_inner());
        if r.iter().any(|x| x == thread_id) {
            bail!("This worker is already being resumed");
        }
        r.push(thread_id.to_string());
    }
    let _guard = Guard(thread_id.to_string());
    let mut thread = st.store.thread(thread_id)?;
    if thread.codex_history_only() && message.is_none() {
        // Refresh only the retained view. No registration, account lookup,
        // launcher preparation, status transition or coordinator wakeup.
        let monitor = thread.cloud_monitor.context("No confirmed Codex task history")?;
        emit(&sink, thread_id, "cloud_monitor", json!({"monitor":monitor,
            "cloud_status":thread.cloud_status,
            "session_id":thread.session_id, "generation":thread.generation,
            "project_id":thread.project_id, "account_id":thread.account_id}));
        return Ok(());
    }
    if crate::orchestration::review_host::assigned(&thread) { bail!("Review delivery cannot be replayed"); }
    crate::github::reservation::verify(&st, &mut thread).await?;
    if thread.cloud {
        cloud::check_profile(&thread.profile)?;
        st.store.require_cloud_session(&thread)?;
    } else if thread.kind == "worker" && thread.branch.is_some() {
        st.store.check_worker_target(&thread, None)?;
    }
    let msg = message.filter(|m| !m.trim().is_empty());
    if thread.cloud && thread.backend == "codex" {
        if let Some(m) = msg {
            crate::chats::validate_prompt(&m)?;
            let label = st.settings().user_name;
            return queue_codex(st, sink, thread, &m, &label, None).await;
        }
        return start_cloud(st, sink, &thread, None).await;
    }
    if let Some(m) = &msg {
        let label = st.settings().user_name;
        let it = st.store.add_item(thread_id, "user", &label, m, None, None, None)?;
        emit_item(&sink, &it);
    }
    if claude_cloud::applies(&thread) {
        return start_cloud(st, sink, &thread, msg).await;
    }
    note(&st, &sink, thread_id, "Resumed.");
    let spec = worker_spec(&st, &thread).await?;
    worker::spawn(st.clone(), sink, thread_id.to_string(), thread.generation, spec, msg.map(Into::into)).await
}

/// Sessions don't carry across accounts or CLIs, so switching starts a fresh session with a handoff.
pub async fn switch(st: Arc<AppState>, sink: Sink, thread_id: &str, account_id: &str, model: Option<String>) -> Result<()> {
    let account = st.store.account(account_id)?;
    let before = st.store.thread(thread_id)?;
    if crate::orchestration::review_host::assigned(&before) { bail!("Review destination is fixed"); }
    let model = crate::orchestration::standard_for(account.kind, model.filter(|m| !m.is_empty()));
    crate::orchestration::launch(&st.store, &st.settings(), &account, Some(&before.project_id), Some(thread_id), model.as_deref(), None)?;
    if before.cloud {
        bail!("A cloud worker can't move to another account; start a new one from its branch instead");
    }
    let mut target = before.clone();
    target.backend = account.kind.as_str().to_owned();
    target.account_id = Some(account.id.clone());
    target.model = model;
    if target.account_id != before.account_id { target.session_id=None; }
    dispatch::require_ready(&st, &target)?;
    if before.branch.is_some() { st.store.check_worker_target(&before, None)?; }
    let spec=spec_for(&st,&target).await?;
    confirm_stopped(&st, thread_id, STOP_CONFIRM).await?;
    let thread = st.store.thread(thread_id)?;
    let old = thread.account_id.as_deref().and_then(|a| st.store.account(a).ok()).map(|a| a.name).unwrap_or_else(|| "another assistant".into());
    if before.generation != thread.generation {
        bail!("The worker changed during the switch");
    }
    let resume = thread.account_id.as_deref() == Some(account_id) && thread.backend == account.kind.as_str() && thread.session_id.is_some();
    let handoff = if resume { None } else { Some(handoff_summary(&st, &thread, &old)?) };
    worker::spawn_prepared(st.clone(),sink.clone(),thread_id.to_owned(),thread.generation,spec,handoff.map(Into::into),Some(&target)).await?;
    if resume {
        note(&st, &sink, thread_id, "Resuming this account's session with the new launch settings.");
    } else {
        note(&st, &sink, thread_id, &format!("Switched from {old} to {}. The new session starts with a summary of the work so far.", account.name));
    }
    Ok(())
}

/// A plain summary built from the timeline and git, no model call.
pub fn handoff_summary(st: &AppState, thread: &Thread, old: &str) -> Result<String> {
    let items = st.store.items(&thread.id, None)?;
    let mut s = format!("You're taking over this task from {old}. Their session can't be moved, so here is where things stand.\n\nTask:\n{}\n", thread.task);
    s.push_str("\nDecisions (recorded answers):\n");
    for d in st.store.decisions(&thread.project_id)?.iter().filter(|d| d.thread_id == thread.id && d.answer.is_some()).take(5) {
        s.push_str(&format!("- {:.180} → {:.220}\n", d.question, d.answer.as_deref().unwrap_or_default()));
    }
    s.push_str(&delivery::standing(st, thread));
    s.push_str("\nTests (observed commands only, verify outcomes):\n");
    for it in items.iter().rev().filter(|i| i.kind == "tool" && ["test", "check", "build"].iter().any(|k| i.text.contains(*k))).take(5) {
        s.push_str(&format!("- {:.200} [{}]\n", it.text, it.status.as_deref().unwrap_or("unknown")));
    }
    s.push_str("\nIssues (recent errors, may be resolved):\n");
    for it in items.iter().rev().filter(|i| i.kind == "error" || i.status.as_deref() == Some("error")).take(4) {
        s.push_str(&format!("- {:.200}\n", it.text));
    }
    let said: Vec<&Item> = items.iter().filter(|i| i.kind == "assistant").collect();
    if !said.is_empty() {
        s.push_str("\nTheir last messages:\n");
        for i in said.iter().rev().take(3).rev() {
            s.push_str(&format!("- {}\n", i.text.chars().take(500).collect::<String>()));
        }
    }
    s.push_str("\nFiles and recent work:\n");
    let tools: Vec<&str> = items.iter().filter(|i| i.kind == "tool").map(|i| i.text.as_str()).collect();
    if !tools.is_empty() {
        s.push_str(&format!("\nThey ran {} tool calls; the last few:\n", tools.len()));
        for t in tools.iter().rev().take(3).rev() {
            s.push_str(&format!("- {}\n", t.chars().take(200).collect::<String>()));
        }
    }
    if let (Some(wt), Some(base)) = (&thread.worktree_path, &thread.base) {
        if let Ok(ch) = git::changes(Path::new(wt), base) {
            if !ch.is_empty() {
                s.push_str("\nFiles changed on this branch so far:\n");
                for c in ch.iter().take(40) {
                    s.push_str(&format!("- {} ({}, +{} -{})\n", c.path, c.status, c.added, c.removed));
                }
            }
        }
    }
    s.push_str("\nCheck the current state of the files yourself, then continue the task.");
    Ok(s)
}

pub async fn mark_done(st: &Arc<AppState>, sink: &Sink, thread_id: &str) -> Result<()> {
    // Its reservations and files are released below: only once the process is confirmed gone.
    confirm_stopped(st, thread_id, STOP_CONFIRM).await?;
    // Launches register under this lock, so none can start before the cleanup has moved the old files.
    let workers = st.workers.lock().await;
    let t = crate::store::Store::thread_in(&st.store.conn(), thread_id)?;
    finish(st, sink, workers, t).await
}

/// `seen` is still in the same run, task and turn, and no message to it is on its way. Whoever
/// decides something from a snapshot checks this before acting on it: anyone may have started
/// another turn while a branch or a verdict was being read.
pub(crate) fn same_turn(st: &AppState, seen: &Thread) -> Result<bool> {
    Ok(same_run(st, seen)? && !message_underway(st, &seen.id)?)
}

/// [`same_turn`], whatever message is waiting.
pub(crate) fn same_run(st: &AppState, seen: &Thread) -> Result<bool> {
    let turn = |t: &Thread| t.cloud_monitor.as_ref().map(|m| (m.since, m.last_event));
    let now = st.store.thread(&seen.id)?;
    Ok(now.generation == seen.generation && now.session_id == seen.session_id && now.status == seen.status
        && turn(&now) == turn(seen))
}

fn message_underway(st: &AppState, thread_id: &str) -> Result<bool> {
    Ok(st.store.cloud_head(thread_id)?.is_some_and(|i|
        matches!(i.status.as_deref(), Some("cloud_pending" | "cloud_queued" | "cloud_sending" | "cloud_retry"))))
}

/// Mark done only the turn that was `seen`. False when the thread has moved on: it is left alone.
pub(crate) async fn mark_done_if(st: &Arc<AppState>, sink: &Sink, seen: &Thread) -> Result<bool> {
    mark_seen_done(st, sink, seen, None).await
}

/// As [mark_done_if], for a worker whose commit passed review: an error ([publication::Failed]) when a
/// failure of that commit stands by the time it is stored.
pub(crate) async fn mark_passed_if(st: &Arc<AppState>, sink: &Sink, seen: &Thread, head: &str) -> Result<bool> {
    mark_seen_done(st, sink, seen, Some(head)).await
}

async fn mark_seen_done(st: &Arc<AppState>, sink: &Sink, seen: &Thread, passed: Option<&str>) -> Result<bool> {
    // A web session has no process or turn here. Messages to it go out under their own lock, so
    // either this sees the message or the message finds the thread done.
    let web = claude_cloud::applies(seen);
    let _sends = if web { Some(claude_cloud::hold_sends(st, &seen.id).await) } else { None };
    {
        // Messages are queued, and turns started, under this lock.
        let workers = st.workers.lock().await;
        if !same_turn(st, seen)? {
            return Ok(false);
        }
        if let Some(entry) = workers.get(&seen.id) {
            let _ = entry.send_for_generation(seen.generation, Cmd::Stop);
        }
    }
    wait_stopped(st, &seen.id, STOP_CONFIRM).await?;
    let workers = st.workers.lock().await;
    let t = crate::store::Store::thread_in(&st.store.conn(), &seen.id)?;
    // Stopping changes its status and monitor, but not its run.
    if workers.contains_key(&seen.id) || t.generation != seen.generation || t.session_id != seen.session_id
        || status::RUNNING.contains(&t.status.as_str()) || message_underway(st, &seen.id)?
        // A reviewer writes nothing, so an unfinished one loses nothing.
        || (web && t.profile != "read_only" && !autopilot::web_session_settled(&st.store, &t)?) {
        return Ok(false);
    }
    finish_passed(st, sink, workers, t, passed).await?;
    Ok(true)
}

type Workers<'a> = tokio::sync::MutexGuard<'a, std::collections::HashMap<String, worker::Registration>>;

fn finish<'a>(st: &'a Arc<AppState>, sink: &'a Sink, workers: Workers<'a>, t: Thread) -> Boxed<'a, Result<()>> {
    finish_passed(st, sink, workers, t, None)
}

fn finish_passed<'a>(st: &'a Arc<AppState>, sink: &'a Sink, workers: Workers<'a>, t: Thread, passed: Option<&'a str>) -> Boxed<'a, Result<()>> {
    Box::pin(finish_now(st, sink, workers, t, passed))
}

async fn finish_now(st: &Arc<AppState>, sink: &Sink, workers: Workers<'_>, t: Thread, passed: Option<&str>) -> Result<()> {
    let thread_id = t.id.as_str();
    let proof = crate::optimization::completion::verify(st, &t).await;
    let applied = st.store.finish_passed_worker(thread_id, t.generation, proof.as_ref(), passed)?;
    // Released before anything below can start a worker (which takes the same lock).
    drop(workers);
    web_watch::clean_up(st, &t);
    emit(sink, thread_id, "status", json!({"status": "done", "generation": t.generation, "project_id": t.project_id}));
    if applied && t.status != "done" {
        leads::worker_done(st, sink, &t).await;
    }
    if applied {
        if t.status == "done" {
            coordinator::start_queued(st, sink).await;
        } else {
            status_changed(st, thread_id, &t.status, "done");
        }
    } else if crate::optimization::notices::pending(st, &t.project_id) {
        crate::optimization::notices::schedule(st, &t.project_id);
    }
    Ok(())
}

/// "Re-run with approval" for an action the CLI refused under the worker's profile: allow exactly
/// that action for this worker, restart the session, and ask it to try again.
pub async fn rerun_denied(st: Arc<AppState>, sink: Sink, thread_id: &str, item_id: &str) -> Result<()> {
    if crate::orchestration::review_host::assigned(&st.store.thread(thread_id)?) {
        bail!("Single-use reviews cannot be retried with extra permissions");
    }
    let it = st.store.item(item_id)?;
    if it.thread_id != thread_id || it.kind != "denied" {
        bail!("That isn't a denied action");
    }
    let tool = it.data.as_ref().and_then(|d| d["tool"].as_str()).unwrap_or("").to_string();
    let cmd = it.data.as_ref().and_then(|d| d["input"]["command"].as_str()).map(String::from);
    let rule = match (&tool[..], &cmd) {
        ("Bash", Some(c)) if !c.contains([',', '\n', '(', ')']) => format!("Bash({c})"),
        ("Bash", _) => bail!("This command can't be approved as a single rule; run it yourself or change the profile"),
        (t, _) if t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !t.is_empty() => t.to_string(),
        _ => bail!("Unknown tool"),
    };
    let mut thread = st.store.thread(thread_id)?;
    if thread.backend != "claude" {
        bail!("Only Claude workers deny actions without asking");
    }
    if !thread.extra_allow.contains(&rule) {
        thread.extra_allow.push(rule.clone());
        st.store.set_thread_extra_allow(thread_id, &thread.extra_allow)?;
    }
    st.store.update_item(item_id, None, None, Some("approved"))?;
    confirm_stopped(&st, thread_id, STOP_CONFIRM).await?;
    let what = cmd.unwrap_or(tool);
    resume(st, sink, thread_id, Some(format!("I approved this action, which was blocked before: `{what}`. Please run it now and continue."))).await
}

/// Remove a worker that never got going, for its coordinator: still queued, or a cloud launch that
/// ended without a session a while ago. Anything else, or that the user started, stays the user's to remove.
pub async fn remove_unstarted(st: &AppState, thread_id: &str) -> Result<Thread> {
    // Every start from the queue holds this lock from its check to its claim.
    let _queue = st.queue_lock.lock().await;
    let _removal = worker::claim_removal(st, thread_id).await?;
    let t = st.store.thread(thread_id)?;
    let queued = t.status == "queued" && t.generation == 0 && t.session_id.is_none();
    if t.kind != "worker" || !(queued || t.launch_quiet(crate::store::now_ms())) || st.workers.lock().await.contains_key(thread_id) {
        bail!("Not removed: thread {} ({}) isn't waiting for its first start, and it isn't a cloud launch that ended without a session over 45 minutes ago", t.number, t.title);
    }
    if crate::optimization::holds::outlives_removal(&st.store.conn(), &t.id)? {
        bail!("Not removed: thread {} ({}) may have reached its provider. It takes no slot any more. Its record shows the user what may still run", t.number, t.title);
    }
    if !matches!(t.created_by.as_str(), "coordinator" | "cloud-review") {
        bail!("Not removed: a coordinator didn't start thread {} ({}). Only the user can remove it", t.number, t.title);
    }
    let mut waiting = vec![];
    for other in st.store.threads(Some(&t.project_id))? {
        let needs = other.kind == "worker" && other.id != t.id && other.status != "done"
            && dispatch::facts(&st.store, &other.id)?["dependencies"].as_array().is_some_and(|d| d.iter().any(|d| d == &t.id));
        if needs {
            waiting.push(other.number.to_string());
        }
    }
    if !waiting.is_empty() {
        bail!("Not removed: thread {} depends on thread {} ({}) and would wait forever", waiting.join(", "), t.number, t.title);
    }
    // A local worker got its worktree or scratch folder before it was queued.
    remove_claimed(st, &t.id, true, false, STOP_CONFIRM).await?;
    Ok(t)
}

/// Let a queued worker start that Council held because newer ones were started (see `overtaken`).
pub fn keep_queued(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    overtaken::keep(st, t)?;
    note(st, sink, &t.id, "The coordinator kept this worker. It starts when there is room.");
    queue::recheck_after(st.clone(), sink.clone(), 0);
    Ok(())
}

/// Remove a thread. Its worktree is deleted only if `delete_worktree` (and only if clean, unless
/// `force`). The branch is never deleted.
pub async fn remove_thread(st: &AppState, thread_id: &str, delete_worktree: bool, force: bool) -> Result<()> {
    // A normal exit can take 5 seconds (process, then stderr) before it unregisters.
    remove_thread_within(st, thread_id, delete_worktree, force, std::time::Duration::from_secs(15)).await
}

async fn remove_thread_within(st: &AppState, thread_id: &str, delete_worktree: bool, force: bool, limit: std::time::Duration) -> Result<()> {
    // Held until the record is gone: nothing may relaunch into a folder being removed.
    let _removal = worker::claim_removal(st, thread_id).await?;
    remove_claimed(st, thread_id, delete_worktree, force, limit).await
}

/// The caller holds the worker's removal claim.
async fn remove_claimed(st: &AppState, thread_id: &str, delete_worktree: bool, force: bool, limit: std::time::Duration) -> Result<()> {
    let thread = st.store.thread(thread_id)?;
    if thread.kind != "worker" {
        bail!("Only worker threads can be removed");
    }
    let project = st.store.project(&thread.project_id)?;
    // A force confirmation covers known changes, never a failed Git lookup.
    // Verify the whole local mapping before stopping the worker.
    let mut local = None;
    if delete_worktree && !thread.cloud && thread.branch.is_some() {
        let path = thread.worktree_path.as_deref().context("Missing worktree path")?;
        let branch = thread.branch.as_deref().context("Missing worktree branch")?;
        if let Some((dev, dir)) = crate::devices::split(path) {
            let d = crate::devices::get(dev)?;
            launch::check_mapping(st, &thread, &d, false)?;
            crate::devices::worktree(&d, &project.id, branch, dir)?;
        } else {
            let repo = project.repo_path.as_deref().context("Missing project repository")?;
            let cwd = launch::local_worktree(st, &project.id, branch, Path::new(path))?;
            local = Some(workspace::inspect_local(&cwd, Path::new(repo), branch)?);
        }
        if git::is_dirty(Path::new(path)).context("Cannot verify worktree state")? && !force {
            bail!("The worktree has uncommitted changes");
        }
    }
    // Even when the worktree is kept: deleting the record frees its reservations.
    confirm_stopped(st, thread_id, limit).await?;
    if thread.branch.is_some() && !thread.cloud && delete_worktree {
        let path = thread.worktree_path.as_deref().context("Missing worktree path")?;
        if let Some((dev, dir)) = crate::devices::split(path) {
            let d = crate::devices::get(dev)?;
            launch::check_mapping(st, &thread, &d, false)?;
            let target = crate::devices::worktree(&d, &project.id, thread.branch.as_deref().unwrap(), dir)?;
            tokio::task::spawn_blocking(move || crate::devices::remove_worktree(&d, target, force)).await??;
        } else {
            // Rechecks the same identity now that the worker has stopped.
            local.context("Worktree was not verified")?.remove_local(force)?;
        }
    } else if thread.branch.is_none() && thread.kind == "worker" {
        let scratch = st.paths.projects().join(&project.id).join("scratch").join(&thread.id);
        if thread.worktree_path.as_deref().map(Path::new) == Some(scratch.as_path()) && scratch.try_exists()? {
            let cwd = launch::local_dir(st, &scratch)?;
            workspace::check_dir(&cwd)?;
            std::fs::remove_dir_all(cwd)?;
        }
    }
    st.store.delete_thread(thread_id)
}

#[derive(Serialize)]
pub struct ThreadView {
    pub thread: Thread,
    pub items: Vec<Item>,
    pub has_older: bool,
    pub revision: String,
    pub unchanged: bool,
    pub decisions: Vec<crate::store::Decision>,
    pub running: bool,
    pub dirty: Option<bool>,
    pub git_error: Option<String>,
    /// Where its commits stand (local workers with a branch).
    pub delivery: Option<git::Delivery>,
}

pub async fn thread_view(st: &AppState, thread_id: &str, limit: Option<u32>, known: Option<&str>, message_ids: Option<&[String]>) -> Result<ThreadView> {
    if message_ids.is_some_and(|ids| ids.len() > 16) {
        bail!("Too many assistant messages requested");
    }
    let thread = st.store.thread(thread_id)?;
    // A positive limit requests the fast timeline. Zero asks for Git metadata only.
    let revision = serde_json::to_string(&(thread_id, &thread.session_id, limit, st.store.thread_revision(thread_id)?))?;
    let unchanged = message_ids.is_none() && known == Some(revision.as_str());
    let (items, has_older) = match limit {
        _ if message_ids.is_some() => {
            let mut rows = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for id in message_ids.unwrap() {
                if seen.insert(id) {
                    rows.extend(st.store.assistant_item(thread_id, id)?);
                }
            }
            (rows, false)
        },
        _ if unchanged => (Vec::new(), false),
        Some(0) => (Vec::new(), false),
        Some(n) => st.store.timeline(thread_id, n, false, None)?,
        None => (st.store.items(thread_id, None)?, false),
    };
    let metadata = limit.unwrap_or(0) == 0;
    let (delivery, git_error) = if metadata {
        match checked_delivery(&thread) {
            Ok(info) => (info, None),
            Err(e) => (None, Some(format!("Cannot verify Git worktree: {e:#}"))),
        }
    } else {
        (None, None)
    };
    let dirty = delivery.as_ref().map(|d| d.uncommitted);
    let decisions = if limit == Some(0) {
        Vec::new()
    } else {
        st.store.project_decisions(&thread.project_id, true)?.into_iter().filter(|d| d.thread_id == thread_id).collect()
    };
    let running = st.workers.lock().await.get(thread_id).is_some_and(|entry| entry.check_generation(thread.generation).is_ok());
    Ok(ThreadView { revision, unchanged, decisions, items, has_older, running, thread, dirty, delivery, git_error })
}

/// Where a local worker's commits stand (None for cloud workers, seats and scratch folders).
pub fn delivery_of(t: &Thread) -> Option<git::Delivery> {
    checked_delivery(t).ok().flatten()
}

fn checked_delivery(t: &Thread) -> Result<Option<git::Delivery>> {
    if t.cloud || t.kind != "worker" || t.branch.is_none() {
        return Ok(None);
    }
    let wt = t.worktree_path.as_deref().context("Missing worktree path")?;
    let branch = t.branch.as_deref().context("Missing worktree branch")?;
    git::delivery(Path::new(wt), branch, t.base.as_deref().unwrap_or("main")).map(Some)
}

pub fn changes(st: &AppState, thread_id: &str) -> Result<Vec<git::FileChange>> {
    let t = st.store.thread(thread_id)?;
    if t.cloud {
        bail!("This is a cloud worker: its changes are on its branch on GitHub");
    }
    match (&t.worktree_path, &t.base, &t.branch) {
        (Some(wt), Some(base), Some(_)) => git::changes(Path::new(wt), base),
        _ => bail!("This worker has no git worktree (the project has no repo)"),
    }
}

#[derive(Serialize)]
pub struct WorkerRow {
    pub thread: Thread,
    pub project_name: String,
    pub account_name: String,
    pub running: bool,
    /// Hidden from the board and the thread list (see `orchestration::archive`).
    pub archived: bool,
    /// The worker this one was started to review.
    pub review_of: Option<String>,
}

pub async fn workers(st: &AppState) -> Result<Vec<WorkerRow>> {
    let projects = st.store.projects()?;
    let accounts = st.store.accounts()?;
    let threads = st.store.threads(None)?;
    let archived = crate::orchestration::archive::archived(&st.store.conn(), None)?;
    let mut review_of = st.store.review_targets()?;
    let running = st.workers.lock().await;
    Ok(threads
        .into_iter()
        .filter(|t| t.kind == "worker")
        .map(|t| WorkerRow {
            project_name: projects.iter().find(|p| p.id == t.project_id).map(|p| p.name.clone()).unwrap_or_default(),
            account_name: accounts.iter().find(|a| Some(&a.id) == t.account_id.as_ref()).map(|a| a.name.clone()).unwrap_or_else(|| "removed account".into()),
            running: running.get(&t.id).is_some_and(|entry| entry.check_generation(t.generation).is_ok()),
            archived: archived.contains(&t.id),
            review_of: review_of.remove(&t.id),
            thread: t,
        })
        .collect())
}

impl Account {
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            BackendKind::Claude => "Claude",
            BackendKind::Codex => "Codex",
        }
    }
}

#[cfg(test)]
mod tests {
    mod merge_keeper_tests;
    mod publication_tests;
    mod review_routing_tests;
    mod cloud_autopilot_tests;
    mod web_watch_tests;
    mod stall_tests;
    mod cloud_launch_tests;
    mod dispatch_tests;
    mod overflow_tests;
    mod leads_tests;
    mod reopen_tests;
    mod worker_list_tests;
    #[path = "player_reports_tests.rs"]
    mod player_reports_tests;
    use super::*;
    use crate::paths::Paths;
    use crate::settings::Settings;
    use crate::store::Store;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    #[test]
    fn cleanup_project_folder_removes_legacy_and_scoped_launchers() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir_in("/dev/shm")?;
        let st = AppState::new(Paths::under(tmp.path()), Store::in_memory()?, Settings::default());
        let root = st.paths.projects().join("demo");
        let other = cloud::launcher_dir(&st, "other", "org/demo", "main");
        fs::create_dir_all(&other)?;
        fs::write(other.join("keep"), b"other project")?;
        for cache in [
            root.join("cloud-launcher"),
            cloud::launcher_dir(&st, "demo", "org/demo", "main"),
            cloud::launcher_dir(&st, "demo", "org/demo", "next"),
            cloud::launcher_dir(&st, "demo", "org/demo", "next").with_extension("partial"),
        ] {
            fs::create_dir_all(cache.join(".git"))?;
            std::os::unix::fs::symlink(&other, cache.join("link"))?;
        }
        cleanup_project_folder(&root)?;
        assert!(!root.exists());
        assert_eq!(fs::read(other.join("keep"))?, b"other project");
        Ok(())
    }

    #[test]
    fn cleanup_project_folder_preserves_unrecognized_launcher_contents() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir_in("/dev/shm")?;
        let root = tmp.path().join("demo");
        let scopes = root.join("cloud-launchers");
        let cache = scopes.join("a".repeat(64));
        fs::create_dir_all(cache.join(".git"))?;
        let keep = [
            scopes.join("notes"), scopes.join("A".repeat(64)), scopes.join("a".repeat(63)),
            root.join("worktrees/topic"), root.join("cloud-launchers-backup"),
        ];
        for dir in &keep {
            fs::create_dir_all(dir)?;
            fs::write(dir.join("keep"), b"retained")?;
        }
        let file = scopes.join("b".repeat(64));
        fs::write(&file, b"file")?;
        assert!(cleanup_project_folder(&root).is_err());
        assert!(!cache.exists());
        assert_eq!(fs::read(file)?, b"file");
        for dir in keep {
            assert_eq!(fs::read(dir.join("keep"))?, b"retained");
        }
        Ok(())
    }

    #[test]
    fn cleanup_project_folder_refuses_launcher_symlinks() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir_in("/dev/shm")?;
        let key = "a".repeat(64);
        let target = tmp.path().join("outside");
        fs::create_dir_all(target.join(&key))?;
        let sentinel = target.join(&key).join("keep");
        fs::write(&sentinel, b"retained")?;
        for name in ["cloud-launcher", "cloud-launchers", &format!("cloud-launchers/{key}")] {
            let project = tempfile::tempdir_in(tmp.path())?;
            let link = project.path().join(name);
            fs::create_dir_all(link.parent().unwrap())?;
            symlink(&target, &link)?;
            assert!(cleanup_project_folder(project.path()).is_err());
            assert!(link.is_symlink());
            assert_eq!(fs::read(&sentinel)?, b"retained");
        }
        let alias = tmp.path().join("projects");
        symlink(&target, &alias)?;
        let cache = target.join(&key).join("cloud-launcher");
        fs::create_dir(&cache)?;
        assert!(cleanup_project_folder(&alias.join(&key)).is_err());
        assert!(cache.is_dir());
        Ok(())
    }

    #[tokio::test]
    async fn keeping_worktree_survives_thread_then_project_deletion() {
        // This fixture never starts a CLI or accesses a repository.
        let tmp = tempfile::tempdir().unwrap();
        let st = AppState::new(Paths::under(tmp.path()), Store::in_memory().unwrap(), Settings::default());
        let p = st.store.create_project(&ProjectInput { name: "Fixture".into(), short: "fx".into(), ..Default::default() }).unwrap();
        let t = st.store.create_thread(&p.id, "Test", "test", "claude", "fixture", None, "edit_in_worktree", "user").unwrap();
        let root = st.paths.projects().join(&p.id);
        let wt = worktree_dir(&st, &p.id, "fixture/nested");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("sentinel"), b"retained").unwrap();
        std::fs::write(root.join("unknown"), b"unrecognized").unwrap();
        std::fs::create_dir(root.join("files")).unwrap();
        st.store.reserve_branch(&t.id, &p, "fixture/nested", "main").unwrap();
        st.store.set_thread_worktree(&t.id, &wt.to_string_lossy(), Some("fixture/nested"), Some("main")).unwrap();
        // An ordinary directory with no Git metadata must never look clean.
        let meta = thread_view(&st, &t.id, Some(0), None, None).await.unwrap();
        assert!(meta.git_error.is_some());
        assert!(meta.dirty.is_none() && meta.delivery.is_none());
        assert!(remove_thread(&st, &t.id, true, true).await.is_err());
        assert!(st.store.thread(&t.id).is_ok());
        remove_thread(&st, &t.id, false, false).await.unwrap();
        assert!(st.store.thread(&t.id).is_err());
        let deleted = delete_project(&st, &p.id).await.unwrap();
        assert!(deleted.cleanup_warning.unwrap().contains("worktrees preserved"));
        assert_eq!(std::fs::read(wt.join("sentinel")).unwrap(), b"retained");
        assert_eq!(std::fs::read(root.join("unknown")).unwrap(), b"unrecognized");
        assert!(!root.join("files").exists());
    }

    struct LinkedWorker {
        _home: tempfile::TempDir,
        main: PathBuf,
        linked: PathBuf,
        st: AppState,
        input: ProjectInput,
        project: Project,
        thread: Thread,
        wt: PathBuf,
    }

    // Disposable repositories only. Nothing here starts a CLI.
    fn linked_worker() -> Result<LinkedWorker> {
        let (home, main, linked) = workspace::tests::fixture()?;
        let paths = Paths::under(home.path());
        paths.ensure()?;
        let st = AppState::new(paths, Store::in_memory()?, Settings::default());
        let input = ProjectInput {
            name: "Linked".into(), short: "ln".into(),
            repo_path: Some(linked.to_string_lossy().into_owned()), base_branch: Some("main".into()), ..Default::default()
        };
        let project = st.store.create_project(&input)?;
        let branch = "fixture/task";
        let thread = st.store.create_thread(&project.id, "Test", "test", "claude", "fixture", None, "edit_in_worktree", "user")?;
        let wt = worktree_dir(&st, &project.id, branch);
        git::add_worktree(&linked, &wt, branch, "main")?;
        st.store.reserve_branch(&thread.id, &project, branch, "main")?;
        st.store.set_thread_worktree(&thread.id, wt.to_str().unwrap(), Some(branch), Some("main"))?;
        Ok(LinkedWorker { _home: home, main, linked, st, input, project, thread, wt })
    }

    #[tokio::test]
    async fn worktree_removal_waits_for_confirmed_shutdown() -> Result<()> {
        let LinkedWorker { _home, st, thread, wt, .. } = linked_worker()?;
        let remove = |ms| remove_thread_within(&st, &thread.id, true, true, Duration::from_millis(ms));
        let kept = || wt.join(".git").is_file() && st.store.thread(&thread.id).is_ok();

        // Told to stop, but never confirmed. Force makes no difference.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(thread.id.clone(), worker::Registration::fixture(thread.generation, tx));
        assert!(remove(100).await.unwrap_err().to_string().contains("hasn't stopped"));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
        assert!(kept());
        // No longer listening, but not finished either.
        drop(rx);
        assert!(remove(100).await.unwrap_err().to_string().contains("hasn't stopped"));
        assert!(kept());
        // Keeping the worktree would still delete the record and its reservations.
        let record_only = remove_thread_within(&st, &thread.id, false, false, Duration::from_millis(100)).await;
        assert!(record_only.unwrap_err().to_string().contains("hasn't stopped"));
        assert!(kept() && is_running(&st, &thread.id).await);

        // The folder stays until the run unregisters, then the identity is checked again.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(thread.id.clone(), worker::Registration::fixture(thread.generation, tx));
        let exit = async {
            assert!(matches!(rx.recv().await, Some(Cmd::Stop)));
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert!(kept());
            assert!(worker::claim_removal(&st, &thread.id).await.is_err(), "still claimed");
            workspace::git(&wt, &["switch", "-qc", "moved-while-stopping"]).unwrap();
            st.workers.lock().await.remove(&thread.id);
        };
        let (removed, ()) = tokio::join!(remove(10_000), exit);
        assert!(removed.is_err());
        assert!(kept());

        workspace::git(&wt, &["switch", "-q", "fixture/task"])?;
        remove(10_000).await?;
        assert!(!wt.exists() && st.store.thread(&thread.id).is_err());
        assert!(st.removing.lock().unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn linked_project_worker_is_verified_before_stop_then_removed() -> Result<()> {
        let LinkedWorker { _home, main, linked, st, input, project, thread, wt } = linked_worker()?;
        let (_other, foreign, _) = workspace::tests::fixture()?;

        // A project that doesn't own the worktree is refused without stopping the worker.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(thread.id.clone(), worker::Registration::fixture(thread.generation, tx));
        st.store.update_project(&project.id, &ProjectInput { repo_path: Some(foreign.to_string_lossy().into_owned()), ..input.clone() })?;
        assert!(remove_thread(&st, &thread.id, true, true).await.is_err());
        assert!(rx.try_recv().is_err(), "the worker was not stopped");
        assert!(wt.join(".git").is_file() && st.store.thread(&thread.id).is_ok());
        st.workers.lock().await.remove(&thread.id);

        st.store.update_project(&project.id, &input)?;
        std::fs::write(wt.join("new.txt"), "unsaved")?;
        assert!(remove_thread(&st, &thread.id, true, false).await.is_err());
        assert!(wt.join("new.txt").is_file());
        remove_thread(&st, &thread.id, true, true).await?;
        assert!(!wt.exists() && st.store.thread(&thread.id).is_err());
        assert!(linked.join(".git").is_file());
        workspace::git(&main, &["rev-parse", "--verify", "refs/heads/fixture/task"])?;
        Ok(())
    }

    #[tokio::test]
    async fn project_deletion_refuses_active_rounds_and_standalone_summaries() {
        let paths = Paths::under(Path::new("/run/media/system/NVME2TB/WAR/council-test"));
        let st = AppState::new(paths, Store::in_memory().unwrap(), Settings::default());
        let p = st.store.create_project(&ProjectInput { name: "Isolation".into(), short: "iso".into(), ..Default::default() }).unwrap();
        let group = st.store.create_chat("group", "test").unwrap();
        st.store.set_chat_project(&group.id, &p.id).unwrap();
        st.engines.lock().await.insert(group.id.clone(), tokio_util::sync::CancellationToken::new());
        assert!(delete_project(&st, &p.id).await.unwrap_err().to_string().contains("group replies"));
        st.engines.lock().await.remove(&group.id);
        let m = st.store.add_message(crate::store::NewMessage {
            chat_id: &group.id, seat_id: None, speaker: "summary", label: "test",
            text: "", status: "running", exchange: 0,
        }).unwrap();
        assert!(delete_project(&st, &p.id).await.unwrap_err().to_string().contains("group replies"));
        assert_eq!(st.store.message(&m.id).unwrap().status, "running");
        assert!(st.store.project(&p.id).is_ok());

        st.store.finish_message(&m.id, "done", "done", None, None).unwrap();
        let worker = st.store.create_thread(&p.id, "test", "task", "claude", "a", None, "read_only", "user").unwrap();
        let removed = delete_project_with_cleanup(&st, &p.id, |_| Err(std::io::ErrorKind::PermissionDenied.into())).await.unwrap();
        assert_eq!(removed.threads, vec![worker.id]);
        assert_eq!(removed.groups, vec![group.id.clone()]);
        assert!(removed.cleanup_warning.unwrap().contains("Project deleted"));
        assert!(st.store.project(&p.id).is_err());
        assert!(st.store.chat(&group.id).is_err());
    }

    type Events = Arc<StdMutex<Vec<(String, serde_json::Value)>>>;

    fn fake(name: &str) -> String {
        format!("{}/tests/fakes/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    pub(super) fn setup(with_repo: bool) -> (tempfile::TempDir, Arc<AppState>, Sink, Events, Project) {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let mut s = Settings::default();
        s.claude_path = fake("fake_claude_worker.sh");
        s.codex_path = fake("fake_codex_appserver.py");
        let st = Arc::new(AppState::new(p, Store::in_memory().unwrap(), s));
        st.store.add_account(BackendKind::Claude, "Claude", None).unwrap();
        st.store.add_account(BackendKind::Codex, "ChatGPT", None).unwrap();
        let repo = if with_repo {
            let r = t.path().join("repo");
            std::fs::create_dir(&r).unwrap();
            git::git(&r, &["init", "-q", "-b", "main"]).unwrap();
            git::git(&r, &["config", "user.email", "t@example.com"]).unwrap();
            git::git(&r, &["config", "user.name", "t"]).unwrap();
            std::fs::write(r.join("a.txt"), "a\n").unwrap();
            git::git(&r, &["add", "."]).unwrap();
            git::git(&r, &["commit", "-qm", "init"]).unwrap();
            Some(r.to_string_lossy().into_owned())
        } else {
            None
        };
        let proj = create_project(
            &st,
            ProjectInput { name: "Demo".into(), short: "dm".into(), instructions: "Be brief.".into(), repo_path: repo, base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None },
        )
        .unwrap();
        let ev: Events = Default::default();
        let e2 = ev.clone();
        let sink: Sink = Arc::new(move |n: &str, v| e2.lock().unwrap().push((n.to_string(), v)));
        (t, st, sink, ev, proj)
    }

    /// Empty the temp folder completely (production deletes the old files in the background).
    fn empty_dir(d: &Path) {
        if let Some(old) = detach_tmp(d) { old.delete(); }
    }

    fn write_turn(tmp: &Path, turn: &str) {
        std::fs::write(tmp.join("same-name"), turn).unwrap();
        std::fs::write(tmp.join(turn), turn).unwrap();
        std::fs::write(tmp.join(WORKER_TESTS).join("same-name"), turn).unwrap();
        std::fs::create_dir_all(tmp.join(WORKER_TESTS).join("deep").join(turn)).unwrap();
    }

    fn assert_only_turn(tmp: &Path, turn: &str, old: &str) {
        assert_eq!(std::fs::read_to_string(tmp.join("same-name")).unwrap(), turn);
        assert_eq!(std::fs::read_to_string(tmp.join(turn)).unwrap(), turn);
        assert_eq!(std::fs::read_to_string(tmp.join(WORKER_TESTS).join("same-name")).unwrap(), turn);
        assert!(tmp.join(WORKER_TESTS).join("deep").join(turn).is_dir());
        assert!(!tmp.join(old).exists() && !tmp.join(WORKER_TESTS).join("deep").join(old).exists());
    }

    /// A local worker without a repo, with its folders as a launch prepares them.
    fn scratch_worker(st: &AppState, project: &Project) -> (Thread, PathBuf) {
        let t = st.store.create_thread(&project.id, "t", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let dir = scratch_dir(st, &project.id, &t.id);
        std::fs::create_dir_all(&dir).unwrap();
        st.store.set_thread_worktree(&t.id, dir.to_str().unwrap(), None, None).unwrap();
        let tmp = worker_tmp(&launch::local_dir(st, &dir).unwrap(), None).unwrap();
        worker_tests(&tmp).unwrap();
        (st.store.thread(&t.id).unwrap(), tmp)
    }

    /// Path 1: the worker is launched again while the previous cleanup hasn't deleted anything yet.
    /// Path 2: a follow-up in the live session writes at once, with no launch preparation.
    #[test]
    fn late_cleanup_never_touches_the_next_turns_files() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        for relaunch in [true, false] {
            let (home, st, _, _, project) = setup(false);
            let (t, tmp) = scratch_worker(&st, &project);
            let (_, other) = scratch_worker(&st, &project);
            write_turn(&other, "other");
            let outside = home.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::fs::write(outside.join("keep"), "user data").unwrap();
            std::fs::create_dir(tmp.join("codex-mounts")).unwrap();
            std::fs::write(tmp.join("codex-mounts/live"), "codex").unwrap();
            write_turn(&tmp, "one");
            symlink(&outside, tmp.join("link")).unwrap();
            symlink(&outside, tmp.join(WORKER_TESTS).join("link")).unwrap();

            let late_one = detach_worker_tmp(&st, &t.id).unwrap();
            let held = late_one.name.clone();
            let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(tmp.join(&held)), 0o700);
            assert_eq!(mode(tmp.join(WORKER_TESTS)), 0o700);
            assert_eq!(std::fs::read_dir(tmp.join(WORKER_TESTS)).unwrap().count(), 0);
            if relaunch {
                worker_tmp(tmp.parent().unwrap(), None).unwrap();
                worker_tests(&tmp).unwrap();
            }
            write_turn(&tmp, "two");
            // The second turn ends too, and the third writes, before either cleanup gets to run.
            let late_two = detach_worker_tmp(&st, &t.id).unwrap();
            write_turn(&tmp, "three");
            late_one.delete();
            assert_only_turn(&tmp, "three", "one");
            late_two.delete();
            assert_only_turn(&tmp, "three", "two");

            assert!(!tmp.join("link").exists());
            assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"user data");
            assert_eq!(std::fs::read(tmp.join("codex-mounts/live")).unwrap(), b"codex");
            assert_only_turn(&other, "other", "one");
            let left = std::fs::read_dir(&tmp).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".council-old-")).count();
            assert_eq!(left, 0, "old files are really deleted");
        }
    }

    /// The same two steps through `status_changed`: the old files are gone when it returns.
    #[test]
    fn status_change_returns_with_the_temp_folder_ready() {
        let (_home, st, _, _, project) = setup(false);
        let (t, tmp) = scratch_worker(&st, &project);
        for new in ["idle", "stopped", "done"] {
            write_turn(&tmp, "old");
            status_changed(&st, &t.id, "working", new);
            assert!(!tmp.join("old").exists() && !tmp.join("same-name").exists());
            assert_eq!(std::fs::read_dir(tmp.join(WORKER_TESTS)).unwrap().count(), 0);
        }
        write_turn(&tmp, "kept");
        status_changed(&st, &t.id, "working", "failed");
        report_status(&st, &t.id, "working", "idle");
        assert_only_turn(&tmp, "kept", "old");
    }

    /// A real session: the follow-up goes through `worker::send` in the same process and generation.
    /// The fake CLI writes the moment it reads a message; the message "overlap" is sent mid-turn, and
    /// its turn writes before Council reads the first turn's result.
    #[tokio::test]
    async fn live_follow_up_keeps_its_files() {
        use std::os::unix::fs::PermissionsExt;
        let (home, st, sink, events, project) = setup(false);
        let cli = home.path().join("live-claude");
        std::fs::write(&cli, r#"#!/bin/sh
say() { echo '{"type":"system","subtype":"init","session_id":"s","model":"fake"}'; }
end() { echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","permission_denials":[]}'; }
put() { echo "$1" > "$TMPDIR/same-name"; echo "$1" > "$TMPDIR/$1"; echo "$1" > "$TMPDIR/council-tests/same-name"; mkdir -p "$TMPDIR/council-tests/deep/$1"; }
while IFS= read -r line; do
  case "$line" in
    *hold*) say; put hold; IFS= read -r line; put overlap; end; say; IFS= read -r line < "$TMPDIR/codex-go"; end ;;
    *'"type":"user"'*) say; put follow; IFS= read -r line < "$TMPDIR/codex-go"; end ;;
  esac
done
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (t, tmp) = scratch_worker(&st, &project);
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        st.store.set_thread_runner(&t.id, "claude", &account.id, None).unwrap();
        // A pipe the fake CLI waits on, so the test decides when a turn ends. codex-* is never cleaned.
        let go = tmp.join("codex-go");
        assert!(std::process::Command::new("mkfifo").arg(&go).status().unwrap().success());
        let finish = || { let go = go.clone(); tokio::task::spawn_blocking(move || std::fs::write(go, "go\n").unwrap()) };

        let t = st.store.thread(&t.id).unwrap();
        let mut spec = worker_spec(&st, &t).await.unwrap();
        spec.program = cli;
        worker::spawn(st.clone(), sink, t.id.clone(), t.generation, spec, Some("hold".to_string().into())).await.unwrap();
        let generation = st.store.thread(&t.id).unwrap().generation;
        let wait_for = |p: PathBuf| async move {
            for _ in 0..400 {
                if p.exists() { return; }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("never written: {}", p.display());
        };
        wait_for(tmp.join(WORKER_TESTS).join("deep/hold")).await;
        // Sent mid-turn: its files are written before the first turn's result is even printed.
        command(&st, &t.id, Cmd::Send("overlap".to_string().into())).await.unwrap();
        wait_for(tmp.join(WORKER_TESTS).join("deep/overlap")).await;
        // The idle event is published after the cleanup decision for the first result.
        let idles = || events.lock().unwrap().iter().filter(|(_, v)| v["kind"] == "status" && v["status"] == "idle").count();
        for _ in 0..400 {
            if idles() == 1 { break; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(idles(), 1);
        assert_eq!(std::fs::read_to_string(tmp.join("same-name")).unwrap().trim(), "overlap");
        assert!(tmp.join(WORKER_TESTS).join("deep/overlap").is_dir());

        // The overlapping turn ends with nothing outstanding: now its files go.
        finish().await.unwrap();
        for _ in 0..400 {
            if idles() == 2 { break; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(idles(), 2);
        assert!(!tmp.join("overlap").exists() && !tmp.join("hold").exists());

        // A plain follow-up to the idle session.
        command(&st, &t.id, Cmd::Send("follow".to_string().into())).await.unwrap();
        wait_for(tmp.join(WORKER_TESTS).join("deep/follow")).await;
        wait_status(&st, &t.id, &["working"]).await;
        assert_eq!(std::fs::read_to_string(tmp.join("follow")).unwrap().trim(), "follow");
        assert_eq!(st.store.thread(&t.id).unwrap().generation, generation, "same live session");
        finish().await.unwrap();
        stop_and_wait(&st, &t.id).await;
    }

    pub(super) async fn wait_status(st: &AppState, id: &str, want: &[&str]) -> String {
        for _ in 0..200 {
            let s = st.store.thread(id).unwrap().status;
            if want.contains(&s.as_str()) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("thread never reached {want:?}; now {}", st.store.thread(id).unwrap().status);
    }

    fn open_approval(st: &AppState, id: &str) -> Item {
        st.store.items(id, None).unwrap().into_iter().rev().find(|i| i.kind == "approval" && i.status.as_deref() == Some("open")).expect("an open approval")
    }

    #[tokio::test]
    async fn branchless_worker_cannot_resume_in_a_sibling_or_linked_folder() -> Result<()> {
        let (home, st, _, _, project) = setup(false);
        let request = new(&project, &st, BackendKind::Claude, "scratch");
        let worker = st.store.create_thread(&project.id, "Check", "task", "claude", &request.account_id, None, "read_only", "user")?;
        let scratch = scratch_dir(&st, &project.id, &worker.id);
        let sibling = scratch.with_extension("other");
        std::fs::create_dir_all(&sibling)?;
        std::os::unix::fs::symlink(&sibling, &scratch)?;
        for path in [scratch.as_path(), sibling.as_path(), home.path()] {
            st.store.set_thread_worktree(&worker.id, path.to_str().unwrap(), None, None)?;
            assert!(worker_spec(&st, &st.store.thread(&worker.id)?).await.is_err());
        }
        assert!(!sibling.join(WORKER_TMP).exists());
        Ok(())
    }

    #[test]
    fn worker_tmp_never_follows_links_or_discards_tracked_files() -> Result<()> {
        use std::os::unix::fs::symlink;
        use std::fs;
        let (home, repo, wt) = workspace::tests::fixture()?;
        let outside = home.path().join("other work");
        fs::create_dir(&outside)?;
        let keep = outside.join("keep");
        fs::write(&keep, "user data")?;
        let tmp = wt.join(WORKER_TMP);
        symlink(&outside, &tmp)?;
        let common = repo.join(".git");
        assert!(worker_tmp(&wt, Some(&common)).is_err());
        empty_dir(&tmp);
        fs::remove_file(&tmp)?;
        let exclude = common.join("info/exclude");
        if exclude.exists() { fs::remove_file(&exclude)?; }
        symlink(&keep, &exclude)?;
        assert!(worker_tmp(&wt, Some(&common)).is_err());
        assert_eq!(fs::read(&keep)?, b"user data");
        fs::remove_file(exclude)?;
        fs::create_dir(&tmp)?;
        fs::write(tmp.join("tracked"), "retained")?;
        workspace::git(&wt, &["add", "-f", ".council-tmp/tracked"])?;
        assert!(worker_tmp(&wt, Some(&common)).is_err());
        assert_eq!(fs::read(tmp.join("tracked"))?, b"retained");
        Ok(())
    }

    #[test]
    fn worker_tmp_is_ignored_and_emptied() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path();
        let g = |a: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(repo).args(a).output().unwrap().status.success(), "{a:?}");
        g(&["init", "-q", "-b", "main"]);
        let tmp = worker_tmp(repo, Some(&repo.join(".git"))).unwrap();
        worker_tmp(repo, Some(&repo.join(".git"))).unwrap();
        std::fs::write(tmp.join("x"), "x").unwrap();
        let ex = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert_eq!(ex.matches("/.council-tmp/").count(), 1, "{ex}");
        let out = std::process::Command::new("git").arg("-C").arg(repo).args(["status", "--porcelain"]).output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).trim().is_empty(), "git doesn't see it");
        std::fs::create_dir_all(tmp.join("sub/deep")).unwrap();
        std::fs::create_dir_all(tmp.join("codex-bwrap-x")).unwrap();
        empty_dir(&tmp);
        assert!(tmp.is_dir(), "the folder stays");
        assert!(!tmp.join("x").exists() && !tmp.join("sub").exists());
        assert!(tmp.join("codex-bwrap-x").exists(), "Codex's own entries stay");
    }

    #[test]
    fn worker_tests_folder_is_private_survives_cleaning_and_rejects_links() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (home, repo, wt) = workspace::tests::fixture()?;
        let tmp = worker_tmp(&wt, Some(&repo.join(".git")))?;
        let dir = worker_tests(&tmp)?;
        assert_eq!(dir, tmp.join(WORKER_TESTS));
        fs::create_dir(dir.join("codex-like"))?;
        fs::write(dir.join("data"), "x")?;
        assert_eq!(worker_tests(&tmp)?, dir);
        assert!(dir.join("data").exists(), "preparing again keeps the contents");
        assert!(workspace::git(&wt, &["status", "--porcelain"])?.is_empty());
        empty_dir(&tmp);
        assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::read_dir(&dir)?.count(), 0);

        let outside = home.path().join("other work");
        fs::create_dir(&outside)?;
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755))?;
        fs::write(outside.join("keep"), "user data")?;
        fs::remove_dir(&dir)?;
        symlink(&outside, &dir)?;
        assert!(worker_tests(&tmp).is_err());
        assert_eq!(fs::metadata(&outside)?.permissions().mode() & 0o777, 0o755);
        empty_dir(&tmp);
        assert!(dir.symlink_metadata().is_err(), "the link goes, its target stays");
        assert_eq!(fs::read(outside.join("keep"))?, b"user data");
        symlink(home.path().join("missing"), &dir)?;
        assert!(worker_tests(&tmp).is_err());
        assert!(!home.path().join("missing").exists());
        Ok(())
    }

    #[test]
    fn private_child_refuses_links_and_retries_once() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let tmp = base.join("tmp");
        let outside = base.join("outside");
        for d in [&tmp, &outside] {
            fs::create_dir(d)?;
            fs::set_permissions(d, fs::Permissions::from_mode(0o755))?;
        }
        fs::write(outside.join("keep"), "user data")?;
        let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tmp.join(WORKER_TESTS);
        let (_guard, parent) = workspace::pinned(&tmp)?;

        // New, then existing with a wider mode.
        private_child(&parent, WORKER_TESTS, || {})?;
        assert_eq!(mode(&dir), 0o700);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        private_child(&parent, WORKER_TESTS, || {})?;
        assert_eq!(mode(&dir), 0o700);

        // Removed once before the open: made again. Removed every time: one retry, then an error.
        let mut calls = 0;
        private_child(&parent, WORKER_TESTS, || {
            calls += 1;
            if calls == 1 { fs::remove_dir(&dir).unwrap(); }
        })?;
        assert_eq!((calls, mode(&dir)), (2, 0o700));
        calls = 0;
        assert!(private_child(&parent, WORKER_TESTS, || {
            calls += 1;
            fs::remove_dir(&dir).unwrap();
        }).is_err());
        assert_eq!(calls, 2);

        // Swapped for a link after creation (as cleaning could race), then a link that was already there.
        calls = 0;
        assert!(private_child(&parent, WORKER_TESTS, || {
            calls += 1;
            fs::remove_dir(&dir).unwrap();
            symlink(&outside, &dir).unwrap();
        }).is_err());
        assert_eq!(calls, 1, "a link is never retried");
        assert!(private_child(&parent, WORKER_TESTS, || {}).is_err());
        assert_eq!(mode(&outside), 0o755);

        // Cleaning drops the link only; a real folder comes back empty and private.
        empty_dir(&tmp);
        assert!(dir.symlink_metadata().is_err());
        assert_eq!(mode(&outside), 0o755);
        assert_eq!(fs::read(outside.join("keep"))?, b"user data");
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        fs::write(dir.join("data"), "x")?;
        empty_dir(&tmp);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(fs::read_dir(&dir)?.count(), 0);

        // A plain file is refused too.
        fs::remove_dir(&dir)?;
        fs::write(&dir, "x")?;
        assert!(private_child(&parent, WORKER_TESTS, || {}).is_err());
        Ok(())
    }

    #[test]
    fn only_local_editing_briefs_mention_the_tests_folder() -> Result<()> {
        let (_t, st, _, _, project) = setup(false);
        let mut t = st.store.create_thread(&project.id, "t", "task", "claude", "a", None, "edit_in_worktree", "user")?;
        let mentions = |t: &Thread, p| brief(&project, t, p, "").contains(WORKER_TESTS);
        t.worktree_path = Some("/work/here".into());
        assert!(mentions(&t, PermissionProfile::EditInWorktree));
        assert!(mentions(&t, PermissionProfile::EditAndPush));
        assert!(!mentions(&t, PermissionProfile::ReadOnly));
        t.worktree_path = Some(crate::devices::remote_path("laptop", "~/work"));
        assert!(!mentions(&t, PermissionProfile::EditInWorktree));
        Ok(())
    }

    #[tokio::test]
    async fn zero_limit_refreshes_git_state_without_history() {
        let (_tmp, st, _sink, _events, project) = setup(true);
        let thread = st.store.create_thread(&project.id, "Example", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let path = project.repo_path.as_deref().unwrap();
        st.store.reserve_branch(&thread.id, &project, "main", "main").unwrap();
        st.store.set_thread_worktree(&thread.id, path, Some("main"), Some("main")).unwrap();
        st.store.add_item(&thread.id, "assistant", "Worker", "finished", None, None, None).unwrap();
        let initial = thread_view(&st, &thread.id, None, None, None).await.unwrap();
        assert_eq!(initial.items.len(), 1);
        assert_eq!(initial.dirty, Some(false));
        let answer = &initial.items[0].id;
        let later = st.store.add_item(&thread.id, "assistant", "Worker", "later", None, None, None).unwrap();
        let batch = vec![answer.clone(), later.id, answer.clone()];
        let targeted = thread_view(&st, &thread.id, Some(0), None, Some(&batch)).await.unwrap();
        assert_eq!(targeted.items.len(), 2);
        assert!(thread_view(&st, &thread.id, Some(0), None, Some(&vec![answer.clone(); 17])).await.is_err());
        assert_eq!(&targeted.items[0].id, answer);
        assert!(thread_view(&st, &thread.id, None, None, Some(&["missing".to_string()])).await.unwrap().items.is_empty());

        std::fs::write(Path::new(path).join("a.txt"), "changed").unwrap();
        let refreshed = thread_view(&st, &thread.id, Some(0), None, None).await.unwrap();
        assert!(refreshed.items.is_empty());
        assert_eq!(refreshed.dirty, Some(true));
        assert!(refreshed.delivery.unwrap().uncommitted);
    }

    #[test]
    fn house_rules_by_role() {
        let (_t, st, _sink, _ev, proj) = setup(false);
        let mut t = st.store.create_thread(&proj.id, "Fix", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let mut s = st.settings();
        assert_eq!(house_rules(&s, &t), "");
        s.worker_rules = "Write tests.".into();
        s.reviewer_rules = "Be strict.".into();
        s.visual_rules = "Show renders.".into();
        let r = house_rules(&s, &t);
        assert!(r.contains("Write tests.") && !r.contains("Be strict.") && !r.contains("Show renders."));
        t.profile = "read_only".into();
        t.visual = true;
        let r = house_rules(&s, &t);
        assert!(r.contains("Write tests.") && r.contains("Be strict.") && r.contains("Show renders."));
        *st.settings.write().unwrap() = s;
        let b = effective_instructions(&st, &t).unwrap();
        let (rules, instr) = (b.find("Write tests.").unwrap(), b.find("Project instructions").unwrap());
        assert!(rules < instr, "house rules come before the project's instructions");
    }

    #[tokio::test]
    async fn coordinator_and_reviewer_receive_the_same_picture_only_on_verified_seats() {
        let (_dir, st, sink, _, project) = setup(false);
        let mut input = project_input(&project);
        let accounts = st.store.accounts().unwrap();
        input.coordinator_account_id = Some(accounts[0].id.clone());
        input.reviewer_account_id = Some(accounts[1].id.clone());
        input.both_reply = true;
        let project = update_project(&st, &project.id, input).unwrap();
        let mut queues = Vec::new();
        for kind in ["coordinator", "reviewer"] {
            let seat = coordinator::seat(&st, &project, kind).unwrap();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(seat.id.clone(), worker::Registration::fixture(seat.generation, tx));
            queues.push((seat, rx));
        }
        let (id, path) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        let ids = std::slice::from_ref(&id);
        let stale = Some(("previous".to_string(), project.reviewer_account_id.clone(), true));
        assert!(coordinator::chat_send_with(st.clone(), sink.clone(), &project.id, "", ids, stale, None, None, &[]).await.is_err());
        let expected = Some((accounts[0].id.clone(), project.reviewer_account_id.clone(), true));
        coordinator::chat_send_with(st.clone(), sink, &project.id, "", ids, expected, None, None, &[]).await.unwrap();
        for (seat, mut rx) in queues {
            let Cmd::Send(prompt) = rx.try_recv().unwrap() else { panic!("missing message") };
            assert_eq!(prompt.images, std::slice::from_ref(&path));
            assert!(rx.try_recv().is_err());
            let items = st.store.items(&seat.id, None).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].data.as_ref().unwrap()["images"][0], id);
            assert!(items[0].text.is_empty());
        }
    }

    #[tokio::test]
    async fn a_reply_quotes_its_message_and_goes_to_the_seat_that_wrote_it() {
        let (_dir, st, sink, _, project) = setup(false);
        let mut input = project_input(&project);
        let accounts = st.store.accounts().unwrap();
        input.coordinator_account_id = Some(accounts[0].id.clone());
        input.reviewer_account_id = Some(accounts[1].id.clone());
        let project = update_project(&st, &project.id, input.clone()).unwrap();
        let mut seats = Vec::new();
        for kind in ["coordinator", "reviewer"] {
            let seat = coordinator::seat(&st, &project, kind).unwrap();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(seat.id.clone(), worker::Registration::fixture(seat.generation, tx));
            seats.push((seat, rx));
        }
        let (second, mut to_second) = seats.pop().unwrap();
        let (lead, mut to_lead) = seats.pop().unwrap();
        let say = |t: &Thread, kind: &str, text: &str| st.store.add_item(&t.id, kind, "Justin", text, None, None, None).unwrap().id;
        let plan = say(&lead, "assistant", "Plan A\nPlan B");
        let doubt = say(&second, "assistant", "Plan B is risky");
        let long = say(&lead, "user", &"é".repeat(5000));
        let token = uuid::Uuid::new_v4().to_string();
        let send = |text: &'static str, id: String, token: Option<String>| {
            let (st, sink, project) = (st.clone(), sink.clone(), project.id.clone());
            async move { coordinator::chat_send_with(st, sink, &project, text, &[], None, token.as_deref(), Some(&id), &[]).await }
        };
        fn text(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Cmd>) -> String {
            let Cmd::Send(prompt) = rx.try_recv().unwrap() else { panic!("missing message") };
            assert!(rx.try_recv().is_err());
            prompt.text
        }

        send("the first one", plan.clone(), Some(token.clone())).await.unwrap();
        let got = text(&mut to_lead);
        assert!(got.starts_with("[Council] The user is replying to your earlier message of "), "{got}");
        assert!(got.ends_with(" UTC:\n> Plan A\n> Plan B\n\nTheir reply:\nthe first one"), "{got}");
        assert!(to_second.try_recv().is_err());
        // The timeline keeps the user's own words, and what they answered beside them.
        let row = st.store.items(&lead.id, None).unwrap().pop().unwrap();
        assert_eq!(row.text, "the first one");
        assert_eq!(row.data.unwrap()["reply_to"], json!({"id": plan, "from": "Coordinator", "text": "Plan A\nPlan B"}));
        // The same send can't be repeated as a reply to something else.
        assert!(send("the first one", doubt.clone(), Some(token)).await.is_err());

        send("why?", doubt.clone(), None).await.unwrap();
        let got = text(&mut to_second);
        assert!(got.contains("replying to your earlier message of ") && got.contains("\n> Plan B is risky\n"), "{got}");
        assert!(to_lead.try_recv().is_err(), "a reply to the second seat doesn't go to the coordinator");

        send("shorter", long, None).await.unwrap();
        let got = text(&mut to_lead);
        assert!(got.contains("replying to their own earlier message of ") && got.contains("\n> [cut off here]\n"));
        assert_eq!(got.matches('é').count(), 4000);

        // Without a second seat its messages stay in the chat. The coordinator gets the reply.
        input.reviewer_account_id = None;
        update_project(&st, &project.id, input).unwrap();
        send("do that", doubt, None).await.unwrap();
        assert!(text(&mut to_lead).contains("replying to the second seat's earlier message of "));

        // Only messages of this chat: no worker's, no tool calls, nothing deleted.
        let t = st.store.create_thread(&project.id, "worker", "task", "claude", &accounts[0].id, None, "read_only", "user").unwrap();
        for id in [say(&t, "assistant", "done"), say(&lead, "tool", "ls"), "gone".to_string()] {
            assert!(send("x", id, None).await.unwrap_err().to_string().contains("isn't in this chat"));
        }
        assert!(to_lead.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_long_message_and_a_dropped_text_file_reach_the_coordinator_whole() {
        let (_dir, st, sink, _, project) = setup(false);
        let mut input = project_input(&project);
        input.coordinator_account_id = Some(st.store.accounts().unwrap()[0].id.clone());
        let project = update_project(&st, &project.id, input).unwrap();
        let lead = coordinator::seat(&st, &project, "coordinator").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(lead.id.clone(), worker::Registration::fixture(lead.generation, tx));
        let mut got = move || {
            let Cmd::Send(prompt) = rx.try_recv().unwrap() else { panic!("missing message") };
            prompt.text
        };
        let send = |text: String, files: Vec<coordinator::ChatFile>, reply: Option<String>, token: Option<String>| {
            let (st, sink, id) = (st.clone(), sink.clone(), project.id.clone());
            async move { coordinator::chat_send_with(st, sink, &id, &text, &[], None, token.as_deref(), reply.as_deref(), &files).await }
        };
        let file = |name: &str, text: &str| coordinator::ChatFile { name: name.into(), text: text.into() };
        let long: String = (0..61_000).map(|n| if n % 80 == 79 { '\n' } else { 'é' }).collect();

        send(long.clone(), vec![], None, None).await.unwrap();
        assert_eq!(got(), long);

        // Dropped with nothing typed. The timeline keeps the name and size, not the text.
        let token = uuid::Uuid::new_v4().to_string();
        send(String::new(), vec![file("Hearth\nwood.txt", &long)], None, Some(token.clone())).await.unwrap();
        let text = got();
        assert!(text.starts_with("[Council] The user attached the text file \"Hearth wood.txt\"") && text.contains(&long), "{}", &text[..200]);
        let row = st.store.items(&lead.id, None).unwrap().pop().unwrap();
        assert_eq!((row.text.as_str(), &row.data.as_ref().unwrap()["files"]), ("", &json!([{"name": "Hearth wood.txt", "chars": 61_000}])));
        assert!(send(String::new(), vec![file("other.txt", "x")], None, Some(token)).await.is_err(), "one send, one set of files");

        // A reply carries its file too, and quoting a message that was only a file names the file.
        send("use this".into(), vec![file("a.md", "alpha"), file("b.md", "beta")], Some(row.id), None).await.unwrap();
        let text = got();
        assert!(text.contains("\n> [with the file Hearth wood.txt]\n\nTheir reply:\nuse this\n\n[Council]"), "{text}");
        assert!(text.contains("\nalpha\n") && text.contains("\nbeta\n"));

        // The limit counts the files.
        let over = send("x".into(), vec![file("big.txt", &"x".repeat(crate::chats::MAX_PROMPT_CHARS))], None, None).await;
        assert!(over.unwrap_err().to_string().contains("too long"));
        assert!(send("x".into(), vec![file("none.txt", " ")], None, None).await.is_err());
    }

    #[tokio::test]
    async fn partial_image_retry_only_enqueues_outstanding_recipient() {
        let (_dir, st, sink, _, project) = setup(false);
        let mut input = project_input(&project);
        let accounts = st.store.accounts().unwrap();
        input.coordinator_account_id = Some(accounts[0].id.clone());
        input.reviewer_account_id = Some(accounts[1].id.clone());
        input.both_reply = true;
        let project = update_project(&st, &project.id, input.clone()).unwrap();
        let lead = coordinator::seat(&st, &project, "coordinator").unwrap();
        let second = coordinator::seat(&st, &project, "reviewer").unwrap();
        let (a, mut first) = tokio::sync::mpsc::unbounded_channel();
        let (b, closed) = tokio::sync::mpsc::unbounded_channel();
        drop(closed);
        st.workers.lock().await.insert(lead.id.clone(), worker::Registration::fixture(lead.generation, a));
        st.workers.lock().await.insert(second.id.clone(), worker::Registration::fixture(second.generation, b));
        let token = uuid::Uuid::new_v4().to_string();
        let (one, path) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        let (two, _) = crate::visuals::add_chat_image(&st, b"GIF89a2").unwrap();
        let ids = [one.clone(), two.clone()];
        let send = |images| coordinator::chat_send_with(st.clone(), sink.clone(), &project.id, "caption", images, None, Some(&token), None, &[]);
        let reversed = [two, one];
        assert!(send(&ids).await.is_err());
        let view = coordinator::chat_view(&st, &project.id, Some(40), None).await.unwrap();
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].status.as_deref(), Some("failed"));
        assert_eq!(view.items[0].data.as_ref().unwrap()["delivery"], json!({"coordinator":"sent","reviewer":"failed"}));
        let (b, mut reviewer) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(second.id.clone(), worker::Registration::fixture(second.generation, b));
        assert!(send(&reversed).await.is_err());
        input.both_reply = false;
        update_project(&st, &project.id, input.clone()).unwrap();
        assert!(send(&ids).await.is_err());
        input.both_reply = true;
        update_project(&st, &project.id, input).unwrap();
        send(&ids).await.unwrap();
        send(&ids).await.unwrap(); // lost Remote response after both enqueues
        for queue in [&mut first, &mut reviewer] {
            let Cmd::Send(prompt) = queue.try_recv().unwrap() else { panic!() };
            assert_eq!(prompt.images[0], path);
            assert!(queue.try_recv().is_err());
        }
        let view = coordinator::chat_view(&st, &project.id, Some(40), None).await.unwrap();
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].data.as_ref().unwrap()["delivery"], json!({"coordinator":"sent","reviewer":"sent"}));
    }

    #[tokio::test]
    async fn the_next_message_after_an_interrupt_tells_the_coordinator_of_it_once() {
        let (_dir, st, sink, _, project) = setup(false);
        let account = st.store.accounts().unwrap()[0].id.clone();
        let mut input = project_input(&project);
        input.coordinator_account_id = Some(account.clone());
        let project = update_project(&st, &project.id, input).unwrap();
        let c = coordinator::seat(&st, &project, "coordinator").unwrap();
        let (tx, mut queue) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(c.id.clone(), worker::Registration::fixture(c.generation, tx));
        let interrupt = || control_seat(&st, &project.id, "coordinator", &c.id, &account, c.generation, Cmd::Interrupt);
        let send = |text: &'static str| coordinator::chat_send(st.clone(), sink.clone(), &project.id, text);

        // Nothing was under way, so nothing was cut off.
        st.store.set_thread_status(&c.id, "idle", None).unwrap();
        interrupt().await.unwrap();
        assert!(matches!(queue.try_recv(), Ok(Cmd::Interrupt)));
        assert_eq!(st.store.seat_interrupt(&c.id).unwrap(), None);

        // A message during a turn goes straight in, and asks for an answer before the work goes on.
        st.store.set_thread_status(&c.id, "working", None).unwrap();
        send("while you work").await.unwrap();
        let Ok(Cmd::Send(p)) = queue.try_recv() else { panic!() };
        assert!(p.text.starts_with("while you work\n\n[Council] The user sent this while you were working. Answer any question"), "{}", p.text);

        interrupt().await.unwrap();
        assert!(matches!(queue.try_recv(), Ok(Cmd::Interrupt)));
        // A message that never arrived leaves the note for the next one.
        let (gone, closed) = tokio::sync::mpsc::unbounded_channel();
        drop(closed);
        let live = st.workers.lock().await.insert(c.id.clone(), worker::Registration::fixture(c.generation, gone)).unwrap();
        assert!(send("lost").await.is_err());
        st.workers.lock().await.insert(c.id.clone(), live);

        send("use the blue one").await.unwrap();
        let Ok(Cmd::Send(p)) = queue.try_recv() else { panic!() };
        assert!(p.text.starts_with("use the blue one\n\n[Council] The user interrupted you since their last message"), "{}", p.text);
        let shown = st.store.items(&c.id, None).unwrap().into_iter().filter(|i| i.kind == "user").last().unwrap();
        assert_eq!(shown.text, "use the blue one", "the chat shows only the user's words");
        st.store.set_thread_status(&c.id, "idle", None).unwrap();
        send("and bigger").await.unwrap();
        let Ok(Cmd::Send(p)) = queue.try_recv() else { panic!() };
        assert_eq!(p.text, "and bigger");
    }

    #[tokio::test]
    async fn worker_closed_queue_is_failed_and_unknown_ack_never_replays() {
        let (_dir, st, sink, _, project) = setup(false);
        let account = st.store.accounts().unwrap()[0].id.clone();
        let t = st.store.create_thread(&project.id, "worker", "task", "claude", &account, None, "read_only", "user").unwrap();
        let (tx, closed) = tokio::sync::mpsc::unbounded_channel();
        drop(closed);
        st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
        let ids = [crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap().0];
        let token = uuid::Uuid::new_v4().to_string();
        let send = || send_with(st.clone(), sink.clone(), &t.id, "", "You", &ids, Some(&account), Some(&token));
        assert!(send().await.is_err());
        let history = || st.store.items(&t.id, None).unwrap();
        assert_eq!(history()[0].status.as_deref(), Some("failed"));
        let (tx, mut queue) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
        // The worker receives the request but SQLite fails before it can acknowledge.
        st.store.conn().execute_batch("CREATE TEMP TRIGGER lost_ack BEFORE UPDATE OF status ON thread_items
            WHEN NEW.status='sent' BEGIN SELECT RAISE(ABORT,'lost ack'); END;").unwrap();
        assert!(send().await.unwrap_err().to_string().contains("uncertain"));
        st.store.conn().execute_batch("DROP TRIGGER lost_ack").unwrap();
        assert!(send().await.unwrap_err().to_string().contains("uncertain"));
        assert_eq!(history().len(), 1);
        assert_eq!(history()[0].status.as_deref(), Some("sending"));
        assert!(matches!(queue.try_recv(), Ok(Cmd::Send(_))));
        assert!(queue.try_recv().is_err());
    }

    #[tokio::test]
    async fn due_followup_wakes_a_stopped_coordinator() {
        let (_t, st, sink, _ev, proj) = setup(false);
        let claude = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let mut input = project_input(&proj);
        input.coordinator_account_id = Some(claude.id.clone());
        let proj = update_project(&st, &proj.id, input).unwrap();
        let c = coordinator::seat(&st, &proj, "coordinator").unwrap();
        // Never used: nothing wakes it.
        st.store.add_followup(&proj.id, 0, "check the CI run").unwrap();
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        assert!(!is_running(&st, &c.id).await, "a coordinator the user never used isn't started");
        // Used before (has a session) and stopped: the due follow-up wakes it with the note.
        st.store.set_thread_session(&c.id, Some("sess-1")).unwrap();
        st.store.set_thread_status(&c.id, "stopped", None).unwrap();
        st.store.add_followup(&proj.id, 0, "check the build").unwrap();
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        let notes: Vec<String> = st.store.items(&c.id, None).unwrap().into_iter().filter(|i| i.kind == "note").map(|i| i.text).collect();
        assert!(notes.iter().any(|n| n.contains("check the build")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("check the CI run")), "the earlier one is delivered too: {notes:?}");
        assert!(st.store.pending_followups(Some(&proj.id)).unwrap().is_empty());
        // It was started with the notes (the fake CLI then asks for an approval).
        wait_status(&st, &c.id, &["idle", "waiting_for_you"]).await;
        let _ = stop(&st, &c.id).await;
    }

    #[tokio::test]
    async fn a_failed_coordinator_is_restarted_for_its_notes_a_few_times() {
        let (_t, st, sink, _ev, proj) = setup(false);
        let claude = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let mut input = project_input(&proj);
        input.coordinator_account_id = Some(claude.id.clone());
        let proj = update_project(&st, &proj.id, input).unwrap();
        let c = coordinator::seat(&st, &proj, "coordinator").unwrap();
        st.store.set_thread_session(&c.id, Some("sess-1")).unwrap();
        st.store.set_thread_status(&c.id, "failed", Some("API Error: 500")).unwrap();
        // Out of restarts: the note waits on disk and nothing starts.
        st.note_delivery.lock().unwrap().entry(proj.id.clone()).or_default().failed_restarts_for_test(3);
        st.store.add_followup(&proj.id, 0, "check the build").unwrap();
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        assert!(!is_running(&st, &c.id).await);
        assert_eq!(st.store.coordinator_notes().unwrap().len(), 1);
        assert_eq!(st.store.pending_followups(Some(&proj.id)).unwrap().len(), 1, "not fired");
        // With restarts left it is started in its session with the note.
        st.note_delivery.lock().unwrap().entry(proj.id.clone()).or_default().failed_restarts_for_test(0);
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        let notes: Vec<String> = st.store.items(&c.id, None).unwrap().into_iter().filter(|i| i.kind == "note").map(|i| i.text).collect();
        assert!(notes.iter().any(|n| n.contains("check the build")), "{notes:?}");
        assert!(st.store.pending_followups(Some(&proj.id)).unwrap().is_empty(), "fired once delivered");
        assert!(st.store.coordinator_notes().unwrap().is_empty());
        wait_status(&st, &c.id, &["idle", "waiting_for_you"]).await;
        let _ = stop(&st, &c.id).await;
    }

    /// A coordinator cut off by its usage limit used to wait for the user to write to it, with every
    /// worker's news waiting behind it.
    #[tokio::test]
    async fn a_coordinator_at_its_usage_limit_goes_on_after_the_reset() {
        let (_t, st, sink, _ev, proj) = setup(false);
        let claude = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let mut input = project_input(&proj);
        input.coordinator_account_id = Some(claude.id.clone());
        let proj = update_project(&st, &proj.id, input).unwrap();
        let c = coordinator::seat(&st, &proj, "coordinator").unwrap();
        st.store.set_thread_session(&c.id, Some("sess-1")).unwrap();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        let reset = crate::store::now_ms() / 1000 + 3600;
        crate::chats::set_limit(&st, &sink, &claude.id, true, Some(reset));
        // The only other account is out as well, for longer.
        let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        crate::chats::set_limit(&st, &sink, &codex.id, true, Some(reset + 3600));
        let shown = || async { serde_json::to_value(coordinator::chat_view(&st, &proj.id, Some(50), None).await.unwrap().out_of_usage).unwrap() };
        assert_eq!(shown().await, json!({"until": reset * 1000, "paused": false}), "the chat says when it is back");
        st.store.conn().execute("INSERT INTO project_pauses(project_id,since) VALUES(?1,1)", [&proj.id]).unwrap();
        assert_eq!(shown().await["paused"], true, "and that it also waits for the resume");
        st.store.conn().execute("DELETE FROM project_pauses", []).unwrap();
        coordinator::on_status(&st, &sink, &StatusChange { thread_id: c.id.clone(), old: "working".into(), new: "usage_limit".into(), request: None }).await;
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        assert!(!is_running(&st, &c.id).await, "nothing starts on an account at its limit");
        assert_eq!(st.store.coordinator_notes().unwrap().len(), 1, "it still has to be told to go on");
        let told = st.store.items(&c.id, None).unwrap().iter().filter(|i| i.kind == "system" && i.text.contains("no other account can take over")).count();
        assert_eq!(told, 1, "said once");
        // The reset passes. No new reading comes, because nothing runs on this account.
        {
            let mut l = st.limits.lock().unwrap();
            let e = l.get_mut(&claude.id).unwrap();
            e.limited_at = Some(crate::store::now_ms() - 7_200_000);
            e.resets_at = Some(crate::store::now_ms() / 1000 - 1);
        }
        assert!(shown().await.is_null());
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        let items = st.store.items(&c.id, None).unwrap();
        assert!(items.iter().any(|i| i.kind == "note" && i.text.contains("continue where you left off")));
        assert!(st.store.coordinator_notes().unwrap().is_empty());
        wait_status(&st, &c.id, &["idle", "waiting_for_you"]).await;
        let _ = stop(&st, &c.id).await;
    }

    /// A coordinator on Claude that was used before, and the account it can move to.
    fn coordinator_with_spare() -> (tempfile::TempDir, Arc<AppState>, Sink, Events, Project, Thread, Account) {
        let (t, st, sink, ev, proj) = setup(false);
        let accounts = st.store.accounts().unwrap();
        let claude = accounts.iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let spare = accounts.iter().find(|a| a.kind == BackendKind::Codex).unwrap().clone();
        let mut input = project_input(&proj);
        input.coordinator_account_id = Some(claude.id.clone());
        let proj = update_project(&st, &proj.id, input).unwrap();
        let c = coordinator::seat(&st, &proj, "coordinator").unwrap();
        st.store.set_thread_session(&c.id, Some("sess-1")).unwrap();
        crate::chats::set_limit(&st, &sink, &claude.id, true, Some(crate::store::now_ms() / 1000 + 3600));
        (t, st, sink, ev, proj, c, spare)
    }

    async fn end(st: &AppState, id: &str) {
        stop_and_wait(st, id).await;
    }

    #[tokio::test]
    async fn a_coordinator_out_of_usage_moves_to_an_account_that_has_some() {
        let (_t, st, sink, ev, proj, c, spare) = coordinator_with_spare();
        st.store.add_item(&c.id, "user", "Justin", "Build the crafting page", None, None, None).unwrap();
        st.store.add_item(&c.id, "assistant", "Claude", "I started thread 7 on it.", None, None, None).unwrap();
        st.store.add_item(&c.id, "user", "Justin", "Also add a search box", None, None, None).unwrap();
        st.store.add_item(&c.id, "note", "Council", "[Council] Thread 7 finished", None, None, None).unwrap();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        // With the heartbeat off nothing else would come back to it.
        st.settings.write().unwrap().heartbeat_minutes = 0;
        coordinator::note(&st, &sink, &proj.id, "[Council] Thread 8 finished".into()).await;
        assert!(coordinator::chat_view(&st, &proj.id, None, None).await.unwrap().out_of_usage.is_none(), "another account can take over");
        coordinator::on_status(&st, &sink, &StatusChange { thread_id: c.id.clone(), old: "working".into(), new: "usage_limit".into(), request: None }).await;
        for _ in 0..200 {
            let now = st.store.thread(&c.id).unwrap();
            if now.account_id.as_ref() == Some(&spare.id) && now.session_id.is_some() && ["working", "waiting_for_you", "idle"].contains(&now.status.as_str()) { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let now = st.store.thread(&c.id).unwrap();
        coordinator::settle_summary(&st, &now);
        assert_eq!((now.account_id.as_deref(), now.backend.as_str()), (Some(spare.id.as_str()), "codex"));
        assert_eq!(st.store.project(&proj.id).unwrap().coordinator_account_id.as_ref(), Some(&spare.id), "Seats shows it, and the user's next message goes there");
        assert!(ev.lock().unwrap().iter().any(|(n, _)| n == "projects-changed"));
        assert!(st.store.coordinator_notes().unwrap().is_empty(), "the summary and the waiting news were taken");
        let items = st.store.items(&c.id, None).unwrap();
        assert!(items.iter().any(|i| i.kind == "system" && i.text.contains("Claude is out of usage, so Council moved the coordinator to ChatGPT")));
        assert!(items.iter().any(|i| i.kind == "note" && i.text.contains("Thread 8 finished")));
        assert!(!items.iter().any(|i| i.kind == "note" && (i.text.contains("taking over") || i.text.contains("which is over now"))), "the chat doesn't repeat itself");
        end(&st, &c.id).await;
    }

    #[tokio::test]
    async fn the_new_coordinator_session_starts_with_the_chat() {
        let (_t, st, sink, _ev, proj, c, _) = coordinator_with_spare();
        for n in 0..60 {
            st.store.add_item(&c.id, "user", "Justin", &format!("old {n} {}", "x".repeat(900)), None, None, None).unwrap();
        }
        st.store.add_item(&c.id, "assistant", "Claude", "I started thread 7 on it.", None, None, None).unwrap();
        st.store.add_item(&c.id, "user", "Justin", "Also add a search box", Some(&json!({"files": [{"name": "wishes.md", "chars": 9}]})), None, None).unwrap();
        st.store.add_item(&c.id, "tool", "mcp", "spawn_worker search", None, Some("ok"), None).unwrap();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        coordinator::hold_plain(&st, &proj.id, "[Council] Thread 8 finished".into());
        let c = st.store.thread(&c.id).unwrap();
        assert!(seat_move::go(&st, &sink, &c).await.unwrap());
        assert!(!seat_move::go(&st, &sink, &c).await.unwrap(), "a second pass that saw the same coordinator does nothing");
        // Also after a restart, the summary goes ahead of news that is older.
        *st.pending_notes.lock().unwrap() = coordinator::restore(&st.store);
        let waiting = st.store.coordinator_notes().unwrap();
        assert_eq!(waiting.len(), 2);
        assert!(seat_move::is_summary(&waiting[1].text));
        let mut rx = capture(&st, &st.store.thread(&c.id).unwrap()).await;
        // The user's message takes it along, whoever comes first.
        coordinator::chat_send(st.clone(), sink.clone(), &proj.id, "Are you there?").await.unwrap();
        let Cmd::Send(sent) = rx.try_recv().unwrap() else { panic!() };
        let text = &sent.text;
        let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part} is missing in {text}"));
        assert!(at("taking over") < at("Thread 8 finished") && at("Thread 8 finished") < at("Are you there?"));
        assert_eq!(text.matches("Are you there?").count(), 1);
        for part in ["Coordinator: I started thread 7", "Justin: Also add a search box [with the text file wishes.md", "tool call: spawn_worker search [ok]", "Earlier messages are left out", "cut off in the middle"] {
            assert!(text.contains(part), "{part} is missing in {text}");
        }
        assert!(!text.contains("old 0 ") && text.chars().count() < 30_000);
    }

    /// Its workers use the same account, so it can run out while the coordinator does nothing.
    #[tokio::test]
    async fn an_idle_coordinator_moves_once_there_is_news() {
        let (_t, st, sink, _ev, proj, c, spare) = coordinator_with_spare();
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        assert_ne!(st.store.thread(&c.id).unwrap().account_id.as_ref(), Some(&spare.id), "nothing to do yet");
        let w = st.store.create_thread(&proj.id, "crafting", "task", "codex", &spare.id, None, "read_only", "user").unwrap();
        assert!(st.store.set_turn_status(&w.id, w.generation, "idle", None, Some("turn-1")).unwrap());
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        assert_eq!(st.store.thread(&c.id).unwrap().account_id.as_ref(), Some(&spare.id));
        let news = format!("Thread {} finished", w.number);
        assert!(st.store.items(&c.id, None).unwrap().iter().any(|i| i.kind == "note" && i.text.contains(&news)), "the news that woke it isn't lost on the way");
        end(&st, &c.id).await;
    }

    #[tokio::test]
    async fn a_coordinator_stays_when_paused_or_changed_by_the_user() {
        let (_t, st, sink, _ev, proj, c, spare) = coordinator_with_spare();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        let seen = st.store.thread(&c.id).unwrap();
        // The user picked another account while Council was at it.
        let mut input = project_input(&proj);
        input.coordinator_account_id = Some(spare.id.clone());
        update_project(&st, &proj.id, input).unwrap();
        assert!(!seat_move::go(&st, &sink, &seen).await.unwrap());
        assert!(!st.store.coordinator_notes().unwrap().iter().any(|n| seat_move::is_summary(&n.text)));
        assert_eq!(st.store.thread(&c.id).unwrap().generation, seen.generation, "nothing half done");
        update_project(&st, &proj.id, project_input(&proj)).unwrap();
        st.store.conn().execute("INSERT INTO project_pauses(project_id,since) VALUES(?1,1)", [&proj.id]).unwrap();
        coordinator::hold_plain(&st, &proj.id, "[Council] Thread 8 finished".into());
        coordinator::wake(&st, &sink, &seen).await;
        assert_eq!(st.store.thread(&c.id).unwrap().account_id, seen.account_id);
    }

    /// A coordinator process that only collects what it is sent.
    async fn capture(st: &AppState, c: &Thread) -> tokio::sync::mpsc::UnboundedReceiver<Cmd> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(c.id.clone(), worker::Registration::fixture(c.generation, tx));
        rx
    }

    /// Pictures go along once each, and a message that the user was told had failed doesn't.
    #[tokio::test]
    async fn the_summary_has_the_right_pictures_and_no_failed_message() {
        let (_t, st, sink, _ev, proj, c, _) = coordinator_with_spare();
        let (a, first) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        let (b, second) = crate::visuals::add_chat_image(&st, b"GIF89a2").unwrap();
        st.store.add_item(&c.id, "user", "Justin", "Make it look like this", Some(&json!({"images": [a]})), None, None).unwrap();
        st.store.add_item(&c.id, "user", "Justin", "Start a worker for the map", None, Some("failed"), None).unwrap();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        assert!(seat_move::go(&st, &sink, &st.store.thread(&c.id).unwrap()).await.unwrap());
        let mut rx = capture(&st, &st.store.thread(&c.id).unwrap()).await;
        coordinator::chat_send_with(st.clone(), sink.clone(), &proj.id, "and this", &[b], None, None, None, &[]).await.unwrap();
        let Cmd::Send(p) = rx.try_recv().unwrap() else { panic!() };
        assert_eq!(p.images, vec![second, first]);
        assert!(p.text.contains("Make it look like this") && !p.text.contains("Start a worker for the map"), "{}", p.text);
    }

    /// The new account's program starts and dies before it has a session.
    #[tokio::test]
    async fn the_summary_survives_a_start_that_dies() {
        use std::os::unix::fs::PermissionsExt;
        let (t, st, sink, _ev, proj, c, _) = coordinator_with_spare();
        let sh = t.path().join("codex-dies.sh");
        std::fs::write(&sh, format!("#!/bin/sh\ncase \"$1 $2\" in 'features list'|'mcp list') exec {} \"$@\";; --version*) echo codex-cli 1.0;; esac\necho boom >&2\nexit 1\n", fake("fake_codex_appserver.py"))).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        st.settings.write().unwrap().codex_path = sh.to_string_lossy().into_owned();
        st.store.add_item(&c.id, "user", "Justin", "Build the crafting page", None, None, None).unwrap();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        coordinator::wake(&st, &sink, &c).await;
        for _ in 0..200 {
            if !is_running(&st, &c.id).await { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let now = st.store.thread(&c.id).unwrap();
        assert_ne!(now.account_id, c.account_id, "it moved");
        assert!(now.session_id.is_none());
        assert_eq!(st.store.coordinator_notes().unwrap().iter().filter(|n| seat_move::is_summary(&n.text)).count(), 1, "kept, also for a restart");
        // Whichever comes next takes it: another start, or here the user's message.
        let mut rx = capture(&st, &now).await;
        coordinator::chat_send(st.clone(), sink.clone(), &proj.id, "Are you there?").await.unwrap();
        let Cmd::Send(p) = rx.try_recv().unwrap() else { panic!() };
        assert!(p.text.contains("Build the crafting page"), "{}", p.text);
        st.workers.lock().await.remove(&c.id);
        st.settings.write().unwrap().codex_path = fake("fake_codex_appserver.py");
        st.store.set_thread_status(&c.id, "failed", None).unwrap();
        heartbeat::tick(&st, &sink, crate::store::now_ms(), false).await;
        assert!(is_running(&st, &c.id).await, "started again by itself");
        wait_status(&st, &c.id, &["working", "waiting_for_you", "idle"]).await;
        for _ in 0..200 {
            coordinator::settle_summary(&st, &st.store.thread(&c.id).unwrap());
            if st.store.coordinator_notes().unwrap().is_empty() { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(st.store.coordinator_notes().unwrap().is_empty(), "arrived");
        end(&st, &c.id).await;
    }

    /// A heartbeat pass can hold a reading of the coordinator from before it moved.
    #[tokio::test]
    async fn an_old_reading_does_not_settle_the_summary() {
        for old in ["idle", "usage_limit"] {
            let (_t, st, sink, _ev, proj, c, _) = coordinator_with_spare();
            st.store.set_thread_status(&c.id, old, None).unwrap();
            let seen = st.store.thread(&c.id).unwrap();
            assert!(seat_move::go(&st, &sink, &seen).await.unwrap());
            let mut rx = capture(&st, &st.store.thread(&c.id).unwrap()).await;
            coordinator::chat_send(st.clone(), sink.clone(), &proj.id, "Are you there?").await.unwrap();
            assert!(matches!(rx.try_recv(), Ok(Cmd::Send(_))));
            // The new session is still starting.
            st.store.set_thread_status(&c.id, "starting", None).unwrap();
            let kept = || st.store.coordinator_notes().unwrap().iter().filter(|n| seat_move::is_summary(&n.text)).count();
            assert!(!coordinator::settle_summary(&st, &seen), "{old}: not sent again");
            assert!(!coordinator::has_notes(&st, &proj.id), "{old}: not sent again");
            assert_eq!(kept(), 1, "{old}: kept until the session works");
            st.store.set_thread_session(&c.id, Some("new")).unwrap();
            st.store.set_thread_status(&c.id, "working", None).unwrap();
            assert!(!coordinator::settle_summary(&st, &seen));
            assert_eq!(kept(), 0, "{old}: arrived");
        }
    }

    /// Council can hear of the limit only after the coordinator moved. The new session wasn't cut off.
    #[tokio::test]
    async fn a_limit_heard_of_after_the_move_is_not_told_to_the_new_session() {
        let (_t, st, sink, _ev, _proj, c, _) = coordinator_with_spare();
        st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
        // Also when Council closes right after the account changed: the database alone says so.
        let (probe, seen) = (coordinator::LIMIT_OVER, st.store.thread(&c.id).unwrap());
        st.store.add_coordinator_note(&seen.project_id, probe, None, None).unwrap();
        assert!(seat_move::go(&st, &sink, &seen).await.unwrap());
        let waiting = || st.store.coordinator_notes().unwrap().into_iter().map(|n| n.text).collect::<Vec<_>>();
        assert!(waiting().len() == 1 && seat_move::is_summary(&waiting()[0]), "{:?}", waiting());
        coordinator::on_status(&st, &sink, &StatusChange { thread_id: c.id.clone(), old: "working".into(), new: "usage_limit".into(), request: None }).await;
        assert!(waiting().len() == 1 && seat_move::is_summary(&waiting()[0]), "{:?}", waiting());
        assert_eq!(st.pending_notes.lock().unwrap().values().flatten().count(), 1);
    }

    /// Council closed after the old process stopped and before the account changed. With the heartbeat
    /// off nothing brought the coordinator back.
    #[tokio::test]
    async fn a_move_that_closing_cut_off_goes_on_after_the_restart() {
        // The limit itself can be forgotten by then: it goes on where it was.
        for known in [true, false] {
            let (_t, st, sink, _ev, _proj, c, spare) = coordinator_with_spare();
            st.settings.write().unwrap().heartbeat_minutes = 0;
            st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
            // The move saves that it has to go on before it stops the old process, here for as long as that takes.
            let mut old = capture(&st, &st.store.thread(&c.id).unwrap()).await;
            let going = tokio::spawn({
                let (st, sink, seen) = (st.clone(), sink.clone(), st.store.thread(&c.id).unwrap());
                async move { seat_move::go(&st, &sink, &seen).await }
            });
            assert!(matches!(old.recv().await, Some(Cmd::Stop)));
            going.abort();
            let _ = going.await;
            st.workers.lock().await.clear();
            st.store.set_thread_status(&c.id, "stopped", None).unwrap();
            if !known { st.limits.lock().unwrap().clear(); }
            *st.pending_notes.lock().unwrap() = coordinator::restore(&st.store);
            heartbeat::deliver_due(&st, &sink, crate::store::now_ms()).await;
            assert!(is_running(&st, &c.id).await, "known={known}");
            assert_eq!(st.store.thread(&c.id).unwrap().account_id.as_ref() == Some(&spare.id), known);
            end(&st, &c.id).await;
        }
    }

    /// Stop means stop, also for one that a limit cut off: with the chat's button and from Council itself.
    #[tokio::test]
    async fn a_coordinator_the_user_stopped_at_its_limit_stays_stopped() {
        for (button, minutes, news) in [(true, 0, true), (false, 0, true), (true, 10, false)] {
            let (_t, st, sink, _ev, proj, c, spare) = coordinator_with_spare();
            st.settings.write().unwrap().heartbeat_minutes = minutes;
            st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
            let c = st.store.thread(&c.id).unwrap();
            coordinator::hold_limit_over(&st, &c);
            assert_eq!(st.store.coordinator_notes().unwrap().len(), 1);
            if news { coordinator::hold_plain(&st, &proj.id, "[Council] Thread 8 finished".into()); }
            let mut rx = capture(&st, &c).await;
            if button {
                control_seat(&st, &proj.id, "coordinator", &c.id, c.account_id.as_deref().unwrap(), c.generation, Cmd::Stop).await.unwrap();
            } else {
                stop(&st, &c.id).await.unwrap();
            }
            assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
            st.workers.lock().await.clear();
            st.store.set_thread_status(&c.id, "stopped", None).unwrap();
            heartbeat::deliver_due(&st, &sink, crate::store::now_ms()).await;
            assert!(!is_running(&st, &c.id).await, "button={button} minutes={minutes}");
            assert_ne!(st.store.thread(&c.id).unwrap().account_id.as_ref(), Some(&spare.id));
            assert_eq!(st.store.coordinator_notes().unwrap().len(), news as usize, "only a worker's news still waits");
        }
    }

    /// Council never starts a coordinator that nobody has used, or an idle one with the heartbeat off.
    #[tokio::test]
    async fn an_unused_coordinator_or_one_without_heartbeat_stays() {
        for unused in [true, false] {
            let (_t, st, sink, _ev, proj, c, _) = coordinator_with_spare();
            if unused { st.store.set_thread_session(&c.id, None).unwrap(); } else { st.settings.write().unwrap().heartbeat_minutes = 0; }
            coordinator::hold_plain(&st, &proj.id, "[Council] Thread 8 finished".into());
            coordinator::wake(&st, &sink, &c).await;
            assert!(!is_running(&st, &c.id).await);
            assert_eq!(st.store.thread(&c.id).unwrap().account_id, c.account_id);
        }
    }

    /// The user writes at any moment of the move: the message arrives, in a session that has the summary.
    #[tokio::test]
    async fn a_message_during_the_move_arrives() {
        let one = |delay: u64| async move {
            let (_t, st, sink, _ev, proj, c, spare) = coordinator_with_spare();
            st.store.add_item(&c.id, "user", "Justin", "Build the crafting page", None, None, None).unwrap();
            st.store.set_thread_status(&c.id, "usage_limit", None).unwrap();
            let seen = st.store.thread(&c.id).unwrap();
            let seats = Some((seen.account_id.clone().unwrap(), None, false));
            let sent = async {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                // The page still shows the old account for a moment.
                let seats = seats.filter(|_| st.store.project(&proj.id).unwrap().coordinator_account_id == seen.account_id);
                coordinator::chat_send_with(st.clone(), sink.clone(), &proj.id, "Also a search box", &[], seats, None, None, &[]).await
            };
            let (_, r) = tokio::join!(coordinator::wake(&st, &sink, &seen), sent);
            r.unwrap_or_else(|e| panic!("sent after {delay} ms: {e:#}"));
            assert_eq!(st.store.thread(&c.id).unwrap().account_id.as_ref(), Some(&spare.id));
            end(&st, &c.id).await;
        };
        for delay in [1, 10, 20, 30, 45, 60, 90, 150] { one(delay).await; }
    }

    #[test]
    fn a_limit_ends_at_its_reset_without_a_new_reading() {
        let (_t, st, sink, _ev, _proj) = setup(false);
        let id = st.store.accounts().unwrap()[0].id.clone();
        let now = crate::store::now_ms();
        let at = |limited_at: i64, resets_at: Option<i64>| {
            crate::chats::set_limit(&st, &sink, &id, true, None);
            let mut l = st.limits.lock().unwrap();
            let e = l.get_mut(&id).unwrap();
            e.limited_at = Some(limited_at);
            e.resets_at = resets_at;
        };
        let held = || crate::chats::exhausted(&st, &id);
        at(now - 7_200_000, Some(now / 1000 + 60));
        assert!(held(), "until its reset");
        at(now - 7_200_000, Some(now / 1000 - 1));
        assert!(!held());
        at(now - 60_000, None);
        assert!(held(), "an undated one for an hour");
        at(now - 7_200_000, None);
        assert!(!held());
        at(now - 60_000, Some(now / 1000 - 600));
        assert!(held(), "hit after the reset it names: that date says nothing");
        // The stored reading behaves the same, also for the queue (`has_exhausted_window`).
        crate::chats::set_limit(&st, &sink, &id, false, None);
        let kind = st.store.account(&id).unwrap().kind;
        let row = |seen: i64| serde_json::json!({"account_id": id, "provider": kind.as_str(), "observed_at_ms": seen, "remaining_pct": 0.0}).to_string();
        st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![id, row(now - 7_200_000)]).unwrap();
        assert!(!crate::orchestration::has_exhausted_window(&st.store, &id).unwrap());
        st.store.conn().execute("INSERT INTO orchestration_usage VALUES(?1,?2)", rusqlite::params![id, row(now - 1)]).unwrap();
        assert!(crate::orchestration::has_exhausted_window(&st.store, &id).unwrap());
    }

    fn fake_launcher(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        git::git(dir, &["init", "-q", "-b", "main"]).unwrap();
        git::git(dir, &["remote", "add", "origin", "https://github.com/org/demo.git"]).unwrap();
    }

    #[tokio::test]
    async fn cloud_worker_upgrade_holds_follow_up_until_launcher_is_verified() {
        let (d, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        st.settings.write().unwrap().codex_path = fake("fake_codex_cloud.sh");
        // Force launcher preparation to fail locally before any clone.
        st.settings.write().unwrap().gh_path = d.path().join("missing-gh").display().to_string();
        let cwd = cloud::launcher_dir(&st, &t.project_id, "org/demo", "main");
        resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
        assert!(!cwd.exists());
        send(st.clone(), sink.clone(), &t.id, "held", "Council").await.unwrap();
        for expected in ["Could not prepare", "different origin"] {
            wait_status(&st, &t.id, &["failed"]).await;
            stop_and_wait(&st, &t.id).await;
            let saved = st.store.thread(&t.id).unwrap();
            assert!(saved.error.as_deref().unwrap().contains(expected));
            let item = st.store.cloud_head(&t.id).unwrap().unwrap();
            assert_eq!(item.status.as_deref(), Some("cloud_pending"));
            assert!(!cwd.join("calls").exists());
            if !cwd.exists() {
                fake_launcher(&cwd);
                git::git(&cwd, &["remote", "set-url", "origin", "https://github.com/org/other.git"]).unwrap();
            } else {
                git::git(&cwd, &["remote", "set-url", "origin", "https://github.com/org/demo.git"]).unwrap();
            }
            resume(st.clone(), sink.clone(), &t.id, None).await.unwrap();
            wait_status(&st, &t.id, &["working"]).await;
            let generation = st.store.thread(&t.id).unwrap().generation;
            recover_cloud(&st, &sink, &t.id, generation, &item.id, "cloud_pending").await.unwrap();
        }
        wait_status(&st, &t.id, &["idle"]).await;
        assert_eq!(std::fs::read_to_string(cwd.join("calls")).unwrap().lines().count(), 1);
        stop_and_wait(&st, &t.id).await;
    }

    #[tokio::test]
    async fn five_cloud_monitors_keep_provider_age_across_restarts() {
        use crate::mcp::{tools::call, Grant, Owner};
        use crate::store::{now_ms, CloudMonitor};
        use serde_json::{json, Value};

        let (_dir, st, sink, _, project) = setup(false);
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        st.settings.write().unwrap().codex_path = fake("fake_codex_cloud.sh");
        st.settings.write().unwrap().resume_after_restart = true;
        let mut input = project_input(&project);
        input.github_repo = Some("org/demo".into());
        let project = update_project(&st, &project.id, input).unwrap();
        let cwd = cloud::launcher_dir(&st, &project.id, "org/demo", "main");
        let log = cwd.join("calls");
        let grant = Grant { owner: Owner::Coordinator, project_id: project.id.clone(), thread_id: "fixture".into() };

        // Anchor 22:53 UTC at the test clock. Four different observations
        // from 21:00 through 21:03, plus a legacy row with only local text.
        let at = |h: i64, m: i64| (60 * h + m) * 60_000;
        let midnight = now_ms() - at(22, 53);
        let restart = midnight + at(22, 5);
        let mut ids = vec![];
        for n in 0..5 {
            let t = st.store.insert_thread(&project.id, "Synthetic", "fixture", "codex", &account.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
            let branch = format!("codex/test-{n}");
            st.store.reserve_branch(&t.id, &project, &branch, "main").unwrap();
            st.store.set_thread_cloud(&t.id, None, &branch, "main").unwrap();
            st.store.set_thread_started(&t.id).unwrap();
            st.store.begin_cloud_dispatch(&t.id).unwrap();
            st.store.pin_codex_session(&t.id, t.generation, &format!("cloud-thread-{n}")).unwrap();
            st.store.set_run_field(&t.id, t.generation, "last_activity", "busy for 0 min").unwrap();
            if n < 4 {
                let progress = midnight + at(21, n);
                let monitor = CloudMonitor {
                    last_activity: Some(progress), activity: Some("Command".into()), last_event: Some(progress),
                    since: progress, last_check: Some(restart), last_busy: Some(restart), ..Default::default()
                };
                assert_eq!(monitor.progress_age_minutes(restart), Some(65 - n));
                st.store.save_cloud_monitor(&t.id, t.generation, &monitor).unwrap();
            }
            ids.push(t.id);
        }
        for pass in 0..2 {
            for id in &ids {
                if pass > 0 { stop_and_wait(&st, id).await; }
                st.store.set_thread_status(id, "working", None).unwrap();
            }
            *st.interrupted.lock().unwrap() = st.store.mark_threads_interrupted().unwrap();
            resume_interrupted(&st).await;
            for id in &ids { wait_status(&st, id, &["working"]).await; }
            tokio::time::timeout(Duration::from_secs(5), async {
                while !ids[..4].iter().all(|id| st.store.thread(id).unwrap().cloud_monitor.unwrap().warned) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert!(!log.exists(), "passive restore must not submit a turn");
        }
        assert!(!cwd.exists(), "passive restore must not prepare a launcher");
        fake_launcher(&cwd);
        // Only explicit follow-ups may generate a busy reply. Each is
        // rejected four times, without an item or a progress reset.
        for id in &ids { send(st.clone(), sink.clone(), id, "always-busy", "Council").await.unwrap(); }
        tokio::time::timeout(Duration::from_secs(8), async {
            while !ids.iter().all(|id| st.store.items(id, None).unwrap().iter().any(|i| i.text.contains("three retries"))) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 20);
        let list: Value = serde_json::from_str(&call(&st, &grant, "list_workers", &json!({})).await.unwrap()).unwrap();
        for (n, id) in ids.iter().enumerate() {
            let task = format!("cloud-thread-{n}");
            assert_eq!(calls.matches(&format!("{task} always-busy")).count(), 4);
            let summary = list["workers"].as_array().unwrap().iter().find(|r| r["id"] == *id).unwrap();
            let detail: Value = serde_json::from_str(&call(&st, &grant, "read_worker", &json!({"id": id})).await.unwrap()).unwrap();
            for row in [summary, &detail] {
                assert_eq!(row["cloud_task"], task);
                assert_eq!(row["local_status"], "working");
                assert_eq!(row["status"], if n < 4 { "stale" } else { "unknown" });
                assert!(row["cloud_monitor"]["last_busy"].as_i64().unwrap() > restart);
                assert!(row["cloud_monitor"]["last_check"].as_i64().unwrap() > restart);
                if n < 4 {
                    assert_eq!(row["provider_progress_age_minutes"], 113 - n);
                    assert_eq!(row["cloud_monitor"]["last_activity"], midnight + at(21, n as i64));
                } else {
                    assert!(row["provider_progress_age_minutes"].is_null() && row["last_activity"].is_null());
                }
            }
            let t = st.store.thread(id).unwrap();
            let warnings = st.store.items(id, None).unwrap().into_iter().filter(|i| i.text.starts_with("No new cloud progress")).count();
            assert_eq!(warnings, usize::from(n < 4));
            assert!(heartbeat::findings(&[(t, 0)], now_ms(), 5).is_empty());
        }
        // Resolve only the first rejected message. Other workers stay paused.
        std::fs::write(cwd.join("ready"), "").unwrap();
        let first = &ids[0];
        let item = st.store.cloud_head(first).unwrap().unwrap();
        recover_cloud(&st, &sink, first, st.store.thread(first).unwrap().generation, &item.id, "cloud_rejected").await.unwrap();
        wait_status(&st, first, &["idle"]).await;
        let recovered = st.store.thread(first).unwrap().cloud_monitor.unwrap();
        assert_eq!(recovered.state, "completed");
        assert_eq!(recovered.progress_age_minutes(now_ms()), Some(0));
        assert_eq!(std::fs::read_to_string(log).unwrap().lines().count(), 21);
        for id in &ids { stop_and_wait(&st, id).await; }
    }

    #[tokio::test]
    async fn cloud_worker_runs_reconnects_and_takes_follow_ups() {
        let (t, st, sink, _ev, proj) = setup(false);
        let mut input = project_input(&proj);
        input.github_repo = Some("org/demo".into());
        let proj = update_project(&st, &proj.id, input).unwrap();
        let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let th = st.store.insert_thread(&proj.id, "Cloud fix", "Fix it", "codex", &codex.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
        st.store.reserve_branch(&th.id, &proj, "codex/dm-1-cloud-fix", "main").unwrap();
        st.store.set_thread_cloud(&th.id, Some("env_1"), "codex/dm-1-cloud-fix", "main").unwrap();
        let (image, _) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        let err = send_with(st.clone(), sink.clone(), &th.id, "caption", "User", &[image], None, None).await.unwrap_err();
        assert!(err.to_string().contains("cannot receive images"));
        assert!(st.store.items(&th.id, None).unwrap().is_empty());
        assert_eq!(st.store.conn().query_row("SELECT count(*) FROM send_routes", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        st.store.set_thread_started(&th.id).unwrap();
        st.settings.write().unwrap().codex_path = fake("fake_codex_cloud.sh");
        assert!(resume(st.clone(), sink.clone(), &th.id, None).await.is_err());
        assert!(send(st.clone(), sink.clone(), &th.id, "retry", "user").await.is_err());
        fake_launcher(t.path());
        let calls = || std::fs::read_to_string(t.path().join("calls")).unwrap();
        let launch = worker::CloudLaunch { program: fake("fake_codex_cloud.sh").into(), account: codex.clone(), cwd: t.path().to_path_buf(), env: Some("env_1".into()), model: None };
        assert_eq!(launch.args(None, "go"), ["exec", "--cloud", "--json", "--env", "env_1", "go"]);
        assert_eq!(launch.args(Some("tid"), "more"), ["exec", "resume", "--cloud", "--json", "tid", "more"]);
        // A dropped stream must not cause an automatic follow-up.
        worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), th.generation, launch.clone(), Some("drop-me: build the thing".into()), true).await.unwrap();
        let snapshot = || st.store.thread(&th.id).unwrap();
        let texts = || st.store.items(&th.id, None).unwrap().into_iter().map(|i| i.text).collect::<Vec<_>>();
        async fn until(condition: impl Fn() -> bool) {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !condition() { tokio::time::sleep(Duration::from_millis(10)).await; }
            }).await.unwrap();
        }
        until(|| texts().iter().any(|x| x.starts_with("No live cloud stream"))).await;
        let mut monitor = snapshot().cloud_monitor.unwrap();
        assert_eq!(monitor.state, "unknown");
        assert!(monitor.last_activity.is_some() && monitor.transport_error.is_some() && monitor.last_busy.is_none());
        assert_eq!(texts().iter().filter(|x| *x == "First progress").count(), 1);
        assert!(!texts().join(" ").contains("secret-detail"));

        // Restore an aged snapshot in a fresh worker generation without an exec turn.
        stop_and_wait(&st, &th.id).await;
        monitor.since -= 46 * 60_000;
        monitor.last_activity = Some(monitor.since);
        st.store.save_cloud_monitor(&th.id, snapshot().generation, &monitor).unwrap();
        st.store.set_thread_status(&th.id, "working", None).unwrap();
        *st.interrupted.lock().unwrap() = st.store.mark_threads_interrupted().unwrap();
        st.settings.write().unwrap().resume_after_restart = true;
        resume_interrupted(&st).await;
        until(|| texts().iter().any(|s| s.contains("46 minutes"))).await;
        stop_and_wait(&st, &th.id).await;
        worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), snapshot().generation, launch.clone(), None, false).await.unwrap();
        until(|| snapshot().cloud_monitor.unwrap().state == "stale").await;
        assert_eq!(calls().lines().count(), 1);
        assert_eq!(texts().iter().filter(|x| x.contains("No new cloud progress")).count(), 1);
        assert_eq!(snapshot().cloud_monitor.unwrap().last_event, monitor.last_event);

        let send_id = uuid::Uuid::new_v4().to_string();
        let retry = || send_with(st.clone(), sink.clone(), &th.id, "transport", "Council",
            &[], th.account_id.as_deref(), Some(&send_id));
        retry().await.unwrap();
        until(|| snapshot().cloud_monitor.unwrap().transport_error != monitor.transport_error).await;
        assert_eq!(snapshot().cloud_monitor.unwrap().last_event, monitor.last_event);
        assert!(snapshot().cloud_monitor.unwrap().last_busy.is_none());
        assert!(!texts().join(" ").contains("secret-detail"));

        let head = || st.store.cloud_head(&th.id).unwrap().unwrap();
        let uncertain = head();
        assert_eq!(uncertain.status.as_deref(), Some("cloud_uncertain"));
        let receipt = format!("send-{send_id}");
        assert_eq!(uncertain.ref_.as_deref(), Some(receipt.as_str()));
        retry().await.unwrap(); // Lost Remote response, never a second user row.
        assert_eq!(head(), uncertain);
        assert_eq!(texts().iter().filter(|x| *x == "transport").count(), 1);
        let gen = snapshot().generation;
        assert!(recover_cloud(&st, &sink, &th.id, gen, &uncertain.id, "cloud_rejected").await.is_err());
        recover_cloud(&st, &sink, &th.id, gen, &uncertain.id, "cloud_uncertain").await.unwrap();
        retry().await.unwrap();
        assert!(st.store.cloud_head(&th.id).unwrap().is_none());
        assert_eq!(calls().matches("transport").count(), 1);

        // Only retry an explicitly rejected prompt, in FIFO order.
        for msg in ["busy-once summary", "Please add tests"] {
            send(st.clone(), sink.clone(), &th.id, msg, "Council").await.unwrap();
        }
        until(|| snapshot().status == "idle" && texts().iter().any(|s| s == "Cloud says: Please add tests")).await;
        let recovered = snapshot().cloud_monitor.unwrap();
        assert_eq!(recovered.state, "completed");
        assert!(recovered.last_busy.is_some() && !recovered.warned);
        let log = calls();
        let resumed = log.lines().skip(1).map(|l| l.strip_prefix("exec resume --cloud --json cloud-thread-1 ").unwrap()).collect::<Vec<_>>();
        assert_eq!(resumed, ["transport", "busy-once summary", "busy-once summary", "Please add tests"]);
        for msg in ["always-busy", "second"] {
            send(st.clone(), sink.clone(), &th.id, msg, "Council").await.unwrap();
        }
        command(&st, &th.id, Cmd::Send("third".into())).await.unwrap();
        until(|| texts().iter().any(|s| s.contains("three retries"))).await;
        assert_eq!(calls().matches("always-busy").count(), 4);
        let open = || st.store.timeline(&th.id, 1, false, None).unwrap().0.into_iter()
            .filter(|i| i.kind == "user").map(|i| (i.text, i.status.unwrap())).collect::<Vec<_>>();
        let pending = vec![("always-busy".into(), "cloud_rejected".into()), ("second".into(), "cloud_pending".into()), ("third".into(), "cloud_pending".into())];
        assert_eq!(open(), pending);
        let previous = snapshot().generation;
        let before = calls();
        stop_and_wait(&st, &th.id).await;
        st.store.mark_threads_interrupted().unwrap();
        worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), previous, launch.clone(), None, false).await.unwrap();
        until(|| snapshot().status == "working").await;
        assert_eq!(open(), pending);
        assert_eq!(calls(), before);
        let gen = snapshot().generation;
        let second = st.store.items(&th.id, None).unwrap().into_iter().find(|i| i.text == "second").unwrap();
        assert!(recover_cloud(&st, &sink, &th.id, gen, &second.id, "cloud_pending").await.is_err());
        assert!(recover_cloud(&st, &sink, &th.id, previous, &head().id, "cloud_rejected").await.is_err());
        std::fs::write(t.path().join("ready"), "").unwrap();
        for (msg, status) in pending {
            let it = head();
            assert_eq!(it.text, msg);
            recover_cloud(&st, &sink, &th.id, gen, &it.id, &status).await.unwrap();
            assert!(recover_cloud(&st, &sink, &th.id, gen, &it.id, &status).await.is_err());
            until(|| st.store.item(&it.id).unwrap().status.as_deref() == Some("cloud_sent")).await;
        }
        assert!(st.store.cloud_head(&th.id).unwrap().is_none());
        let log = calls();
        assert_eq!(log[before.len()..].lines().map(|s| s.split_whitespace().last().unwrap()).collect::<Vec<_>>(), ["always-busy", "second", "third"]);

        // Reopen an on-disk snapshot with a claimed and a waiting row.
        // A crash may have occurred on either side of the actual spawn.
        let db = t.path().join("crash.sqlite");
        st.store.snapshot_to(&db).unwrap();
        let disk = Store::open(&db).unwrap();
        let interrupted = disk.enqueue_codex_followup(&snapshot(), "Council", "in-flight").unwrap();
        disk.cloud_transition(&th.id, gen, &interrupted.id, "cloud_queued", "cloud_sending").unwrap();
        disk.enqueue_codex_followup(&snapshot(), "Council", "unsent").unwrap();
        drop(disk);
        let reopened = Store::open(&db).unwrap();
        reopened.mark_threads_interrupted().unwrap();
        let rows = reopened.timeline(&th.id, 1, false, None).unwrap().0;
        assert_eq!(rows.iter().map(|i| (i.text.as_str(), i.status.as_deref())).collect::<Vec<_>>(),
            [("in-flight", Some("cloud_uncertain")), ("unsent", Some("cloud_pending"))]);
        assert_eq!(calls(), log);
        // Cloud workers don't count toward the local limit; Stop detaches.
        assert_eq!(coordinator::running_workers(&st, None), 0);
        stop_and_wait(&st, &th.id).await;
        assert_eq!(snapshot().status, "stopped");

        // A CLI without the required flags cannot receive a prompt.
        let mut unsupported = launch.clone();
        unsupported.program = "/bin/true".into();
        let before = calls();
        worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), snapshot().generation, unsupported, Some("mismatch".into()), false).await.unwrap();
        until(|| snapshot().cloud_monitor.unwrap().state == "unsupported").await;
        assert_eq!(calls(), before);
        stop_and_wait(&st, &th.id).await;
        let held = head();
        assert_eq!(held.status.as_deref(), Some("cloud_pending"));

        // Explicitly release the held row on a capable CLI. The CLI
        // cannot silently switch to a different remote task.
        worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), snapshot().generation, launch.clone(), None, false).await.unwrap();
        until(|| snapshot().status == "working").await;
        recover_cloud(&st, &sink, &th.id, snapshot().generation, &held.id, "cloud_pending").await.unwrap();
        until(|| snapshot().status == "failed").await;
        stop_and_wait(&st, &th.id).await;
        assert_eq!(snapshot().session_id.as_deref(), Some("cloud-thread-1"));
        assert!(!texts().join(" ").contains("Cloud says: mismatch"));

        assert!(changes(&st, &th.id).unwrap_err().to_string().contains("cloud worker"));
    }

    pub(super) fn new(proj: &Project, st: &AppState, kind: BackendKind, title: &str) -> NewThread {
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap();
        NewThread { project_id: proj.id.clone(), title: title.into(), task: "Do the thing".into(), account_id: a.id, profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: None, start_from: None }
    }

    #[tokio::test]
    async fn branch_ownership_precedes_local_and_cloud_side_effects() {
        let (_dir, st, sink, _, project) = setup(true);
        let mut input = project_input(&project);
        input.github_repo = Some("org/demo".into());
        let project = update_project(&st, &project.id, input).unwrap();
        let pattern = st.settings().claude_branch_pattern;
        st.settings.write().unwrap().codex_branch_pattern = pattern;
        let branch = "claude/dm-42-fix";
        let owner = st.store.insert_thread(&project.id, "Fix", "task", "claude", "a", None, "edit_in_worktree", "user", "worker", true).unwrap();
        st.store.reserve_branch(&owner.id, &project, branch, "main").unwrap();
        for cloud in [false, true] {
            let mut req = new(&project, &st, BackendKind::Codex, "Fix");
            req.issue = Some(42);
            req.cloud = cloud;
            let err = start_thread(st.clone(), sink.clone(), req).await.unwrap_err();
            assert!(err.to_string().contains("Cannot reserve branch"), "{err}");
        }
        assert!(!worktree_dir(&st, &project.id, branch).exists());
        assert_eq!(st.store.threads(Some(&project.id)).unwrap().len(), 1);

        st.store.check_branch_owner(&project, &owner.id, branch).unwrap();
        let other = st.store.create_thread(&project.id, "Other", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
        assert!(st.store.set_thread_cloud(&other.id, None, branch, "main").is_err());
        assert!(st.store.set_thread_worktree(&other.id, "/unused", Some(branch), Some("main")).is_err());
        // A database from before atomic reservations may already contain a duplicate.
        st.store.conn().execute("UPDATE threads SET branch=?1 WHERE id=?2", rusqlite::params![branch, other.id]).unwrap();
        assert!(st.store.check_branch_owner(&project, &owner.id, branch).is_err());

        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let race = |backend: &'static str| {
                let t = st.store.create_thread(&project.id, "Other", "task", backend, "a", None, "edit_in_worktree", "user").unwrap();
                barrier.wait();
                st.store.reserve_branch(&t.id, &project, "shared/branch", "main").is_ok()
            };
            let a = scope.spawn(move || race("claude"));
            let b = scope.spawn(move || race("codex"));
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
    }

    fn web_fixture() -> (tempfile::TempDir, Arc<AppState>, Sink, Project) {
        use std::os::unix::fs::PermissionsExt;
        let (d, st, sink, _, proj) = setup(true);
        let mut input = project_input(&proj);
        input.github_repo = Some("org/demo".into());
        let proj = update_project(&st, &proj.id, input).unwrap();
        let program = d.path().join("fake");
        std::fs::copy(fake("fake_claude_cloud.py"), &program).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        {
            let mut s = st.settings.write().unwrap();
            s.github_enabled = true;
            s.gh_path = program.display().to_string();
            s.claude_path = s.gh_path.clone();
        }
        std::fs::write(d.path().join("repo/private-file"), "local").unwrap();
        (d, st, sink, proj)
    }

    #[tokio::test]
    async fn delayed_conflicting_web_links_are_recovery_only_even_after_restart() {
        let (d, st, sink, proj) = web_fixture();
        std::fs::write(d.path().join("split"), "").unwrap();
        let mut req = new(&proj, &st, BackendKind::Claude, "conflict");
        req.cloud = true;
        let err = start_thread(st.clone(), sink.clone(), req).await.unwrap_err();
        assert!(err.to_string().contains("Ambiguous"), "{err}");
        let t = st.store.threads(Some(&proj.id)).unwrap().remove(0);
        assert_eq!(t.status, "failed");
        assert!(t.session_id.is_none());
        let items = st.store.items(&t.id, None).unwrap();
        let first = std::fs::read_to_string(d.path().join("launches")).unwrap();
        for id in [first.trim(), "cse_conflict123"] {
            assert!(items.iter().any(|i| i.text.contains(&format!("https://claude.ai/code/{id}"))));
        }
        st.store.set_thread_status(&t.id, "starting", None).unwrap();
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
        assert!(resume(st.clone(), sink.clone(), &t.id, None).await.is_err());
        assert!(send(st.clone(), sink, &t.id, "follow up", "Coordinator").await.is_err());
        assert!(current_head(&st, &t).await.is_err());
        assert_eq!(std::fs::read_to_string(d.path().join("launches")).unwrap(), first);
    }

    #[tokio::test]
    async fn codex_conflict_quarantines_new_and_reconnected_streams() {
        for reconnect in [false, true] {
            let (d, st, sink, project) = web_fixture();
            let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
            let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &account.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
            st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
            st.store.set_thread_cloud(&t.id, None, "codex/work", "main").unwrap();
            st.store.set_thread_started(&t.id).unwrap();
            fake_launcher(d.path());
            let msg = if reconnect {
                st.store.begin_cloud_dispatch(&t.id).unwrap();
                st.store.pin_codex_session(&t.id, t.generation, "cloud-thread-1").unwrap();
                st.store.pin_codex_session(&t.id, t.generation, "cloud-thread-1").unwrap();
                st.store.mark_threads_interrupted().unwrap();
                "conflict-resume"
            } else {
                "conflict-new"
            };
            let launch = worker::CloudLaunch {
                program: fake("fake_codex_cloud.sh").into(), account, cwd: d.path().to_owned(), env: None, model: None,
            };
            worker::spawn_cloud(st.clone(), sink.clone(), t.id.clone(), t.generation, launch.clone(), Some(msg.into()), !reconnect).await.unwrap();
            wait_status(&st, &t.id, &["failed"]).await;
            tokio::time::timeout(Duration::from_secs(3), async {
                while st.workers.lock().await.contains_key(&t.id) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            st.store.mark_threads_interrupted().unwrap();
            let saved = st.store.thread(&t.id).unwrap();
            assert_eq!(saved.session_id.as_deref(), Some("cloud-thread-1"));
            let evidence = saved.error.as_deref().unwrap();
            assert!(evidence.contains("cloud-thread-1") && evidence.contains("cloud-thread-2"), "{evidence}");
            assert!(st.store.require_cloud_session(&saved).is_err());
            assert!(st.store.set_thread_session(&t.id, None).is_err());
            assert!(st.store.begin_cloud_dispatch(&t.id).is_err());
            assert!(worker::spawn_cloud(st, sink, t.id, t.generation, launch, Some("follow-up".into()), false).await.is_err());
        }
    }

    #[test]
    fn codex_generation_and_cloud_dispatch_are_claimed_together() {
        let (_d, st, _, project) = web_fixture();
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &account.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
        let claim = |generation, create| st.store.begin_codex_run(&t.id, &account.id, generation, create);
        assert!(claim(0, true).is_err());
        assert!(st.store.begin_local_run(&t.id, &account.id, 0).is_err());
        assert_eq!(st.store.thread(&t.id).unwrap().generation, 0);
        st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
        st.store.set_thread_cloud(&t.id, Some("env"), "codex/work", "main").unwrap();
        st.store.set_thread_started(&t.id).unwrap();
        assert!(claim(1, true).is_err());
        let first = claim(0, true).unwrap();
        assert_eq!(first.generation, 1);
        assert!(claim(1, true).is_err());
        assert!(!st.store.set_run_field(&t.id, 1, "session_id", "unverified").unwrap());
        st.store.pin_codex_session(&t.id, 1, "confirmed").unwrap();
        let old = st.store.thread(&t.id).unwrap();
        let current = claim(1, false).unwrap();
        assert!(st.store.require_cloud_session(&old).is_err());
        assert!(st.store.pin_codex_session(&t.id, 1, "late").is_err());
        assert!(st.store.mark_worker_done(&t.id, 1).is_err());
        st.store.require_cloud_session(&current).unwrap();
        assert_eq!(current.session_id.as_deref(), Some("confirmed"));
    }

    #[test]
    fn confirmed_codex_restart_keeps_the_original_environment() {
        let (_d, st, _, project) = web_fixture();
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &account.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
        st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
        st.store.set_thread_cloud(&t.id, Some("env_original"), "codex/work", "main").unwrap();
        st.store.set_thread_started(&t.id).unwrap();
        st.store.begin_cloud_dispatch(&t.id).unwrap();
        st.store.pin_codex_session(&t.id, t.generation, "cloud-thread-1").unwrap();
        assert_eq!(st.store.mark_threads_interrupted().unwrap(), [t.id.clone()]);
        let recovered = st.store.thread(&t.id).unwrap();
        assert_eq!(recovered.cloud_env.as_deref(), Some("env_original"));
        st.store.require_cloud_session(&recovered).unwrap();
        assert!(st.store.begin_cloud_dispatch(&t.id).is_err());
        let mut changed = project_input(&project);
        changed.github_repo = Some("org/other".into());
        st.store.update_project(&project.id, &changed).unwrap();
        assert!(st.store.require_cloud_session(&recovered).is_err());
    }

    #[tokio::test]
    async fn interrupted_cloud_initialization_never_creates_a_session() {
        let (d, st, sink, project) = web_fixture();
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap();
            for step in 0..=4 {
                let backend = kind.as_str();
                let branch = format!("{backend}/interrupted-{step}");
                let t = st.store.insert_thread(&project.id, "Crash", "task", backend, &account.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
                if step >= 1 { st.store.reserve_branch(&t.id, &project, &branch, "main").unwrap(); }
                if step >= 2 {
                    let env = if kind == BackendKind::Codex { "env_1".into() } else { format!("org/demo@{}", "a".repeat(40)) };
                    st.store.set_thread_cloud(&t.id, Some(&env), &branch, "main").unwrap();
                }
                if step >= 3 { st.store.set_thread_started(&t.id).unwrap(); }
                if step >= 4 {
                    st.store.begin_cloud_dispatch(&t.id).unwrap();
                    assert!(st.store.begin_cloud_dispatch(&t.id).is_err());
                }
                assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
                let recovered = st.store.thread(&t.id).unwrap();
                assert_eq!(recovered.status, "failed");
                assert!(recovered.cloud && recovered.session_id.is_none());
                assert!(st.store.begin_cloud_dispatch(&t.id).is_err());
                assert!(resume(st.clone(), sink.clone(), &t.id, None).await.is_err());
                assert!(send(st.clone(), sink.clone(), &t.id, "more", "Coordinator").await.is_err());
                assert!(worker_spec(&st, &recovered).await.is_err());
                if step == 0 { assert!(cloud::brief(&project, &recovered, "").is_err()); }
            }
        }
        assert!(!d.path().join("launches").exists());
        let dir = cloud::launcher_dir(&st, &project.id, "org/demo", "main");
        assert!(!dir.exists());
        assert_ne!(dir, cloud::launcher_dir(&st, &project.id, "org/other", "main"));
        assert_ne!(dir, cloud::launcher_dir(&st, &project.id, "org/demo", "next"));
    }

    #[test]
    fn review_requires_a_full_lowercase_sha_even_when_the_strings_match() {
        for invalid in ["", "abcd", &"A".repeat(40), &"x".repeat(40), &"a".repeat(41)] {
            assert!(verify_review_sha(Some(invalid), invalid).is_err());
        }
        assert!(verify_review_sha(None, &"a".repeat(40)).is_err());
    }

    async fn delivered_cloud_fixture(kind: BackendKind) -> (tempfile::TempDir, Arc<AppState>, Sink, Thread) {
        let (d, st, sink, project) = web_fixture();
        let t = if kind == BackendKind::Claude {
            let mut req = new(&project, &st, kind, "review me");
            req.cloud = true;
            start_thread(st.clone(), sink.clone(), req).await.unwrap()
        } else {
            let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap();
            let t = st.store.insert_thread(&project.id, "Worker", "task", "codex", &account.id, None, "edit_in_worktree", "user", "worker", true).unwrap();
            st.store.reserve_branch(&t.id, &project, "codex/work", "main").unwrap();
            st.store.set_thread_cloud(&t.id, None, "codex/work", "main").unwrap();
            st.store.set_thread_started(&t.id).unwrap();
            st.store.begin_cloud_dispatch(&t.id).unwrap();
            st.store.pin_codex_session(&t.id, t.generation, "cloud-thread-1").unwrap();
            st.store.thread(&t.id).unwrap()
        };
        (d, st, sink, t)
    }

    #[tokio::test]
    async fn codex_send_id_owns_one_fifo_row_and_one_wake() {
        let (_dir, st, sink, t) = delivered_cloud_fixture(BackendKind::Codex).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), worker::Registration::fixture(t.generation, tx));
        let token = uuid::Uuid::new_v4().to_string();
        let send = || send_with(st.clone(), sink.clone(), &t.id, "hold", "Coordinator",
            &[], t.account_id.as_deref(), Some(&token));
        send().await.unwrap();
        send().await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::CloudWake)));
        assert!(rx.try_recv().is_err());
        let first = st.store.cloud_head(&t.id).unwrap().unwrap();
        assert_eq!(first.text, "hold");
        assert_eq!(first.status.as_deref(), Some("cloud_queued"));
        assert_eq!(first.ref_, Some(format!("send-{token}")));
        assert_eq!(st.store.items(&t.id, None).unwrap(), vec![first.clone()]);
        assert!(send_with(st.clone(), sink.clone(), &t.id, "changed", "Coordinator",
            &[], t.account_id.as_deref(), Some(&token)).await.is_err());

        // A new generation does not authorize a transport retry to wake
        // the monitor, skip uncertainty, or send to a different session.
        st.store.cloud_transition(&t.id, t.generation, &first.id, "cloud_queued", "cloud_sending").unwrap();
        st.workers.lock().await.remove(&t.id);
        let next = st.store.begin_codex_run(&t.id, t.account_id.as_deref().unwrap(), t.generation, false).unwrap();
        send().await.unwrap();
        assert!(!is_running(&st, &t.id).await);
        assert_eq!(st.store.thread(&t.id).unwrap().generation, next.generation);
        let held = st.store.cloud_head(&t.id).unwrap().unwrap();
        assert_eq!(held.status.as_deref(), Some("cloud_uncertain"));
        // Simulate a replaced task in the synthetic store. Ordinary setters
        // intentionally cannot overwrite a Codex receipt.
        st.store.conn().execute("UPDATE threads SET session_id='other-task' WHERE id=?", [&t.id]).unwrap();
        assert!(send().await.is_err());
        assert_eq!(st.store.items(&t.id, None).unwrap(), vec![held]);
    }

    #[tokio::test]
    async fn read_only_claude_cloud_is_rejected_before_dispatch_and_on_legacy_reconnect() {
        use crate::mcp::{tools::call, Grant, Owner};
        // Codex cloud reviewers are read-only cloud workers (projects::autopilot); Claude Code on
        // the web has no end of turn to read a verdict from.
        for kind in [BackendKind::Claude] {
            let (d, st, sink, project) = web_fixture();
            let mut req = new(&project, &st, kind, "review");
            req.profile = "read_only".into();
            req.cloud = true;
            let err = start_thread(st.clone(), sink.clone(), req).await.unwrap_err();
            assert!(err.to_string().contains("unsupported"));
            let mut input = project_input(&project);
            input.worker_tools.cloud_default = true;
            input.worker_tools.claude_cloud_default = true;
            st.store.update_project(&project.id, &input).unwrap();
            let grant = Grant { owner: Owner::Coordinator, project_id: project.id.clone(), thread_id: "fixture".into() };
            let mut args = json!({"backend":kind.as_str(),"title":"Review","task":"Inspect","permission_profile":"read_only"});
            for explicit in [false, true] {
                if explicit { args["cloud"] = json!(true); }
                let err = call(&st, &grant, "spawn_worker", &args).await.unwrap_err();
                assert!(err.to_string().contains("unsupported"), "{err}");
            }
            assert!(st.store.threads(Some(&project.id)).unwrap().is_empty());
            assert!(!d.path().join("launches").exists());

            // Model a persisted session from a version that allowed this profile.
            let (_d, st, sink, t) = delivered_cloud_fixture(kind).await;
            st.store.conn().execute("UPDATE threads SET profile='read_only' WHERE id=?1", [&t.id]).unwrap();
            let saved = st.store.thread(&t.id).unwrap();
            let before = st.store.items(&t.id, None).unwrap().len();
            assert!(effective_instructions(&st, &saved).unwrap_err().to_string().contains("unsupported"));
            assert!(st.store.require_cloud_session(&saved).is_err());
            assert!(worker_spec(&st, &saved).await.is_err());
            let passive = resume(st.clone(), sink.clone(), &t.id, None).await;
            if kind == BackendKind::Codex { passive.unwrap(); }
            else { assert!(passive.is_err()); }
            assert!(resume(st.clone(), sink.clone(), &t.id, Some("retry".into())).await.is_err());
            assert!(send(st.clone(), sink, &t.id, "more", "Coordinator").await.is_err());
            assert_eq!(st.store.items(&t.id, None).unwrap().len(), before);
            assert!(!is_running(&st, &t.id).await);
        }
    }

    #[tokio::test]
    async fn local_review_brief_stays_read_only_on_resume() {
        let (d, st, _, project) = web_fixture();
        let req = new(&project, &st, BackendKind::Claude, "review");
        let t = st.store.create_thread(&project.id, "Review", "Inspect", "claude", &req.account_id, None, "read_only", "user").unwrap();
        st.store.reserve_branch(&t.id, &project, "review", "main").unwrap();
        let cwd = worktree_dir(&st, &project.id, "review");
        git::add_worktree(&d.path().join("repo"), &cwd, "review", "main").unwrap();
        st.store.set_thread_worktree(&t.id, cwd.to_str().unwrap(), Some("review"), Some("main")).unwrap();
        for session in [None, Some("fixture")] {
            st.store.set_thread_session(&t.id, session).unwrap();
            let t = st.store.thread(&t.id).unwrap();
            let spec = worker_spec(&st, &t).await.unwrap();
            assert_eq!(spec.profile, PermissionProfile::ReadOnly);
            let brief = spec.system_append.unwrap();
            assert!(brief.contains("pinned GitHub reads") && !brief.contains("git diff"));
            assert!(brief.contains("merge base to the pinned head") && brief.contains("Recheck both refs"));
            assert!(brief.contains("expected_sha, passed true/false"));
            for directive in ["Commit your work", "Edit files", "git push", "open_pr", "Scratch files"] {
                assert!(!brief.contains(directive), "{brief}");
            }
        }
    }

    #[tokio::test]
    async fn cloud_review_rejects_a_push_between_inspection_and_verdict() {
        use crate::mcp::{tools::call, Grant, Owner};
        for kind in [BackendKind::Codex, BackendKind::Claude] {
            let (d, st, _, t) = delivered_cloud_fixture(kind).await;
            let account=st.store.accounts().unwrap().into_iter().find(|a|a.kind!=kind).unwrap();
            let seat=st.store.create_thread_kind(&t.project_id,"Reviewer","review",account.kind.as_str(),&account.id,None,"read_only","user","reviewer").unwrap();
            let reviewer = Grant { owner: Owner::Reviewer, project_id: t.project_id.clone(), thread_id: seat.id };
            let head = d.path().join("head");
            std::fs::write(d.path().join("comparison"), "ahead").unwrap();
            std::fs::write(&head, "a".repeat(40)).unwrap();
            let inspected = current_head(&st, &t).await.unwrap();
            let pushed = "b".repeat(40);
            std::fs::write(&head, &pushed).unwrap();
            let mut args = json!({"id":t.id, "summary":"reviewed", "passed":true, "commit":pushed});
            assert!(call(&st, &reviewer, "record_review", &args).await.unwrap_err().to_string().contains("expected_sha"));
            args["expected_sha"] = json!(inspected);
            for passed in [false, true] {
                args["passed"] = json!(passed);
                assert!(call(&st, &reviewer, "record_review", &args).await.unwrap_err().to_string().contains("branch moved"));
            }
            assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "review"));
            st.store.add_item(&t.id, "review", "Reviewer", "legacy", Some(&json!({"passed":true,"commit":pushed,"branch":t.branch})), None, None).unwrap();
            assert!(review_gate(&st, &t).await.is_err());
            args["expected_sha"] = json!(pushed);
            args["commit"] = json!(inspected);
            call(&st, &reviewer, "record_review", &args).await.unwrap();
            let review = review_gate(&st, &t).await.unwrap().review;
            let data = review.data.unwrap();
            assert_eq!(data["commit"], pushed);
            assert_eq!(data["expected_sha"], pushed);
            std::fs::write(&head, "c".repeat(40)).unwrap();
            assert!(review_gate(&st, &t).await.is_err());
            assert!(!d.path().join("created").exists());
        }
    }

    #[tokio::test]
    async fn cloud_pr_races_invalidate_the_review() {
        let head = "a".repeat(40);
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            for mode in ["before", "during", "ready", "stable"] {
                let (d, st, sink, t) = delivered_cloud_fixture(kind).await;
                std::fs::write(d.path().join("comparison"), "ahead").unwrap();
                std::fs::write(d.path().join("race"), mode).unwrap();
                std::fs::write(d.path().join("head"), &head).unwrap();
                let review = st.store.add_item(&t.id, "review", "Reviewer", "ok", Some(&json!({"passed":true,"commit":head,"expected_sha":head,"branch":t.branch})), Some("passed"), None).unwrap();
                let result = open_pr(&st, &sink, &t.id, "test", false).await;
                assert_eq!(d.path().join("created").exists(), mode != "before");
                let saved = st.store.thread(&t.id).unwrap();
                // "ready": the PR stopped being the draft this create made before Council verified it.
                if mode == "stable" {
                    assert_eq!(result.unwrap(), "https://github.com/org/demo/pull/7");
                    assert!(saved.pr_url.is_some());
                } else {
                    assert!(result.is_err(), "accepted a {mode} race on {kind:?}");
                    assert!(saved.pr_url.is_none());
                    assert_eq!(st.store.item(&review.id).unwrap().status.as_deref(), Some("stale"));
                    // Even restoring the old SHA must not revive a revoked verdict.
                    std::fs::write(d.path().join("head"), &head).unwrap();
                    assert!(review_gate(&st, &t).await.is_err());
                }
            }
        }
    }

    #[tokio::test]
    async fn failed_launcher_retains_only_a_manual_recovery_link() {
        let (d, st, sink, proj) = web_fixture();
        std::fs::write(d.path().join("fail-after-receipt"), "").unwrap();
        let mut req = new(&proj, &st, BackendKind::Claude, "failure");
        req.cloud = true;
        assert!(start_thread(st.clone(), sink.clone(), req).await.is_err());
        let t = st.store.threads(Some(&proj.id)).unwrap().remove(0);
        assert_eq!(t.status, "failed");
        assert!(t.session_id.is_none());
        let launches = std::fs::read_to_string(d.path().join("launches")).unwrap();
        assert!(st.store.items(&t.id, None).unwrap().iter().any(|i| i.text.contains(launches.trim())));
        assert!(resume(st.clone(), sink, &t.id, None).await.is_err());
        assert_eq!(std::fs::read_to_string(d.path().join("launches")).unwrap(), launches);
    }

    #[tokio::test]
    async fn cloud_launch_blocks_removal_and_recovers_receipts() {
        let (d, st, sink, proj) = web_fixture();
        std::fs::write(d.path().join("pause"), "").unwrap();
        let mut req = new(&proj, &st, BackendKind::Claude, "pause");
        req.cloud = true;
        let launch = start_thread(st.clone(), sink.clone(), req);
        let while_starting = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !d.path().join("entered").exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            let t = st.store.threads(Some(&proj.id)).unwrap().remove(0);
            assert!(mark_done(&st, &sink, &t.id).await.is_err());
            assert!(remove_thread(&st, &t.id, false, false).await.is_err());
            assert!(delete_project(&st, &proj.id).await.is_err());
            assert!(st.store.finish_cloud_launch(&t.id, Some("session_not_saved"), None).is_err());
            std::fs::write(d.path().join("release"), "").unwrap();
            t.id
        };
        let (result, id) = tokio::join!(launch, while_starting);
        result.unwrap();
        let t = st.store.thread(&id).unwrap();
        assert_eq!(t.status, "cloud_pending");
        let receipt = claude_cloud::session(&t).unwrap();
        assert!(st.store.save_cloud_receipt(&id, "session_overwrite").is_err());
        // Simulate a crash after persisting the receipt but before the final status write.
        st.store.set_thread_status(&id, "starting", None).unwrap();
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
        let recovered = st.store.thread(&id).unwrap();
        assert_eq!(recovered.status, "cloud_pending");
        assert_eq!(claude_cloud::session(&recovered).unwrap(), receipt);
        mark_done(&st, &sink, &id).await.unwrap();
        assert!(st.store.finish_cloud_launch(&id, Some(receipt), None).is_err());
        assert_eq!(st.store.thread(&id).unwrap().status, "done");
        assert_eq!(std::fs::read_to_string(d.path().join("launches")).unwrap().lines().count(), 1);
    }

    #[tokio::test]
    async fn claude_cloud_prompt_after_link_requires_owner_setup_at_same_path() {
        let (d, st, sink, proj) = web_fixture();
        let launch = |title| {
            let mut req = new(&proj, &st, BackendKind::Claude, title);
            req.cloud = true;
            start_thread(st.clone(), sink.clone(), req)
        };
        let prompt = d.path().join("trust-prompt");
        std::fs::write(&prompt, "").unwrap();
        let err = launch("unconfirmed").await.unwrap_err().to_string();
        let path = std::fs::read_to_string(d.path().join("launch-paths")).unwrap();
        assert!(err.contains("prompt") && err.contains(path.trim()), "{err}");
        assert!(std::fs::read_dir(path.trim()).unwrap().next().is_none());
        let t = st.store.threads(Some(&proj.id)).unwrap().remove(0);
        assert!(t.session_id.is_none());
        assert_eq!(t.status, "failed");
        std::fs::remove_file(prompt).unwrap();
        launch("separate request").await.unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("launch-paths")).unwrap(), path.repeat(2));
    }

    #[tokio::test]
    async fn combined_cloud_policy_refusal_before_cli() {
        let (d,st,sink,p)=web_fixture();
        let mut n=new(&p,&st,BackendKind::Claude,"policy");
        n.cloud=true;
        let input=json!({"scope":"project","project_id":p.id,"account_id":n.account_id,"provider":"claude","cloud":true});
        let preview=||crate::orchestration::ipc::preview_state(&st,input.clone()).unwrap();
        assert_eq!(preview()["status"],"unverified");
        for policy in [json!({"effort":"high"}),json!({"pinned":true,"model":"fixture"}),json!({"denied":["fixture"]})] {
            let mut v=input.clone();
            v["policy"]=policy;
            crate::orchestration::ipc::set_state(&st,v).unwrap();
            assert_eq!(preview()["status"],"blocked");
            assert!(prepare_thread(&st,&n,json!({})).is_err());
        }
        crate::orchestration::ipc::set_state(&st,json!({"scope":"project","project_id":p.id,"policy":{},"provider":"claude"})).unwrap();
        assert_eq!(preview()["status"],"unverified");
        assert!(prepare_thread(&st,&n,json!({"effort":"high"})).is_err());
        n.model=Some("fixture".into());
        assert!(start_thread(st,sink,n).await.is_err());
        assert!(!d.path().join("launches").exists());
    }

    #[tokio::test]
    async fn claude_web_unconfirmed_followup_is_not_replayed() {
        let (d, st, sink, proj) = web_fixture();
        let mut req = new(&proj, &st, BackendKind::Claude, "lost receipt");
        req.cloud = true;
        let t = start_thread(st.clone(), sink.clone(), req).await.unwrap();
        let token = uuid::Uuid::new_v4().to_string();
        let send = || send_with(st.clone(), sink.clone(), &t.id, "check", "User", &[],
            t.account_id.as_deref(), Some(&token));
        std::fs::write(d.path().join("lose-followup"), "").unwrap();
        assert!(send().await.unwrap_err().is::<crate::outgoing::UnconfirmedCloudSend>());
        assert!(send().await.unwrap_err().to_string().contains("uncertain"));
        assert_eq!(std::fs::read_to_string(d.path().join("attempts")).unwrap().lines().count(), 1);
    }

    #[tokio::test]
    async fn claude_cloud_restart_and_delivery() {
        let (d, st, sink, proj) = web_fixture();
        let launch = |title| {
            let mut req = new(&proj, &st, BackendKind::Claude, title);
            req.cloud = true;
            start_thread(st.clone(), sink.clone(), req)
        };
        let mut disallowed = new(&proj, &st, BackendKind::Claude, "review");
        disallowed.cloud = true;
        disallowed.profile = "read_only".into();
        assert!(start_thread(st.clone(), sink.clone(), disallowed).await.is_err());
        assert!(!d.path().join("launches").exists());
        let (one, two) = tokio::join!(launch("one"), launch("two"));
        let (one, mut two) = (one.unwrap(), two.unwrap());
        // One cloud launch at a time: the second waits in the queue and follows by itself.
        assert_eq!(two.status, "queued");
        for _ in 0..200 {
            two = st.store.thread(&two.id).unwrap();
            if two.status == "cloud_pending" { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(two.status, "cloud_pending", "{:?}", two.error);
        assert_ne!(one.session_id, two.session_id);
        let before = st.store.items(&one.id, None).unwrap().len();
        let (image, _) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        let token = uuid::Uuid::new_v4().to_string();
        let result = send_with(st.clone(), sink.clone(), &one.id, "caption", "User",
            &[image], one.account_id.as_deref(), Some(&token)).await;
        assert!(result.unwrap_err().to_string().contains("cannot receive images"));
        assert_eq!(st.store.items(&one.id, None).unwrap().len(), before);
        assert!(!st.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM send_routes WHERE id=?1)",
            [format!("send-{token}")], |r| r.get::<_, bool>(0)).unwrap());
        send(st.clone(), sink.clone(), &one.id, "more", "Coordinator").await.unwrap();
        assert_eq!(one.status, "cloud_pending");
        assert!(worker_spec(&st, &one).await.is_err());
        assert!(stop(&st, &one.id).await.is_err());
        assert!(current_head(&st, &one).await.is_err());
        st.store.set_thread_status(&one.id, "starting", None).unwrap();
        st.store.mark_threads_interrupted().unwrap();
        resume(st.clone(), sink.clone(), &one.id, None).await.unwrap();
        st.store.set_thread_session(&two.id, None).unwrap();
        assert!(resume(st.clone(), sink.clone(), &two.id, None).await.is_err());
        assert!(send(st.clone(), sink, &two.id, "oops", "Coordinator").await.is_err());
        assert_eq!(std::fs::read_to_string(d.path().join("launches")).unwrap().lines().count(), 2);
        let grant = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: proj.id.clone(), thread_id: "fake".into() };
        let args = json!({"title":"third", "task":"cloud task", "cloud":true, "account":"Claude", "backend":"claude"});
        let spawned = crate::mcp::tools::call(&st, &grant, "spawn_worker", &args).await.unwrap();
        let result: serde_json::Value = serde_json::from_str(&spawned).unwrap();
        assert_eq!(result["cloud"], true);
        assert_eq!(result["status"], "cloud_pending");
        let head = "a".repeat(40);
        std::fs::write(d.path().join("head"), &head).unwrap();
        std::fs::write(d.path().join("comparison"), "diverged").unwrap();
        assert!(current_head(&st, &one).await.is_err());
        std::fs::write(d.path().join("comparison"), "ahead").unwrap();
        assert_eq!(current_head(&st, &one).await.unwrap(), head);
        assert!(review_gate(&st, &one).await.is_err());
        st.store.add_item(&one.id, "review", "Reviewer", "ok", Some(&json!({"passed":true,"commit":head,"expected_sha":head,"branch":one.branch})), Some("passed"), None).unwrap();
        review_gate(&st, &one).await.unwrap();
        std::fs::write(d.path().join("head"), "b".repeat(40)).unwrap();
        assert!(review_gate(&st, &one).await.is_err());
    }

    #[test]
    fn default_device_without_this_projects_repo_runs_here() {
        use crate::devices::DeviceConfig;
        let laptop = |repos: &[&str]| DeviceConfig {
            name: "laptop".into(), host: "laptop".into(), council: String::new(),
            repos: repos.iter().map(|p| (p.to_string(), "~/repo".to_string())).collect(),
        };
        // The default device has this project's repo: it runs there.
        assert_eq!(local_device(None, "laptop", &[laptop(&["p"])], "p", true), (Some("laptop".into()), None));
        // It has another project's repo only (Justin's Council project on a Hearthwood laptop): here.
        let (dev, why) = local_device(None, "laptop", &[laptop(&["other"])], "p", true);
        assert_eq!(dev, None);
        assert!(why.unwrap().contains("laptop has no repo folder for this project"));
        // A default that no longer exists also runs here.
        assert_eq!(local_device(None, "laptop", &[], "p", true).0, None);
        // Without a repo on this computer there's nowhere better: keep the device and its clear error.
        assert_eq!(local_device(None, "laptop", &[laptop(&["other"])], "p", false), (Some("laptop".into()), None));
        // An explicit choice is never changed; Some("") is this computer.
        assert_eq!(local_device(Some("laptop"), "", &[laptop(&["other"])], "p", true), (Some("laptop".into()), None));
        assert_eq!(local_device(Some(""), "laptop", &[laptop(&["p"])], "p", true), (None, None));
        assert_eq!(local_device(None, "", &[], "p", true), (None, None));
    }

    #[tokio::test]
    async fn default_device_without_the_repo_starts_the_worker_here() {
        let (_t, st, sink, _ev, proj) = setup(true);
        {
            let mut s = st.settings.write().unwrap();
            s.default_device = "laptop".into();
            s.devices = vec![crate::devices::DeviceConfig {
                name: "laptop".into(), host: "laptop".into(), council: String::new(),
                repos: [("another-project".to_string(), "~/elsewhere".to_string())].into(),
            }];
        }
        let th = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Claude, "Fix login")).await.unwrap();
        let wt = PathBuf::from(th.worktree_path.clone().unwrap());
        assert!(crate::devices::split(th.worktree_path.as_deref().unwrap()).is_none(), "not on the laptop");
        assert!(wt.join("a.txt").exists(), "a real worktree on this computer");
        assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.text.contains("Runs on this computer instead of laptop")));
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        stop(&st, &th.id).await.ok();
    }

    #[tokio::test]
    async fn graphical_work_keeps_its_device_even_without_the_repo() {
        let (_t, st, sink, _ev, proj) = setup(true);
        {
            let mut s = st.settings.write().unwrap();
            s.visual_device = "laptop".into();
            s.devices = vec![crate::devices::DeviceConfig {
                name: "laptop".into(), host: "laptop".into(), council: String::new(),
                repos: [("another-project".to_string(), "~/elsewhere".to_string())].into(),
            }];
        }
        crate::devices::add(st.settings().devices[0].clone());
        let mut n = new(&proj, &st, BackendKind::Claude, "Hero sprite");
        n.visual = true;
        let e = start_thread(st.clone(), sink.clone(), n).await.unwrap_err();
        assert!(format!("{e:#}").contains("Set this project's repo folder on laptop first"), "{e:#}");
    }

    #[tokio::test]
    async fn claude_worker_in_its_own_worktree_with_approvals() {
        let (_t, st, sink, ev, proj) = setup(true);
        let th = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Claude, "Fix login")).await.unwrap();
        assert_eq!(th.branch.as_deref(), Some("claude/dm-t1-fix-login"));
        let wt = PathBuf::from(th.worktree_path.clone().unwrap());
        assert!(wt.join("a.txt").exists(), "a real worktree");
        assert_eq!(git::current_branch(&wt).unwrap(), "claude/dm-t1-fix-login");

        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let appr = open_approval(&st, &th.id);
        assert_eq!(appr.text, "Create x");
        assert!(st.store.thread(&th.id).unwrap().plan.is_some(), "TodoWrite became the checklist");
        answer(&st, &th.id, &appr.id, true, true).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        assert_eq!(st.store.thread(&th.id).unwrap().extra_allow, ["Bash(touch x)"], "remembered for this thread");
        let items = st.store.items(&th.id, None).unwrap();
        assert!(items.iter().any(|i| i.kind == "assistant" && i.text == "Finished: allowed."));
        assert_eq!(st.store.item(&appr.id).unwrap().status.as_deref(), Some("approved_for_thread"));
        assert!(answer(&st, &th.id, &appr.id, true, false).await.is_err(), "can't answer twice");

        // Talk to it: second turn, deny this time.
        send(st.clone(), sink.clone(), &th.id, "Again please", "User").await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let a2 = open_approval(&st, &th.id);
        answer(&st, &th.id, &a2.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Finished: denied."));

        // Stop, then resume continues the same session.
        stop(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["stopped"]).await;
        assert_eq!(st.store.thread(&th.id).unwrap().session_id.as_deref(), Some("sess-fake"));
        let spec = worker_spec(&st, &st.store.thread(&th.id).unwrap()).await.unwrap();
        assert_eq!(spec.resume.as_deref(), Some("sess-fake"));
        resume(st.clone(), sink.clone(), &th.id, Some("Continue".into())).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;

        // Usage limit is its own status and marks the account.
        let a3 = open_approval(&st, &th.id);
        answer(&st, &th.id, &a3.id, true, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        send(st.clone(), sink.clone(), &th.id, "limit-me", "User").await.unwrap();
        wait_status(&st, &th.id, &["usage_limit"]).await;
        assert!(crate::chats::limits(&st).iter().any(|l| l.limited));

        assert!(ev.lock().unwrap().iter().any(|(n, v)| n == "thread-event" && v["kind"] == "status"));
        assert!(st.store.event_count(&th.id) > 5, "raw lines kept");

        // Remove: the dirty worktree is kept unless forced; the branch always stays.
        std::fs::write(wt.join("new.txt"), "x").unwrap();
        assert!(remove_thread(&st, &th.id, true, false).await.is_err());
        remove_thread(&st, &th.id, true, true).await.unwrap();
        assert!(!wt.exists());
        let repo = PathBuf::from(proj.repo_path.unwrap());
        assert!(git::git(&repo, &["rev-parse", "--verify", "refs/heads/claude/dm-t1-fix-login"]).is_ok());
    }

    #[tokio::test]
    async fn codex_worker_steer_interrupt_resume_and_isolation() {
        let (_t, st, sink, _ev, proj) = setup(true);
        let th = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Codex, "Write docs")).await.unwrap();
        assert_eq!(th.branch.as_deref(), Some("codex/dm-t1-write-docs"));
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        // The disabled feature removes the plugin; the ordinary server stays off.
        let spec = worker_spec(&st, &st.store.thread(&th.id).unwrap()).await.unwrap();
        assert_eq!(spec.disable_features, ["apps"], "connectors off; shell stays on");
        assert_eq!(spec.disable_mcp, ["rea"], "not in the shared list, so off");
        let items = st.store.items(&th.id, None).unwrap();
        assert!(items.iter().any(|i| i.kind == "tool" && i.text == "echo hi" && i.status.as_deref() == Some("ok")));
        let a = open_approval(&st, &th.id);
        answer(&st, &th.id, &a.id, true, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.kind == "assistant" && i.text.contains("approval accept")));
        assert_eq!(st.store.thread(&th.id).unwrap().session_id.as_deref(), Some("thread-fake-1"));
        assert!(st.store.thread(&th.id).unwrap().plan.is_some());

        // Mid-turn messages steer the running turn.
        send(st.clone(), sink.clone(), &th.id, "steer-me please", "User").await.unwrap();
        wait_status(&st, &th.id, &["working"]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (image, _) = crate::visuals::add_chat_image(&st, b"GIF89a1").unwrap();
        send_with(st.clone(), sink.clone(), &th.id, "use tabs", "User", std::slice::from_ref(&image), th.account_id.as_deref(), None).await.unwrap();
        let items = st.store.items(&th.id, None).unwrap();
        let saved = items.iter().find(|i| i.text == "use tabs").unwrap();
        assert_eq!(saved.data.as_ref().unwrap()["images"][0], image);
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Got your steer: use tabs"));
        let a = open_approval(&st, &th.id);
        answer(&st, &th.id, &a.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;

        // Interrupt ends the turn without failing the worker.
        send(st.clone(), sink.clone(), &th.id, "steer-me again", "User").await.unwrap();
        wait_status(&st, &th.id, &["working"]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        interrupt(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;

        // Stop and resume in a new process: thread/resume with the saved id.
        stop(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["stopped"]).await;
        resume(st.clone(), sink.clone(), &th.id, Some("More".into())).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        stop(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["stopped"]).await;
    }

    #[tokio::test]
    async fn switch_hands_over_and_no_repo_uses_scratch() {
        let (_t, st, sink, _ev, proj) = setup(false);
        let th = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Claude, "Plan")).await.unwrap();
        assert!(th.branch.is_none());
        assert!(th.worktree_path.as_deref().unwrap().contains("/scratch/"));
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        assert!(changes(&st, &th.id).is_err(), "no Changes tab without a repo");
        let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        switch(st.clone(), sink.clone(), &th.id, &codex.id, None).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let t2 = st.store.thread(&th.id).unwrap();
        assert_eq!(t2.backend, "codex");
        assert_eq!(t2.session_id.as_deref(), Some("thread-fake-1"));
        mark_done(&st, &sink, &th.id).await.unwrap();
        assert_eq!(st.store.thread(&th.id).unwrap().status, "done");
        assert!(send(st.clone(), sink.clone(), &th.id, "hi", "User").await.is_err());
        remove_thread(&st, &th.id, false, false).await.unwrap();
        delete_project(&st, &proj.id).await.unwrap();
    }

    #[tokio::test]
    async fn worker_tools_follow_settings_and_project() {
        use crate::settings::McpServer;
        let (_t, st, sink, _ev, proj) = setup(true);
        {
            let mut s = st.settings.write().unwrap();
            s.mcp_servers = vec![
                McpServer { name: "rea".into(), command: Some("/bin/rea".into()), args: vec!["mcp".into()], env: Default::default(), url: None, enabled: true },
                McpServer { name: "blender".into(), command: Some("/bin/uv".into()), args: vec![], env: Default::default(), url: None, enabled: true },
                McpServer { name: "gaea".into(), command: Some("/bin/node".into()), args: vec![], env: Default::default(), url: None, enabled: false },
            ];
        }
        let th = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Claude, "Tools")).await.unwrap();
        let spec = worker_spec(&st, &st.store.thread(&th.id).unwrap()).await.unwrap();
        assert_eq!(spec.mcp_servers.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["rea", "blender"], "disabled in Settings = off");
        assert!(!spec.account_connectors);
        // The project switches blender off and turns connectors on.
        let mut input = ProjectInput { name: proj.name.clone(), short: proj.short.clone(), instructions: String::new(), repo_path: proj.repo_path.clone(), base_branch: proj.base_branch.clone(), github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None };
        input.worker_tools.mcp_off = vec!["blender".into()];
        input.worker_tools.account_connectors = true;
        update_project(&st, &proj.id, input).unwrap();
        let spec = worker_spec(&st, &st.store.thread(&th.id).unwrap()).await.unwrap();
        assert_eq!(spec.mcp_servers.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["rea"]);
        assert!(spec.account_connectors);
        // Codex: rea exists in Codex's own config, so it is kept (not switched off, not added again).
        let cx = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Codex, "Tools cx")).await.unwrap();
        let spec = worker_spec(&st, &st.store.thread(&cx.id).unwrap()).await.unwrap();
        assert_eq!(spec.disable_mcp, ["refuse_me"]);
        assert!(spec.mcp_servers.is_empty());
        assert!(spec.disable_features.is_empty(), "connectors on: apps not disabled");
        stop(&st, &th.id).await.ok();
        stop(&st, &cx.id).await.ok();
    }

    #[tokio::test]
    async fn validation() {
        let (_t, st, sink, _ev, proj) = setup(true);
        let mut n = new(&proj, &st, BackendKind::Claude, "x");
        n.profile = "root".into();
        assert!(start_thread(st.clone(), sink.clone(), n).await.is_err());
        let mut n = new(&proj, &st, BackendKind::Claude, "x");
        n.model = Some("bad model; rm".into());
        assert!(start_thread(st.clone(), sink.clone(), n).await.is_err());
        let mut bad = ProjectInput { name: "x".into(), short: "x".into(), instructions: String::new(), repo_path: Some("/definitely/not/here".into()), base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None };
        assert!(create_project(&st, bad.clone()).is_err());
        bad.repo_path = proj.repo_path.clone();
        bad.base_branch = Some("no-such-branch".into());
        assert!(create_project(&st, bad).is_err());
        assert!(answer(&st, "nope", "nope", true, false).await.is_err());
        assert!(stop(&st, "nope").await.is_err());
        let b = brief(&proj, &st.store.create_thread(&proj.id, "t", "task", "claude", "a", None, "edit_and_push", "user").unwrap(), PermissionProfile::EditAndPush, "");
        assert!(b.contains("Never merge") && b.contains("Be brief."));
    }
}

/// Real CLIs, real accounts, a throwaway repo. `cargo test real_workers -- --ignored --nocapture`
#[cfg(test)]
mod real {
    use super::*;
    use crate::paths::Paths;
    use crate::settings::Settings;
    use crate::store::Store;
    use std::time::Duration;

    #[tokio::test]
    #[ignore]
    /// Real: a Codex cloud worker on Indenex-Studio/Hearthwood pushes a throwaway branch.
    /// `cargo test real_cloud -- --ignored --nocapture`
    async fn real_cloud() {
        let cache = dirs::cache_dir().unwrap();
        let t = tempfile::tempdir_in(&cache).unwrap();
        let mut p = Paths::under(t.path());
        p.home = dirs::home_dir().unwrap();
        p.ensure().unwrap();
        let mut set = Settings::default();
        set.github_enabled = true;
        let st = Arc::new(AppState::new(p.clone(), Store::in_memory().unwrap(), set));
        st.store.seed_accounts(&p.home).unwrap();
        let mut tools = crate::store::WorkerTools::default();
        tools.cloud_default = true;
        let proj = create_project(&st, ProjectInput { name: "Cloud".into(), short: "cl".into(), instructions: "Throwaway test of Council's cloud workers. Keep it tiny.".into(), repo_path: None, base_branch: Some("main".into()), github_repo: Some("Indenex-Studio/Hearthwood".into()), coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: tools, coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap();
        let sink: Sink = Arc::new(|_, _| {});
        let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let th = start_thread(st.clone(), sink.clone(), NewThread { project_id: proj.id.clone(), title: "Cloud test file".into(), task: "Create a file named council-cloud-test-2.txt at the repo root containing the single line: hello from a Council cloud worker. Commit it, push the branch, and finish.".into(), account_id: codex.id.clone(), profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: true, device: None, start_from: None }).await.unwrap();
        println!("thread {} branch {:?} cloud {}", th.number, th.branch, th.cloud);
        let started = std::time::Instant::now();
        let mut seen = 0;
        for _ in 0..1800 {
            let items = st.store.items(&th.id, None).unwrap();
            for i in &items[seen..] {
                println!("  [{:>4}s {}{}] {}", started.elapsed().as_secs(), i.kind, i.status.clone().map(|s| format!(":{s}")).unwrap_or_default(), i.text.replace('\n', " ").chars().take(160).collect::<String>());
            }
            seen = items.len();
            if items.iter().any(|i| i.text.contains("is on GitHub at")) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let t2 = st.store.thread(&th.id).unwrap();
        println!("status {} session {:?} after {:?}", t2.status, t2.session_id, started.elapsed());
        let head = current_head(&st, &t2).await;
        println!("remote head {head:?}");
        stop(&st, &th.id).await.ok();
        assert!(head.is_ok());
    }

    #[tokio::test]
    #[ignore]
    /// Real: Allowed websites. Claude WebFetch and Codex curl reach example.com without asking; github.com
    /// asks (denied here). Codex still commits in its worktree under the permission profile.
    /// `cargo test real_web -- --ignored --nocapture`
    async fn real_web() {
        let cache = dirs::cache_dir().unwrap();
        let t = tempfile::tempdir_in(&cache).unwrap();
        let mut p = Paths::under(t.path());
        p.home = dirs::home_dir().unwrap();
        p.ensure().unwrap();
        let mut set = Settings::default();
        set.allowed_sites = vec!["example.com".into()];
        let st = Arc::new(AppState::new(p.clone(), Store::in_memory().unwrap(), set));
        st.store.seed_accounts(&p.home).unwrap();
        let repo = t.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"]] {
            git::git(&repo, a).unwrap();
        }
        std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
        git::git(&repo, &["add", "."]).unwrap();
        git::git(&repo, &["commit", "-qm", "init"]).unwrap();
        let proj = create_project(&st, ProjectInput { name: "Web".into(), short: "wb".into(), instructions: "Keep replies short.".into(), repo_path: Some(repo.to_string_lossy().into()), base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap();
        let sink: Sink = Arc::new(|_, _| {});
        let accounts = st.store.accounts().unwrap();
        let claude = accounts.iter().find(|a| a.kind == BackendKind::Claude && a.folder.is_some()).expect("~/.claude-new account");
        let codex = accounts.iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let tasks = [
            (claude, "Use the WebFetch tool to fetch https://example.com and tell me the page's heading. Then use WebFetch on https://github.com and tell me its title, or say it was refused. Don't use any other way to reach the web. Reply in two short lines."),
            (codex, "Run exactly `curl -sS -m 15 -o /dev/null -w '%{http_code}' https://example.com` and then exactly `curl -sS -m 15 -o /dev/null -w '%{http_code}' https://github.com` as two separate commands. Then create hello.txt containing hi and commit it with message 'add hello'. Reply with both HTTP codes (or errors) and whether the commit worked."),
        ];
        let mut ids = vec![];
        for (a, task) in tasks {
            let th = start_thread(st.clone(), sink.clone(), NewThread { project_id: proj.id.clone(), title: format!("Web {}", a.kind.as_str()), task: task.into(), account_id: a.id.clone(), profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: None, start_from: None }).await.unwrap();
            ids.push(th.id);
        }
        for _ in 0..1200 {
            for id in &ids {
                for i in st.store.items(id, None).unwrap() {
                    if i.kind == "approval" && i.status.as_deref() == Some("open") {
                        let d = i.data.as_ref().map(|d| d.to_string()).unwrap_or_default();
                        let allow = !d.contains("github.com");
                        println!("APPROVAL [{}] {} | {} -> {}", st.store.thread(id).unwrap().backend, i.text, d.chars().take(300).collect::<String>(), if allow { "allow" } else { "deny" });
                        let _ = answer(&st, id, &i.id, allow, false).await;
                    }
                }
            }
            if ids.iter().all(|id| ["idle", "failed", "usage_limit", "stopped"].contains(&st.store.thread(id).unwrap().status.as_str())) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        for id in &ids {
            let th = st.store.thread(id).unwrap();
            println!("\n== {} -> {} ({:?})", th.backend, th.status, th.error);
            for i in st.store.items(id, None).unwrap() {
                let out = i.data.as_ref().and_then(|d| d["output"].as_str().map(|o| o.chars().take(160).collect::<String>())).unwrap_or_default();
                println!("  [{}{}] {} {}", i.kind, i.status.map(|s| format!(":{s}")).unwrap_or_default(), i.text.replace('\n', " ").chars().take(160).collect::<String>(), out.replace('\n', " "));
            }
            if let Some(wt) = th.worktree_path {
                println!("  log: {}", git::git(&PathBuf::from(wt), &["log", "--oneline", "-3"]).unwrap().replace('\n', " | "));
            }
            stop(&st, id).await.ok();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn real_workers() {
        // Not under /tmp: Codex workers may not write there, and real repos live in $HOME.
        let cache = dirs::cache_dir().unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let t = tempfile::tempdir_in(&cache).unwrap();
        let mut p = Paths::under(t.path());
        p.home = dirs::home_dir().unwrap();
        p.ensure().unwrap();
        let st = Arc::new(AppState::new(p.clone(), Store::in_memory().unwrap(), Settings::default()));
        st.store.seed_accounts(&p.home).unwrap();
        let repo = t.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"]] {
            git::git(&repo, a).unwrap();
        }
        std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
        git::git(&repo, &["add", "."]).unwrap();
        git::git(&repo, &["commit", "-qm", "init"]).unwrap();
        let proj = create_project(&st, ProjectInput { name: "Real".into(), short: "rl".into(), instructions: "Keep replies short.".into(), repo_path: Some(repo.to_string_lossy().into()), base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap();
        let sink: Sink = Arc::new(|_, _| {});
        let accounts = st.store.accounts().unwrap();
        let claude = accounts.iter().find(|a| a.kind == BackendKind::Claude && a.folder.is_some()).expect("~/.claude-new account");
        let codex = accounts.iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let task = "Create hello.txt containing the word hi, then commit it with the message 'add hello'. Then run exactly `touch /tmp/council-real-probe`. Then reply with one line saying what worked.";
        let mut ids = vec![];
        for a in [claude, codex] {
            let th = start_thread(st.clone(), sink.clone(), NewThread { project_id: proj.id.clone(), title: format!("Hello {}", a.kind.as_str()), task: task.into(), account_id: a.id.clone(), profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: None, start_from: None }).await.unwrap();
            ids.push(th.id);
        }
        // Deny anything that asks; wait for both to finish their turn.
        for _ in 0..1200 {
            for id in &ids {
                for i in st.store.items(id, None).unwrap() {
                    if i.kind == "approval" && i.status.as_deref() == Some("open") {
                        // Allow work inside the worktree; deny anything touching /tmp.
                        let allow = !i.data.as_ref().map(|d| d.to_string()).unwrap_or_default().contains("council-real-probe");
                        println!("APPROVAL [{}] {} | {} -> {}", st.store.thread(id).unwrap().backend, i.text, i.data.as_ref().map(|d| d["input"]["command"].to_string()).unwrap_or_default(), if allow { "allow" } else { "deny" });
                        let _ = answer(&st, id, &i.id, allow, false).await;
                    }
                }
            }
            let done = ids.iter().all(|id| ["idle", "failed", "usage_limit", "stopped"].contains(&st.store.thread(id).unwrap().status.as_str()));
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(!std::path::Path::new("/tmp/council-real-probe").exists(), "outside write must not happen without approval");
        for id in &ids {
            let th = st.store.thread(id).unwrap();
            println!("\n== {} on {} -> {} ({:?})", th.backend, th.branch.clone().unwrap(), th.status, th.error);
            for i in st.store.items(id, None).unwrap() {
                println!("  [{}{}] {}", i.kind, i.status.map(|s| format!(":{s}")).unwrap_or_default(), i.text.replace('\n', " ").chars().take(140).collect::<String>());
            }
            let wt = PathBuf::from(th.worktree_path.unwrap());
            println!("  log: {}", git::git(&wt, &["log", "--oneline", "-3"]).unwrap().replace('\n', " | "));
            let ch = changes(&st, id).unwrap();
            println!("  changes: {:?}", ch.iter().map(|c| format!("{} {}", c.status, c.path)).collect::<Vec<_>>());
            assert_eq!(th.status, "idle");
            assert!(wt.join("hello.txt").exists());
            stop(&st, id).await.ok();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Lets a test act in the window between a new worker's capacity check and its registration.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::Mutex;
    type Hook = Box<dyn FnOnce() + Send>;
    static ADMITTED: Mutex<Vec<(String, Hook)>> = Mutex::new(Vec::new());

    /// Run `f` once, after the next worker in `project` passes its capacity check (on spawn or
    /// when the queue picks it).
    pub fn on_admitted(project: &str, f: impl FnOnce() + Send + 'static) {
        ADMITTED.lock().unwrap().push((project.to_owned(), Box::new(f)));
    }

    pub(crate) fn admitted(t: &crate::store::Thread) {
        let hook = {
            let mut hooks = ADMITTED.lock().unwrap();
            hooks.iter().position(|(p, _)| p == &t.project_id).map(|i| hooks.remove(i).1)
        };
        if let Some(f) = hook {
            f();
        }
    }
}
