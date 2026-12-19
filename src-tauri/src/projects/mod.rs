//! Projects, and threads with one worker each (started by hand in milestone 5; by the coordinator in 6).

pub mod cloud;
pub mod coordinator;
pub mod files;
pub mod git;
pub mod heartbeat;
pub mod routine;
pub mod status;
pub mod worker;

use crate::backends::{codex, Account, BackendKind, InputMode, LaunchSpec, PermissionProfile, Role};
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{Item, Project, ProjectInput, Thread};
use anyhow::{bail, Context, Result};
use council_permissions::publication::{Approval, Decision};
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
}

/// Report a status change to the supervisor (coordinator notes, the queue, notifications).
pub fn status_changed(st: &AppState, thread_id: &str, old: &str, new: &str) {
    if old == new {
        return;
    }
    notify_status(st, thread_id, old, new, true)
}

// A policy pause may interrupt a write. Keep even the worker's scratch data for recovery.
fn notify_status(st: &AppState, thread_id: &str, old: &str, new: &str, cleanup: bool) {
    if cleanup && matches!(new, "idle" | "done" | "stopped") {
        clean_worker_tmp(st, thread_id);
    }
    if let Some(tx) = st.status_tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let _ = tx.send(StatusChange { thread_id: thread_id.into(), old: old.into(), new: new.into() });
    }
}

/// After a restart: when the user asked for it (Settings → Workers), resume the workers Council cut
/// off, and tell their coordinators.
pub async fn resume_interrupted(st: &Arc<AppState>) {
    let ids = std::mem::take(&mut *st.interrupted.lock().unwrap_or_else(|p| p.into_inner()));
    if !st.settings().resume_after_restart {
        return;
    }
    let sink = st.sink();
    for id in ids {
        let Ok(t) = st.store.thread(&id) else { continue };
        if t.kind != "worker" {
            continue;
        }
        let msg = (!t.cloud).then(|| "Council restarted while you were working. Continue where you left off; check `git status` first.".to_string());
        let what = match resume(st.clone(), sink.clone(), &id, msg).await {
            Ok(()) => "was resumed after Council restarted.".to_string(),
            Err(e) => format!("couldn't be resumed after Council restarted: {e:#}"),
        };
        coordinator::note(st, &sink, &t.project_id, format!("[Council] Thread {} \"{}\" {what}", t.number, t.title)).await;
    }
}

/// Start the supervisor task. Call once (app start, or in tests).
pub fn start_supervisor(st: Arc<AppState>) {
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
    let old = st.store.project(id)?;
    if old.worker_tools != p.worker_tools || old.repo_path != p.repo_path || old.github_repo != p.github_repo ||
        old.board != p.board || old.base_branch != p.base_branch || old.instructions != p.instructions ||
        old.coordinator_rules != p.coordinator_rules || old.coordinator_prompt != p.coordinator_prompt ||
        old.coordinator_account_id != p.coordinator_account_id || old.reviewer_account_id != p.reviewer_account_id {
        routine::invalidate(st, Some(id))?;
    }
    st.store.update_project(id, &p)
}

/// Delete a project's record and its Council folder (files, scratch folders, artifacts). Refuses while
/// any worktree still exists, so no uncommitted work is ever thrown away here; the repo and branches
/// are never touched.
pub async fn delete_project(st: &AppState, id: &str) -> Result<()> {
    let threads = st.store.threads(Some(id))?;
    if threads.iter().any(|t| t.worktree_path.as_deref().map(|w| (crate::devices::split(w).is_some() || Path::new(w).exists()) && t.branch.is_some()).unwrap_or(false)) {
        bail!("Remove this project's threads first (their worktrees still exist)");
    }
    if st.workers.lock().await.keys().any(|k| threads.iter().any(|t| &t.id == k)) {
        bail!("Stop this project's workers first");
    }
    st.store.delete_project(id)?;
    let dir = st.paths.data.join("projects").join(id);
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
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

/// Everything a worker is told before its task, as Council would send it now.
pub fn effective_instructions(st: &AppState, thread: &Thread) -> Result<String> {
    let project = st.store.project(&thread.project_id)?;
    Ok(if thread.kind != "worker" {
        coordinator::prompt(st, &project, &thread.kind)
    } else if thread.cloud {
        cloud::brief(&project, thread, &house_rules(&st.settings(), thread))?
    } else {
        brief(&project, thread, profile_of(&thread.profile), &house_rules(&st.settings(), thread))
    })
}

fn brief(project: &Project, thread: &Thread, profile: PermissionProfile, rules: &str) -> String {
    let mut s = format!("You are a worker in Council, on the project \"{}\".\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    s.push_str("\nHow to work:\n");
    match (&thread.branch, &thread.base) {
        (Some(b), Some(base)) => s.push_str(&format!(
            "- Work only inside the current folder. It is your own git worktree on branch `{b}` (from `{base}`). Never touch other branches or worktrees.\n- Commit your work on this branch with clear messages as you finish each step.\n"
        )),
        _ => s.push_str("- Work only inside the current folder.\n"),
    }
    let scratch = thread.branch.is_none() && project.repo_path.is_none() && !thread.cloud;
    match profile {
        PermissionProfile::EditAndPush | PermissionProfile::EditInWorktree if scratch => {
            s.push_str("- This is a scratch workspace. Keep the work here and do not publish it.\n");
        }
        PermissionProfile::EditAndPush => {
            let who = if thread.backend == "codex" { "Built by Codex" } else { "Built by Claude" };
            s.push_str(&format!("- You may push this branch and open a pull request for it with `gh pr create`. The PR body's first line is \"{who}\"; add the label `lane: {}`", thread.backend));
            if let Some(n) = thread.issue {
                s.push_str(&format!(", and say `Part of #{n}` (or `Closes #{n}` if it fully resolves it)"));
            }
            s.push_str(". Never merge, and never add a `cleared` label.\n");
        }
        PermissionProfile::ReadOnly => s.push_str("- This is a read-only task: don't change files.\n- If you're reviewing another worker's branch: first capture its full SHA using `git rev-parse --verify <branch>^{commit}`. Inspect `git diff <base>...<sha>` and the files at that SHA, run read-only checks, then call Council's `record_review` tool with expected_sha set to that captured SHA, passed true/false and a short summary (for a fail, exactly what must change).\n"),
        PermissionProfile::EditInWorktree => s.push_str("- Don't run `git push` yourself. When committed, tell the coordinator it is ready for review. Only the coordinator can publish after review.\n"),
    }
    s.push_str("- Edit files with your file tools, and run shell commands one at a time (no `&&` chains or redirects): each command is checked against your allowed list, and anything else needs the user's approval.\n");
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    if thread.visual {
        s.push_str("- This is graphical work, and the user wants to see it as it goes. Use Council's `share_media` tool (an image, video or GLB/FBX model file's absolute path, a kind and a caption):\n  1. Concept first: before building anything, make concept art (in Tripo when the project uses it; follow the repository's asset docs), share it as kind \"concept\", then call `request_visual_signoff` and wait. Build only from an approved concept; if the user asks for changes, revise and ask again.\n  2. Progress: at each milestone, share a screenshot, render, short video or the model itself (GLB/FBX, with its animations) as kind \"progress\" with a caption saying what changed.\n");
        if scratch {
            s.push_str("  3. Share the finished look as kind \"final\". In this scratch workspace only concept images can receive sign-off.\n");
        } else {
            s.push_str("  3. Finish: share the final look as kind \"final\", get the code review, then call `request_visual_signoff` on the finished work. Your PR can only open after both.\n");
        }
    }
    s.push_str("- To read GitHub (pull requests, CI checks, Actions runs and their logs, releases, issues), use Council's github_* tools instead of `gh` or curl: they work without network access or approval.\n");
    s.push_str("- Scratch files go in $TMPDIR (your own temp folder; Council empties it when you finish), never straight into /tmp. If you create anything else outside your worktree, delete it before you finish.\n");
    s.push_str("- Follow the repository's own rules (COORDINATION.md, AGENTS.md or CLAUDE.md at its root) if it has them.\n");
    s.push_str("- Keep a short checklist of steps with your TODO/plan tool and keep it up to date.\n");
    s.push_str("- If you need a decision from the user, ask one short question and stop.\n");
    s.push_str("- When the task is done, finish with a short summary: what changed, how you checked it, and anything left to do.\n");
    s
}

/// Launch spec for a worker on its account, in its folder, with its permission profile.
pub async fn worker_spec(st: &AppState, thread: &Thread) -> Result<LaunchSpec> {
    if thread.cloud { bail!("Cloud workers cannot use a local launch spec"); }
    let project = st.store.project(&thread.project_id)?;
    let rebound;
    let thread = if matches!(thread.kind.as_str(), "coordinator" | "reviewer") {
        rebound = coordinator::bind_seat(st, &project, &st.store.thread(&thread.id)?)?;
        &rebound
    } else { thread };
    let policy_stamp = routine::stamp(st, thread)?;
    if routine::scoped(st, &thread.project_id) && routine::scope(thread).is_none() {
        bail!("Scoped sessions require a supported local workspace and permission profile");
    }
    let account: Account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    let s = st.settings();
    let program = crate::setup::find_cli(account.kind, &s, &st.paths.home)?;
    let cwd = PathBuf::from(thread.worktree_path.as_deref().context("worker has no folder")?);
    let remote = thread.worktree_path.as_deref().and_then(crate::devices::split).map(|(d, p)| (d.to_string(), p.to_string()));
    if remote.is_none() && !cwd.is_dir() {
        bail!("The worker's folder {} is gone", cwd.display());
    }
    let profile = profile_of(&thread.profile);
    let mut spec = LaunchSpec::chat_seat(program.clone(), account.clone(), cwd.clone());
    // A worker's scratch files go in its own temp folder inside its worktree (writable in its sandbox,
    // ignored by git), which Council deletes when the worker finishes. Not for remote workers yet.
    if thread.kind == "worker" && remote.is_none() {
        if let Ok(tmp) = worker_tmp(&cwd) {
            let t = tmp.to_string_lossy().into_owned();
            spec.env_extra = ["TMPDIR", "TMP", "TEMP"].iter().map(|k| (k.to_string(), t.clone())).collect();
        }
    }
    if let Some((dev, dir)) = remote {
        spec.remote = Some(crate::backends::RemoteTarget {
            device: crate::devices::get(&dev)?, cwd: dir, forwards: vec![],
        });
    }
    let seat = thread.kind != "worker";
    spec.role = if seat { Role::Coordinator } else { Role::Worker };
    spec.profile = if seat { PermissionProfile::ReadOnly } else { profile };
    spec.input = InputMode::Streaming;
    spec.scoped = routine::scoped(st, &thread.project_id);
    spec.policy_stamp = policy_stamp;
    spec.allowlist = s.command_allowlist.clone();
    spec.branch = thread.branch.clone();
    spec.extra_allow = thread.extra_allow.clone();
    spec.system_append = Some(if seat { coordinator::prompt(st, &project, &thread.kind) } else { brief(&project, thread, profile, &house_rules(&s, thread)) });
    let owner = match thread.kind.as_str() {
        "coordinator" => crate::mcp::Owner::Coordinator,
        "reviewer" => crate::mcp::Owner::Reviewer,
        _ => crate::mcp::Owner::Worker,
    };
    spec.repo_settings = project.worker_tools.repo_settings && !spec.scoped;
    spec.model = thread.model.clone().or(match account.kind {
        BackendKind::Claude => Some(s.claude_model.clone()),
        BackendKind::Codex => Some(s.codex_model.clone()),
    })
    .filter(|m| !m.is_empty());
    // Research: the coordinator and read-only workers (they change nothing, so reading the web is safe).
    spec.web_research = !spec.scoped && s.web_research && (thread.kind == "coordinator" || (!seat && profile == PermissionProfile::ReadOnly));
    if spec.web_research && !seat {
        if let Some(b) = spec.system_append.as_mut() {
            b.push_str("- You can search the web and read pages with your web search tool (not curl). Use it for facts outside the repo, and cite the pages you used.\n");
        }
    }
    let files_dir = files::dir(&st.paths.data, &project.id);
    // The user's own tools, as the project allows (workers only; the coordinator works through Council).
    if !seat {
        // A local shared server cannot authorize a same-named server on another device.
        if spec.remote.is_none() {
            spec.mcp_servers = s.mcp_servers.iter().filter(|m| m.enabled && !project.worker_tools.mcp_off.contains(&m.name)).cloned().collect();
        }
        spec.account_connectors = project.worker_tools.account_connectors;
        spec.allowed_sites = s.allowed_sites.clone();
    }
    if spec.scoped {
        spec.account_connectors = false;
        spec.allowed_sites.clear();
        if account.kind == BackendKind::Codex { spec.mcp_servers.clear(); }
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
            let (known, codex_servers) = codex_worker_tools(&spec).await?;
            let tools = &project.worker_tools;
            let keep = |f: &str| !spec.scoped && match f {
                "apps" | "plugins" | "remote_plugin" => tools.account_connectors,
                "browser_use" | "browser_use_external" | "in_app_browser" => tools.codex_browser,
                "computer_use" => tools.codex_computer_use,
                _ => false,
            };
            spec.disable_features = codex::WORKER_DISABLED_FEATURES.iter().filter(|f| known.iter().any(|k| k == *f) && !keep(f)).map(|f| f.to_string()).collect();
            // Codex's own servers: keep the shared ones this project allows (and its browser backends if
            // the browser is on); switch off the rest. Shared servers Codex doesn't have are added.
            let browser_backends = ["cua_repl", "node_repl"];
            spec.disable_mcp = codex_servers
                .iter()
                .filter(|n| !spec.mcp_servers.iter().any(|m| &m.name == *n))
                .filter(|n| !(!spec.scoped && tools.codex_browser && browser_backends.contains(&n.as_str())))
                .cloned()
                .collect();
            spec.mcp_servers.retain(|m| !codex_servers.contains(&m.name));
            if seat {
                spec.disable_features = codex::WORKER_DISABLED_FEATURES.iter().filter(|f| known.iter().any(|k| k == *f)).map(|f| f.to_string()).collect();
                spec.disable_mcp = codex_servers.clone();
                spec.mcp_servers.clear();
            }
            // A worktree commits into the main repo's .git (objects, refs, its own index).
            if thread.branch.is_some() {
                if let Ok(common) = git::git(&spec.cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
                    spec.writable_roots = vec![PathBuf::from(common.trim())];
                }
                // Codex's permission profiles (used with allowed websites) keep the worktree's own git
                // folder read-only unless it's named. Only there: with the older sandbox settings, naming
                // it makes the sandbox fail to start at all (bwrap: "Can't create file <git dir>/.git:
                // Read-only file system"), so every command, even `git status`, asked the user.
                {
                if let Ok(own) = git::git(&spec.cwd, &["rev-parse", "--path-format=absolute", "--git-dir"]) {
                    let own = PathBuf::from(own.trim());
                    if !spec.writable_roots.contains(&own) {
                        spec.writable_roots.push(own);
                    }
                }
                }
            }
        }
    }
    spec.mcp = crate::mcp::launch_for(st, owner, &project.id, &thread.id);
    if let Some(target) = &mut spec.remote {
        let d = &target.device;
        // Council's tools: the device's `council mcp`, reaching this computer's socket through SSH.
        let fwd = format!("/tmp/council-fwd-{}.sock", thread.id);
        if let Some(m) = spec.mcp.as_mut() {
            m.command = PathBuf::from(if d.council.trim().is_empty() { "council".to_string() } else { d.council.trim().to_string() });
            for (k, v) in m.env.iter_mut() {
                if k == "COUNCIL_SOCKET" {
                    *v = fwd.clone();
                }
            }
        }
        // This computer's folders and tools aren't there.
        spec.extra_dirs.clear();
        spec.mcp_servers.clear();
        target.forwards.push((fwd, crate::mcp::socket_path(st)));
    }
    Ok(spec)
}

/// Re-probe on each launch, including resumes. Accounts sharing a binary
/// can have different servers and even the same workspace can change.
async fn codex_worker_tools(spec: &LaunchSpec) -> Result<(Vec<String>, Vec<String>)> {
    let (features, servers) = tokio::join!(
        codex::probe(spec, &["features", "list"]),
        codex::probe(spec, &["mcp", "list", "--json"]),
    );
    let tools = council_permissions::discovery::parse(features, servers)?;
    if !tools.0.iter().any(|f| codex::WORKER_DISABLED_FEATURES.contains(&f.as_str())) {
        bail!("Unrecognized Codex feature inventory. Launch refused.");
    }
    Ok(tools)
}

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
    /// Run as a Codex cloud task instead of on this computer.
    pub cloud: bool,
    /// Which computer: None = the default (Settings → Devices), Some("") = this one, else a device name.
    pub device: Option<String>,
    /// Start from this pushed branch instead of the base (continuing another worker's work elsewhere).
    pub start_from: Option<String>,
}

pub(crate) fn scratch_dir(st: &AppState, project: &str, thread: &str) -> PathBuf {
    st.paths.data.join("projects").join(project).join("scratch").join(thread)
}

/// Create a thread, give it its own worktree (or scratch folder), and start its worker with the task.
pub async fn start_thread(st: Arc<AppState>, sink: Sink, n: NewThread) -> Result<Thread> {
    let project = st.store.project(&n.project_id)?;
    let should_claim = n.issue.is_some() && project.github_repo.is_some() && st.settings().github_enabled;
    let t = launch_thread(st.clone(), sink.clone(), n, &project).await?;
    if should_claim {
        let worker = t.clone();
        tokio::spawn(async move {
            report_claim(&st, &sink, &project, &worker, None).await;
        });
    }
    Ok(t)
}

/// Finish launch (including queue registration) before claiming. Return a
/// separate result so a failed claim never invites a duplicate worker launch.
pub(crate) async fn start_with_claim(st: Arc<AppState>, sink: Sink, n: NewThread, approval: Option<ClaimApproval>) -> Result<(Thread, Option<ClaimReport>)> {
    let project = st.store.project(&n.project_id)?;
    let t = launch_thread(st.clone(), sink.clone(), n, &project).await?;
    let report = if t.issue.is_some() {
        Some(report_claim(&st, &sink, &project, &t, approval.as_ref()).await)
    } else { None };
    Ok((t, report))
}

async fn launch_thread(st: Arc<AppState>, sink: Sink, mut n: NewThread, project: &Project) -> Result<Thread> {
    if n.cloud { cloud::check_profile(&n.profile)?; }
    if n.issue.is_some() { n.title = council_permissions::Claim::canonical_title(&n.title); }
    if routine::scoped(&st, &project.id) {
        let settings = st.settings();
        let device = n.device.as_ref().unwrap_or(if n.visual { &settings.visual_device } else { &settings.default_device });
        if n.cloud || !device.is_empty() { bail!("Scoped projects require a local worker. Remote and cloud execution cannot enforce these grants."); }
    }
    let account = st.store.account(&n.account_id)?;
    let model = n.model.filter(|m| !m.trim().is_empty());
    if let Some(m) = &model {
        if !m.chars().all(|c| c.is_ascii_alphanumeric() || "-._[]:".contains(c)) {
            bail!("Model name {m:?} has unexpected characters");
        }
    }
    let thread = st.store.create_thread(&project.id, &n.title, &n.task, account.kind.as_str(), &account.id, model.as_deref(), &n.profile, &n.created_by)?;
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
        return start_cloud_thread(st, sink, project, &account, thread, &n.created_by).await;
    }
    // Which computer: the request's, else Settings → Devices (graphical work has its own choice: it uses
    // that computer's apps; its images come back through share_media).
    let s = st.settings();
    let device = n.device.clone().unwrap_or_else(|| if thread.visual { s.visual_device.clone() } else { s.default_device.clone() });
    let device = Some(device).filter(|d| !d.is_empty());
    let setup = (|| -> Result<()> {
        if let Some(dev) = &device {
            let d = crate::devices::get(dev)?;
            let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
            let s = st.settings();
            let pattern = match account.kind {
                BackendKind::Claude => &s.claude_branch_pattern,
                BackendKind::Codex => &s.codex_branch_pattern,
            };
            let branch = git::branch_name(pattern, &project.short, thread.number, thread.issue, &thread.title);
            let dir = crate::devices::add_worktree(&d, &project.id, &branch, n.start_from.as_deref().unwrap_or(&base))?;
            st.store.set_thread_worktree(&thread.id, &crate::devices::remote_path(dev, &dir), Some(&branch), Some(&base))?;
            return Ok(());
        }
        match (&project.repo_path, &project.base_branch) {
            (Some(repo), Some(base)) => {
                let s = st.settings();
                let pattern = match account.kind {
                    BackendKind::Claude => &s.claude_branch_pattern,
                    BackendKind::Codex => &s.codex_branch_pattern,
                };
                let branch = git::branch_name(pattern, &project.short, thread.number, thread.issue, &thread.title);
                let dir = worktree_dir(&st, &project.id, &branch);
                let start = match &n.start_from {
                    Some(b) => {
                        let _ = git::git(Path::new(repo), &["fetch", "-q", "origin", b]);
                        format!("origin/{b}")
                    }
                    None => base.clone(),
                };
                git::add_worktree(Path::new(repo), &dir, &branch, &start)?;
                st.store.set_thread_worktree(&thread.id, &dir.to_string_lossy(), Some(&branch), Some(base))?;
            }
            _ => {
                let dir = scratch_dir(&st, &project.id, &thread.id);
                crate::paths::private_dir(&dir)?;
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
    let label = if n.created_by == "user" { st.settings().user_name } else { "Coordinator".into() };
    let it = st.store.add_item(&thread.id, "user", &label, &thread.task, None, None, None)?;
    emit_item(&sink, &it);
    // The cap: extra workers wait in the queue and start when a slot frees.
    let _guard = st.queue_lock.lock().await;
    if coordinator::running_workers(&st, Some(&thread.id)) >= st.settings().max_workers as usize {
        st.store.set_thread_kind_status_queued(&thread.id)?;
        note(&st, &sink, &thread.id, &format!("Queued: {} workers are already running (the limit in Settings).", st.settings().max_workers));
        emit(&sink, &thread.id, "status", json!({"status": "queued"}));
        return st.store.thread(&thread.id);
    }
    let spec = match worker_spec(&st, &thread).await {
        Ok(spec) => spec,
        Err(error) => {
            // A failed probe leaves the recorded task and worktree available for restart.
            let message = error.to_string();
            st.store.set_thread_status(&thread.id, "failed", Some(&message))?;
            status_changed(&st, &thread.id, &thread.status, "failed");
            emit(&sink, &thread.id, "status", json!({"status":"failed", "error":message}));
            return Err(error);
        }
    };
    worker::spawn(st.clone(), sink, thread.id.clone(), spec, Some(thread.task.clone())).await?;
    st.store.thread(&thread.id)
}

pub(crate) struct ClaimApproval {
    pub target: council_permissions::Claim,
    pub session: crate::mcp::Grant,
    pub revision: i64,
}

#[derive(Serialize)]
pub(crate) struct ClaimReport {
    claimed: bool,
    message: String,
}

async fn report_claim(st: &AppState, sink: &Sink, project: &Project, t: &Thread, approval: Option<&ClaimApproval>) -> ClaimReport {
    let result = claim_issue(st, project, t, approval).await;
    let claimed = result.is_ok();
    let message = match result {
        Ok(issue) => format!("Claimed issue #{issue} on GitHub."),
        Err(e) => format!("Couldn't confirm the claim for issue #{} on GitHub: {e:#}", t.issue.unwrap_or_default()),
    };
    note(st, sink, &t.id, &message);
    ClaimReport { claimed, message }
}

/// Both local and cloud launches pass through this single write gate.
async fn claim_issue(st: &AppState, project: &Project, t: &Thread, approval: Option<&ClaimApproval>) -> Result<i64> {
    let issue = t.issue.context("Missing issue number")?;
    let repo = project.github_repo.as_deref().context("No project repository")?;
    let branch = t.branch.as_deref().context("No worker branch")?;
    let target = council_permissions::Claim::new(&project.id, repo, issue, &t.backend, t.cloud, &t.title);
    if !target.authorized(&t.created_by, approval.map(|a| &a.target)) {
        bail!("Missing or mismatched owner approval");
    }
    if approval.is_some_and(|a| a.revision != project.updated_at) {
        bail!("Project changed after approval");
    }
    let check = || {
        let current = st.store.thread(&t.id)?;
        if current.project_id != project.id || current.issue != t.issue || current.branch != t.branch
            || current.title != t.title || current.backend != t.backend || current.cloud != t.cloud {
            bail!("Worker changed after approval");
        }
        crate::github::check_issue_target(st, project, approval.map(|a| &a.session))
    };
    crate::github::claim(st, repo, issue, &t.backend, branch, &t.title, check).await?;
    Ok(issue)
}

async fn start_cloud_thread(st: Arc<AppState>, sink: Sink, project: &Project, account: &Account, thread: Thread, created_by: &str) -> Result<Thread> {
    cloud::check_profile(&thread.profile)?;
    let fail = |e: anyhow::Error| -> Result<Thread> {
        let _ = st.store.delete_thread(&thread.id);
        Err(e)
    };
    if account.kind != BackendKind::Codex {
        return fail(anyhow::anyhow!("Cloud workers run on Codex accounts for now (Claude Code can't start cloud sessions from a script)"));
    }
    if let Err(e) = cloud::check_cloud_ok(project) {
        return fail(e);
    }
    if thread.visual {
        return fail(anyhow::anyhow!("Graphical work needs Council's image tools and your apps, so it runs on one of your computers, not in the cloud"));
    }
    let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
    let branch = git::branch_name(&st.settings().codex_branch_pattern, &project.short, thread.number, thread.issue, &thread.title);
    let env = Some(project.worker_tools.codex_cloud_env.trim().to_string()).filter(|e| !e.is_empty());
    st.store.set_thread_cloud(&thread.id, env.as_deref(), &branch, &base)?;
    let thread = st.store.thread(&thread.id)?;
    st.store.set_thread_started(&thread.id)?;
    note(&st, &sink, &thread.id, &format!("Started a Codex cloud task on {} (branch `{branch}` from `{base}`). It runs in the cloud environment, not on this computer.", account.name));
    let label = if created_by == "user" { st.settings().user_name } else { "Coordinator".into() };
    let it = st.store.add_item(&thread.id, "user", &label, &thread.task, None, None, None)?;
    emit_item(&sink, &it);
    let brief = cloud::brief(project, &thread, &house_rules(&st.settings(), &thread))?;
    start_cloud(st.clone(), sink, &thread, Some(brief)).await?;
    st.store.thread(&thread.id)
}

/// Start (or reconnect) the cloud task for a cloud thread, with an optional message.
pub async fn start_cloud(st: Arc<AppState>, sink: Sink, thread: &Thread, first: Option<String>) -> Result<()> {
    routine::check_cloud(&st, &thread.id)?;
    let project = st.store.project(&thread.project_id)?;
    let account = st.store.account(thread.account_id.as_deref().unwrap_or("")).context("This worker's account was removed in Settings")?;
    let s = st.settings();
    let program = crate::setup::find_cli(BackendKind::Codex, &s, &st.paths.home)?;
    let cwd = cloud::prepare_launcher(&st, &project).await?;
    let model = thread.model.clone().or(Some(s.codex_model.clone())).filter(|m| !m.is_empty());
    worker::spawn_cloud(st.clone(), sink, thread.id.clone(), worker::CloudLaunch { program, account, cwd, env: thread.cloud_env.clone().filter(|e| !e.is_empty()), model }, first).await
}

/// The commit a review or sign-off covers: the worktree's HEAD, or for a cloud worker its branch's
/// latest commit on GitHub.
pub async fn current_head(st: &AppState, t: &Thread) -> Result<String> {
    if t.cloud {
        let project = st.store.project(&t.project_id)?;
        return cloud::remote_head(st, &project, t).await?.context("The worker's branch isn't on GitHub yet");
    }
    local_head(t)
}

fn local_head(t: &Thread) -> Result<String> {
    let wt = Path::new(t.worktree_path.as_deref().context("No worktree")?);
    let branch = t.branch.as_deref().context("No worker branch")?;
    council_permissions::publication::branch_head(branch, |args| git::git(wt, args))
}

pub(crate) fn note(st: &AppState, sink: &Sink, thread_id: &str, text: &str) {
    if let Ok(it) = st.store.add_item(thread_id, "system", "Council", text, None, None, None) {
        emit_item(sink, &it);
    }
}

pub async fn is_running(st: &AppState, thread_id: &str) -> bool {
    st.workers.lock().await.contains_key(thread_id)
}

/// Explicit desktop publication also uses the reviewed commit and destination checks.
pub async fn open_pr(st: &AppState, sink: &Sink, thread_id: &str, title: &str, closes: bool) -> Result<String> {
    let t = st.store.thread(thread_id)?;
    let repo = st.store.project(&t.project_id)?.github_repo.context("Set the project's GitHub repo first")?;
    let approved = review_gate(st, &t).await?;
    publish_reviewed(st, sink, &t, &repo, &approved, title, closes, None, || Ok(())).await
}

/// Revalidate the exact snapshot that was shown before waiting for confirmation.
/// Never resolve a replacement worker branch or repository after the owner answers.
pub(crate) async fn publish_reviewed(
    st: &AppState, sink: &Sink, t: &Thread, repo: &str, approved: &Approval,
    title: &str, closes: bool, existing: Option<&str>, authorize: impl Fn() -> Result<()> + Sync,
) -> Result<String> {
    let branch = t.branch.as_deref().context("No worker branch")?;
    let base = t.base.as_deref().unwrap_or("main");
    if branch == base || matches!(branch, "main" | "master" | "prod" | "production") {
        bail!("Only worker branches may be published");
    }
    let check = || -> Result<()> {
        let now = st.store.thread(&t.id)?;
        if now.branch != t.branch || now.base != t.base || now.worktree_path != t.worktree_path ||
            now.visual != t.visual || now.profile != t.profile || now.cloud != t.cloud || now.pr_url != t.pr_url ||
            now.project_id != t.project_id || st.store.project(&t.project_id)?.github_repo.as_deref() != Some(repo) {
            bail!("The publication target changed. Review again.");
        }
        authorize()?;
        // Cloud callers check the remote tip immediately before this callback.
        // Local publication also requires the original clean checkout and branch.
        let head = if now.cloud { approved.commit.clone() } else { local_head(&now)? };
        approved.recheck(latest_approval(st, &now, &head))
    };
    check()?;
    if !t.cloud && existing.is_none() {
        // Refuse a missing PR label before even publishing the local branch.
        crate::github::require_labels(st, repo, &[crate::github::lane_label(&t.backend)], &[]).await?;
        check()?;
    }
    if !t.cloud {
        let wt = Path::new(t.worktree_path.as_deref().context("No worktree")?);
        crate::github::push_branch(st, repo, wt, branch, &approved.commit, &check).await?;
    }
    check()?;
    if let Some(url) = existing {
        if crate::github::branch_head(st, repo, branch).await?.as_deref() != Some(approved.commit.as_str()) {
            bail!("Remote branch changed after review");
        }
        check()?;
        note(st, sink, &t.id, &format!("Verified reviewed commit {approved} on {url}"));
        return Ok(url.into());
    }
    let summary = st.store.items(&t.id, None)?.iter().rev().find(|i| i.kind == "assistant").map(|i| i.text.clone()).unwrap_or_default();
    let body = crate::github::pr_body(&t.backend, t.issue, closes, &summary);
    let title = if title.trim().is_empty() { &t.title } else { title.trim() };
    let url = crate::github::open_pr_for_pushed(st, repo, branch, base, title, &body, &t.backend, &approved.commit, &check).await?;
    st.store.set_thread_pr(&t.id, &url)?;
    note(st, sink, &t.id, &format!("Opened a pull request: {url}"));
    emit(sink, &t.id, "status", json!({"status": t.status}));
    Ok(url)
}

pub const WORKER_TMP: &str = ".council-tmp";

/// `<worktree>/.council-tmp`, created and kept out of git (the repo's shared info/exclude).
fn worker_tmp(wt: &Path) -> Result<PathBuf> {
    let tmp = wt.join(WORKER_TMP);
    std::fs::create_dir_all(&tmp)?;
    if let Ok(common) = git::git(wt, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        let ex = PathBuf::from(common.trim()).join("info").join("exclude");
        let cur = std::fs::read_to_string(&ex).unwrap_or_default();
        if !cur.lines().any(|l| l.trim() == "/.council-tmp/") {
            std::fs::create_dir_all(ex.parent().unwrap())?;
            std::fs::write(&ex, format!("{cur}{}/.council-tmp/\n", if cur.is_empty() || cur.ends_with('\n') { "" } else { "\n" }))?;
        }
    }
    Ok(tmp)
}

/// Empty a worker's temp folder (when it finishes a turn, stops or is done). The folder itself stays:
/// a session that goes on (its next message) still has TMPDIR pointing at it, and Codex's sandbox
/// won't start without it.
pub fn clean_worker_tmp(st: &AppState, thread_id: &str) {
    let Ok(t) = st.store.thread(thread_id) else { return };
    let Some(wt) = t.worktree_path.filter(|w| crate::devices::split(w).is_none()) else { return };
    let tmp = Path::new(&wt).join(WORKER_TMP);
    if tmp.is_dir() {
        std::thread::spawn(move || empty_dir(&tmp));
    }
}

fn empty_dir(d: &Path) {
    let Ok(entries) = std::fs::read_dir(d) else { return };
    for e in entries.flatten() {
        let p = e.path();
        // Codex keeps its sandbox's mount targets here while a session runs.
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("codex-")) {
            continue;
        }
        let _ = if p.is_dir() && !p.is_symlink() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
    }
    let _ = std::fs::create_dir_all(d);
}

/// Return the exact commit eligible for publication only when the latest review
/// passed and covers the branch's current commit, and nothing is left uncommitted.
pub async fn review_gate(st: &AppState, t: &Thread) -> Result<Approval> {
    let head = current_head(st, t).await?;
    latest_approval(st, t, &head)
}

fn latest_approval(st: &AppState, t: &Thread, head: &str) -> Result<Approval> {
    if !t.cloud {
        let wt = t.worktree_path.as_deref().context("No worktree")?;
        if git::is_dirty(Path::new(wt))? {
            bail!("The worktree has uncommitted changes. Ask the worker to commit and get a fresh review.");
        }
    }
    let items = st.store.items(&t.id, None)?;
    let latest = |kind: &str| items.iter().rev().find(|i| i.kind == kind).map(|i| Decision {
        id: &i.id, text: &i.text, status: i.status.as_deref(), data: i.data.as_ref(),
    });
    let approval = Approval::capture(t.branch.as_deref().context("No worker branch")?, head, latest("review"), t.visual, latest("signoff"))?;
    if t.visual { st.store.require_visual_approval(t, head)?; }
    Ok(approval)
}

/// Release a claimed issue: remove the labels and comment where the work stands.
pub async fn release_issue(st: &AppState, sink: &Sink, thread_id: &str, where_: &str) -> Result<()> {
    let t = st.store.thread(thread_id)?;
    let project = st.store.project(&t.project_id)?;
    let (Some(issue), Some(repo)) = (t.issue, project.github_repo.as_deref()) else { bail!("This worker isn't working on a GitHub issue") };
    let where_ = if where_.trim().is_empty() { format!("Work so far is on branch {}.", t.branch.clone().unwrap_or_default()) } else { where_.to_string() };
    crate::github::release(st, repo, issue, &t.backend, &where_, || crate::github::check_issue_target(st, &project, None)).await?;
    note(st, sink, thread_id, &format!("Released issue #{issue} on GitHub."));
    Ok(())
}

pub(crate) async fn command(st: &AppState, thread_id: &str, cmd: Cmd) -> Result<()> {
    let w = st.workers.lock().await;
    let tx = w.get(thread_id).context("This worker isn't running")?;
    // Retire MCP authority before even queuing Stop. Holding the registry lock
    // binds this to the current worker, even if process cleanup takes seconds.
    if matches!(cmd, Cmd::Stop) {
        st.grants.revoke_thread(thread_id);
    }
    tx.send(cmd).map_err(|_| anyhow::anyhow!("This worker has stopped"))
}

/// A message from the user (or the coordinator) to the worker. Starts the session again if needed.
pub async fn send(st: Arc<AppState>, sink: Sink, thread_id: &str, text: &str, from: &str) -> Result<()> {
    crate::chats::validate_prompt(text)?;
    let thread = st.store.thread(thread_id)?;
    if thread.cloud { routine::check_cloud(&st, thread_id)?; }
    if thread.status == "done" {
        bail!("This thread is marked done; resume it first");
    }
    let it = st.store.add_item(thread_id, "user", from, text, None, None, None)?;
    emit_item(&sink, &it);
    let labelled = if from == "Coordinator" { format!("[Coordinator]: {text}") } else { text.to_string() };
    if from != "Coordinator" && from != "Council" && thread.kind == "worker" {
        let short: String = text.chars().take(300).collect();
        coordinator::note(&st, &sink, &thread.project_id, format!("[Council] The user wrote to thread {} \"{}\": {short}", thread.number, thread.title)).await;
    }
    if is_running(&st, thread_id).await {
        command(&st, thread_id, Cmd::Send(labelled)).await
    } else if thread.cloud {
        start_cloud(st.clone(), sink, &thread, Some(labelled)).await
    } else {
        let spec = worker_spec(&st, &thread).await?;
        worker::spawn(st.clone(), sink, thread_id.to_string(), spec, Some(labelled)).await
    }
}

pub async fn answer(st: &AppState, thread_id: &str, item_id: &str, allow: bool, remember: bool) -> Result<()> {
    let it = st.store.item(item_id)?;
    if it.thread_id != thread_id || it.kind != "approval" || it.status.as_deref() != Some("open") {
        bail!("That request isn't open any more");
    }
    command(st, thread_id, Cmd::Answer { item_id: item_id.to_string(), allow, remember, route: routine::Route::Owner }).await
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
    let thread = st.store.thread(thread_id)?;
    if thread.cloud { routine::check_cloud(&st, thread_id)?; }
    let msg = message.filter(|m| !m.trim().is_empty());
    if let Some(m) = &msg {
        let label = st.settings().user_name;
        let it = st.store.add_item(thread_id, "user", &label, m, None, None, None)?;
        emit_item(&sink, &it);
    }
    note(&st, &sink, thread_id, "Resumed.");
    if thread.cloud {
        // Reconnect: a message, or a check-in that asks for a summary of where the task stands.
        let first = match (msg, &thread.session_id) {
            (Some(m), _) => Some(m),
            (None, Some(_)) => Some(worker::CLOUD_CHECK_IN.to_string()),
            (None, None) => Some(cloud::brief(&st.store.project(&thread.project_id)?, &thread, &house_rules(&st.settings(), &thread))?),
        };
        return start_cloud(st.clone(), sink, &thread, first).await;
    }
    let spec = worker_spec(&st, &thread).await?;
    worker::spawn(st.clone(), sink, thread_id.to_string(), spec, msg).await
}

/// Sessions don't carry across accounts or CLIs, so switching starts a fresh session with a handoff.
pub async fn switch(st: Arc<AppState>, sink: Sink, thread_id: &str, account_id: &str, model: Option<String>) -> Result<()> {
    let account = st.store.account(account_id)?;
    if st.store.thread(thread_id)?.cloud {
        bail!("A cloud worker can't move to another account; start a new one from its branch instead");
    }
    stop_and_wait(&st, thread_id).await;
    let thread = st.store.thread(thread_id)?;
    let old = thread.account_id.as_deref().and_then(|a| st.store.account(a).ok()).map(|a| a.name).unwrap_or_else(|| "another assistant".into());
    let handoff = handoff_summary(&st, &thread, &old)?;
    st.store.set_thread_runner(thread_id, account.kind.as_str(), &account.id, model.as_deref().filter(|m| !m.is_empty()))?;
    st.store.set_thread_session(thread_id, None)?;
    note(&st, &sink, thread_id, &format!("Switched from {old} to {}. The new session starts with a summary of the work so far.", account.name));
    let thread = st.store.thread(thread_id)?;
    let spec = worker_spec(&st, &thread).await?;
    worker::spawn(st.clone(), sink, thread_id.to_string(), spec, Some(handoff)).await
}

/// A plain summary built from the timeline and git, no model call.
pub fn handoff_summary(st: &AppState, thread: &Thread, old: &str) -> Result<String> {
    let items = st.store.items(&thread.id, None)?;
    let mut s = format!("You're taking over this task from {old}. Their session can't be moved, so here is where things stand.\n\nTask:\n{}\n", thread.task);
    let said: Vec<&Item> = items.iter().filter(|i| i.kind == "assistant").collect();
    if !said.is_empty() {
        s.push_str("\nTheir last messages:\n");
        for i in said.iter().rev().take(3).rev() {
            s.push_str(&format!("- {}\n", i.text.chars().take(1500).collect::<String>()));
        }
    }
    let tools: Vec<&str> = items.iter().filter(|i| i.kind == "tool").map(|i| i.text.as_str()).collect();
    if !tools.is_empty() {
        s.push_str(&format!("\nThey ran {} tool calls; the last few:\n", tools.len()));
        for t in tools.iter().rev().take(8).rev() {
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

pub async fn mark_done(st: &AppState, sink: &Sink, thread_id: &str) -> Result<()> {
    stop_and_wait(st, thread_id).await;
    let old = st.store.thread(thread_id)?.status;
    st.store.set_thread_status(thread_id, "done", None)?;
    emit(sink, thread_id, "status", json!({"status": "done"}));
    status_changed(st, thread_id, &old, "done");
    Ok(())
}

/// "Re-run with approval" for an action the CLI refused under the worker's profile: allow exactly
/// that action for this worker, restart the session, and ask it to try again.
pub async fn rerun_denied(st: Arc<AppState>, sink: Sink, thread_id: &str, item_id: &str) -> Result<()> {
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
    if routine::scoped(&st, &thread.project_id) { bail!("Use a scoped grant or answer the approval once"); }
    if thread.backend != "claude" {
        bail!("Only Claude workers deny actions without asking");
    }
    if !thread.extra_allow.contains(&rule) {
        thread.extra_allow.push(rule.clone());
        st.store.set_thread_extra_allow(thread_id, &thread.extra_allow)?;
    }
    st.store.update_item(item_id, None, None, Some("approved"))?;
    stop_and_wait(&st, thread_id).await;
    let what = cmd.unwrap_or(tool);
    resume(st, sink, thread_id, Some(format!("I approved this action, which was blocked before: `{what}`. Please run it now and continue."))).await
}

/// Remove a thread. Its worktree is deleted only if `delete_worktree` (and only if clean, unless
/// `force`). The branch is never deleted.
pub async fn remove_thread(st: &AppState, thread_id: &str, delete_worktree: bool, force: bool) -> Result<()> {
    stop_and_wait(st, thread_id).await;
    let thread = st.store.thread(thread_id)?;
    let project = st.store.project(&thread.project_id)?;
    // A worker on another computer: remove its worktree there.
    if let (Some((dev, dir)), Some(_)) = (thread.worktree_path.as_deref().and_then(crate::devices::split), &thread.branch) {
        if delete_worktree {
            let (dev, dir, pid) = (dev.to_string(), dir.to_string(), project.id.clone());
            tokio::task::spawn_blocking(move || crate::devices::remove_worktree(&dev, &pid, &dir, force)).await??;
        }
    } else if let Some(wt) = thread.worktree_path.as_deref().map(PathBuf::from).filter(|w| w.exists()) {
        match (&thread.branch, &project.repo_path) {
            (Some(_), Some(repo)) if delete_worktree => git::remove_worktree(Path::new(repo), &wt, force)?,
            (Some(_), Some(_)) => {}
            _ => std::fs::remove_dir_all(&wt)?, // scratch folder
        }
    }
    st.store.delete_thread(thread_id)
}

#[derive(Serialize)]
pub struct ThreadView {
    pub thread: Thread,
    pub items: Vec<Item>,
    pub running: bool,
    pub dirty: Option<bool>,
    /// Where its commits stand (local workers with a branch).
    pub delivery: Option<git::Delivery>,
}

pub async fn thread_view(st: &AppState, thread_id: &str) -> Result<ThreadView> {
    let thread = st.store.thread(thread_id)?;
    let dirty = thread.worktree_path.as_deref().filter(|_| thread.branch.is_some()).and_then(|w| git::is_dirty(Path::new(w)).ok());
    let delivery = delivery_of(&thread);
    Ok(ThreadView { items: st.store.items(thread_id, None)?, running: is_running(st, thread_id).await, thread, dirty, delivery })
}

/// Where a local worker's commits stand (None for cloud workers, seats and scratch folders).
pub fn delivery_of(t: &Thread) -> Option<git::Delivery> {
    if t.cloud || t.kind != "worker" {
        return None;
    }
    let (wt, branch) = (t.worktree_path.as_deref()?, t.branch.as_deref()?);
    let remote = crate::devices::split(wt).is_some();
    let wt = Path::new(wt);
    if !remote && !wt.is_dir() {
        return None;
    }
    git::delivery(wt, branch, t.base.as_deref().unwrap_or("main")).ok()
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
}

pub async fn workers(st: &AppState) -> Result<Vec<WorkerRow>> {
    let running = st.workers.lock().await.keys().cloned().collect::<Vec<_>>();
    let projects = st.store.projects()?;
    let accounts = st.store.accounts()?;
    Ok(st
        .store
        .threads(None)?
        .into_iter()
        .filter(|t| t.kind == "worker")
        .map(|t| WorkerRow {
            project_name: projects.iter().find(|p| p.id == t.project_id).map(|p| p.name.clone()).unwrap_or_default(),
            account_name: accounts.iter().find(|a| Some(&a.id) == t.account_id.as_ref()).map(|a| a.name.clone()).unwrap_or_else(|| "removed account".into()),
            running: running.contains(&t.id),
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
    use super::*;
    use crate::paths::Paths;
    use crate::settings::Settings;
    use crate::store::Store;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    type Events = Arc<StdMutex<Vec<(String, serde_json::Value)>>>;

    fn fake(name: &str) -> String {
        format!("{}/tests/fakes/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    fn setup(with_repo: bool) -> (tempfile::TempDir, Arc<AppState>, Sink, Events, Project) {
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

    async fn wait_status(st: &AppState, id: &str, want: &[&str]) -> String {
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

    #[test]
    fn worker_tmp_is_ignored_and_emptied() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path();
        let g = |a: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(repo).args(a).output().unwrap().status.success(), "{a:?}");
        g(&["init", "-q", "-b", "main"]);
        let tmp = worker_tmp(repo).unwrap();
        worker_tmp(repo).unwrap();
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
    async fn padded_claim_title_matches_card_worker_and_gh_and_errors_reach_the_caller() {
        use crate::mcp::{tools::call, Grant, Owner};
        let _one = crate::github::fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        for repo in ["X/H", "X/Missing"] {
            let (dir, st, sink, _, p) = setup(true);
            let log = dir.path().join("gh.log");
            std::env::set_var("FAKE_GH_LOG", &log);
            {
                let mut settings = st.settings.write().unwrap();
                settings.github_enabled = true;
                settings.notifications = false;
                settings.gh_path = fake("fake_gh.sh");
                settings.max_workers = 0; // exercise the queued path without a live CLI
            }
            let mut input = project_input(&p);
            input.github_repo = Some(repo.into());
            let p = update_project(&st, &p.id, input).unwrap();
            let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
            let g = Grant { policy: routine::stamp(&st, &c).unwrap(), session: "claim".into(),
                owner: Owner::Coordinator, project_id: p.id.clone(), thread_id: c.id.clone() };
            st.grants.issue(g.clone());
            let args = json!({"title":"  Fix \t the grip\n ", "task":"Test", "issue":5671, "backend":"claude", "cloud":false});
            let answer = async {
                let d = st.store.open_decisions().unwrap().pop().unwrap();
                assert!(d.question.contains(r#"title "Fix the grip""#), "{}", d.question);
                coordinator::answer_decision(st.clone(), sink, &d.id, "Allow").await.unwrap();
            };
            let (result, _) = tokio::join!(biased; call(&st, &g, "spawn_worker", &args), answer);
            let reply: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
            let t = st.store.thread(reply["id"].as_str().unwrap()).unwrap();
            assert_eq!(t.title, "Fix the grip");
            assert_eq!(t.status, "queued");
            let report = &reply["claim"];
            assert_eq!(report["claimed"], repo == "X/H");
            assert!(st.store.items(&t.id, None).unwrap().iter().any(|i| i.text == report["message"].as_str().unwrap()));
            let calls = std::fs::read_to_string(log).unwrap();
            if repo == "X/H" {
                assert!(calls.contains("issue|edit|5671") && calls.contains(" next:Fix the grip"));
            } else {
                assert!(report["message"].as_str().unwrap().contains("claimed"));
                assert!(calls.lines().all(|l| l.contains("label|list")));
            }
        }
    }

    #[tokio::test]
    async fn local_scratch_worker_can_request_a_concept_without_a_commit() {
        let (_dir, st, sink, _, p) = setup(false);
        st.settings.write().unwrap().notifications = false;
        let t = st.store.create_thread(&p.id, "Art", "-", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let dir = scratch_dir(&st, &p.id, &t.id);
        st.store.set_thread_worktree(&t.id, dir.to_str().unwrap(), None, None).unwrap();
        st.store.set_thread_visual(&t.id, true).unwrap();
        st.store.set_thread_status(&t.id, "working", None).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        let instructions = brief(&p, &t, PermissionProfile::EditInWorktree, "");
        assert!(instructions.contains("only concept images") && !instructions.contains("Your PR"));
        for kind in ["concept", "progress", "final"] {
            st.store.add_visual(crate::store::NewVisual {
                id: kind, project_id: &p.id, thread_id: Some(&t.id), kind,
                caption: kind, file: kind, mime: "image/png", by_label: "Worker", by_backend: "claude",
            }).unwrap();
        }
        let g = crate::mcp::Grant {
            owner: crate::mcp::Owner::Worker, session: "scratch".into(), thread_id: t.id.clone(),
            project_id: p.id, policy: routine::stamp(&st, &t).unwrap(),
        };
        st.grants.issue(g.clone());
        for images in [json!(["progress"]), json!(["final"]), json!([1]), json!([])] {
            let args = json!({"question":"Approve?", "images":images});
            assert!(crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args).await.is_err());
        }
        assert!(st.store.open_decisions().unwrap().is_empty());
        let args = json!({"question":"Approve this concept?"});
        let request = crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args);
        let answer = async {
            let card = st.store.open_decisions().unwrap().pop().unwrap();
            assert!(card.concept_only && card.signoff_sha.is_none());
            assert_eq!(card.images, ["concept"]);
            coordinator::answer_decision(st.clone(), sink, &card.id, "Approve").await.unwrap();
        };
        let (reply, _) = tokio::join!(biased; request, answer);
        assert_eq!(reply.unwrap(), "The user answered: Approve");
        assert_eq!(st.store.visual("concept").unwrap().status, "approved");
        assert_eq!(st.store.visual("final").unwrap().status, "new");
        assert!(review_gate(&st, &t).await.is_err());
    }

    #[tokio::test]
    async fn visual_answer_never_approves_a_commit_made_while_the_card_is_open() {
        let (_dir, st, sink, _, p) = setup(true);
        st.settings.write().unwrap().notifications = false;
        let repo = p.repo_path.as_deref().unwrap();
        let t = st.store.create_thread(&p.id, "Art", "-", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        st.store.set_thread_worktree(&t.id, repo, Some("main"), None).unwrap();
        st.store.set_thread_visual(&t.id, true).unwrap();
        st.store.set_thread_status(&t.id, "working", None).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        let head = local_head(&t).unwrap();
        st.store.add_visual(crate::store::NewVisual {
            id: "preview", project_id: &p.id, thread_id: Some(&t.id), kind: "final",
            caption: "Preview", file: "preview", mime: "image/png", by_label: "Worker", by_backend: "claude",
        }).unwrap();
        let g = crate::mcp::Grant {
            owner: crate::mcp::Owner::Worker, session: "visual".into(), thread_id: t.id.clone(),
            project_id: p.id, policy: routine::stamp(&st, &t).unwrap(),
        };
        st.grants.issue(g.clone());
        let args = serde_json::json!({"question":"Approve?", "images":["preview"]});
        let request = crate::mcp::tools::call(&st, &g, "request_visual_signoff", &args);
        let answer = async {
            let card = st.store.open_decisions().unwrap().pop().unwrap();
            assert_eq!(card.signoff_sha.as_ref(), Some(&head));
            git::git(Path::new(repo), &["commit", "--allow-empty", "-qm", "Moved during sign-off"]).unwrap();
            coordinator::answer_decision(st.clone(), sink, &card.id, "Approve").await.unwrap();
        };
        // The local request runs synchronously until it waits on the answer.
        let (reply, _) = tokio::join!(biased; request, answer);
        assert!(reply.unwrap().contains("Expired visual request"));
        assert_eq!(st.store.visual("preview").unwrap().status, "new");
        assert!(st.store.require_visual_approval(&t, &local_head(&t).unwrap()).is_err());
        assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "signoff"));
    }

    #[tokio::test]
    async fn read_only_cloud_rejected_before_claim_creation_or_legacy_resume() {
        let (_dir, st, sink, _, p) = setup(false);
        let mut input = project_input(&p);
        input.worker_tools.cloud_default = true;
        input.github_repo = Some("X/H".into());
        let p = update_project(&st, &p.id, input).unwrap();
        let mut req = new(&p, &st, BackendKind::Codex, "Review");
        let account = req.account_id.clone();
        req.profile = "read_only".into();
        req.cloud = true;
        assert!(start_thread(st.clone(), sink.clone(), req).await.unwrap_err().to_string().contains("unsupported"));
        assert!(st.store.threads(Some(&p.id)).unwrap().is_empty());

        let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        let g = crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, thread_id: c.id,
            project_id: p.id.clone(), session: "fixture".into(), policy: String::new() };
        let mut args = serde_json::json!({"backend":"codex","title":"Review","task":"Inspect","issue":1,"permission_profile":"read_only"});
        for explicit in [false, true] {
            if explicit { args["cloud"] = serde_json::json!(true); }
            let e = crate::mcp::tools::call(&st, &g, "spawn_worker", &args).await.unwrap_err();
            assert!(e.to_string().contains("unsupported"), "{e}");
        }
        assert!(st.store.open_decisions().unwrap().is_empty());
        assert_eq!(st.store.threads(Some(&p.id)).unwrap().len(), 1);

        let t = st.store.create_thread(&p.id, "Review", "-", "codex", &account, None, "read_only", "user").unwrap();
        st.store.set_thread_cloud(&t.id, None, "topic", "main").unwrap();
        st.store.set_thread_status(&t.id, "stopped", None).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        assert!(effective_instructions(&st, &t).is_err());
        assert!(worker_spec(&st, &t).await.is_err());
        for msg in [None, Some("retry".into())] {
            assert!(resume(st.clone(), sink.clone(), &t.id, msg).await.unwrap_err().to_string().contains("unsupported"));
        }
        assert!(send(st.clone(), sink, &t.id, "more", "Coordinator").await.unwrap_err().to_string().contains("unsupported"));
        assert!(st.store.items(&t.id, None).unwrap().is_empty());
        assert!(!is_running(&st, &t.id).await);
    }

    #[tokio::test]
    async fn cloud_registration_and_first_grant_exclude_each_other() {
        let (dir, st, sink, _, p) = setup(false);
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let t = st.store.create_thread(&p.id, "Cloud", "-", "codex", &a.id, None, "edit_in_worktree", "user").unwrap();
        st.store.set_thread_cloud(&t.id, None, "topic", "main").unwrap();
        st.store.set_thread_status(&t.id, "stopped", None).unwrap();
        let grant = routine::Grant {
            scope: routine::Scope { project: p.id.clone(), role: "worker".into(), device: "this".into(), workspace: "/fixture".into() },
            tool: "Read".into(), operation: council_permissions::Operation::Read,
            target: String::new(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
        };
        let launch = worker::CloudLaunch { program: dir.path().join("never-run"), account: a, cwd: dir.path().into(), env: None, model: None };
        // Registration wins. Before the spawned task can update its stopped status,
        // even a valid grant must fail. Failed turns can also remain registered.
        worker::spawn_cloud(st.clone(), sink.clone(), t.id.clone(), launch.clone(), None).await.unwrap();
        for status in ["stopped", "failed"] {
            st.store.set_thread_status(&t.id, status, None).unwrap();
            assert!(routine::save(&st, vec![], vec![grant.clone()]).is_err());
        }
        stop_and_wait(&st, &t.id).await;
        assert!(!is_running(&st, &t.id).await);
        // Activation wins while the launcher is being prepared.
        routine::check_cloud(&st, &t.id).unwrap();
        let (ready, prepared) = tokio::sync::oneshot::channel();
        let startup = async {
            prepared.await.unwrap();
            worker::spawn_cloud(st.clone(), sink, t.id.clone(), launch, Some("never sent".into())).await
        };
        let activate = async {
            routine::save(&st, vec![], vec![grant]).unwrap();
            ready.send(()).unwrap();
        };
        let (result, _) = tokio::join!(startup, activate);
        assert!(result.unwrap_err().to_string().contains("cannot enforce"));
        assert!(!is_running(&st, &t.id).await);
        assert!(routine::check_cloud(&st, &t.id).is_err());
    }

    #[tokio::test]
    async fn cloud_worker_runs_reconnects_and_takes_follow_ups() {
        std::env::set_var("COUNCIL_CLOUD_RETRY_MS", "200");
        let (t, st, sink, _ev, proj) = setup(false);
        let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let th = st.store.create_thread(&proj.id, "Cloud fix", "Fix it", "codex", &codex.id, None, "edit_in_worktree", "user").unwrap();
        st.store.set_thread_cloud(&th.id, None, "codex/dm-1-cloud-fix", "main").unwrap();
        let state = t.path().join("cloud-state");
        std::fs::write(&state, "busy-once").unwrap();
        std::env::set_var("FAKE_CLOUD_STATE", &state);
        let launch = worker::CloudLaunch { program: fake("fake_codex_cloud.sh").into(), account: codex.clone(), cwd: t.path().to_path_buf(), env: Some("env_1".into()), model: None };
        assert_eq!(launch.args(None, "go"), ["exec", "--cloud", "--json", "--env", "env_1", "go"]);
        assert_eq!(launch.args(Some("tid"), "more"), ["exec", "resume", "--cloud", "--json", "--env", "env_1", "tid", "more"]);
        // 1. The stream drops while the task is starting: Council keeps the task and checks back.
        worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), launch.clone(), Some("drop-me: build the thing".into())).await.unwrap();
        let mut texts = vec![];
        for _ in 0..100 {
            texts = st.store.items(&th.id, None).unwrap().into_iter().map(|i| i.text).collect::<Vec<_>>();
            if texts.iter().any(|x| x.starts_with("Cloud says: Council check-in")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(texts.iter().any(|x| x.contains("live stream from the cloud ended")), "{texts:?}");
        // 2. The first check-in finds it busy, the next one gets the summary.
        assert!(state.with_extension("done").exists() || std::path::Path::new(&format!("{}.done", state.display())).exists(), "was busy once");
        assert!(texts.iter().any(|x| x.starts_with("Cloud says: Council check-in")), "{texts:?}");
        let t1 = st.store.thread(&th.id).unwrap();
        assert_eq!((t1.session_id.as_deref(), t1.status.as_str()), (Some("cloud-thread-1"), "idle"));
        // 3. A follow-up goes to the same cloud thread.
        command(&st, &th.id, Cmd::Send("Please add tests".into())).await.unwrap();
        for _ in 0..50 {
            if st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Cloud says: Please add tests") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Cloud says: Please add tests"));
        // Cloud workers don't count toward the local limit; Stop detaches.
        assert_eq!(coordinator::running_workers(&st, None), 0);
        stop(&st, &th.id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(st.store.thread(&th.id).unwrap().status, "stopped");
        assert!(changes(&st, &th.id).unwrap_err().to_string().contains("cloud worker"));
    }

    fn new(proj: &Project, st: &AppState, kind: BackendKind, title: &str) -> NewThread {
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap();
        NewThread { project_id: proj.id.clone(), title: title.into(), task: "Do the thing".into(), account_id: a.id, profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: None, start_from: None }
    }

    #[test]
    fn github_only_coordinator_uses_exact_seat_directory_before_first_launch() {
        let (_dir, st, _, _, project) = setup(false);
        let mut input = project_input(&project);
        input.github_repo = Some("X/H".into());
        input.coordinator_account_id = Some(st.store.accounts().unwrap()[0].id.clone());
        let p = update_project(&st, &project.id, input.clone()).unwrap();
        let scope = routine::coordinator_scope(&st, &p).unwrap();
        let files = files::dir(&st.paths.data, &p.id);
        assert_eq!(Path::new(&scope.workspace), files);
        assert!(st.store.seat_thread(&p.id, "coordinator").unwrap().is_none());
        let row = routine::Grant {
            scope: scope.clone(), tool: "github_issue_list".into(), operation: council_permissions::Operation::Github,
            target: "X/H".into(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
        };
        let mut broad = row.clone();
        broad.scope.workspace = files.parent().unwrap().display().to_string();
        assert!(routine::save(&st, vec![], vec![broad]).is_err());
        let mut other = row.clone();
        other.target = "X/Other".into();
        assert!(routine::save(&st, vec![], vec![other]).is_err());
        routine::save(&st, vec![], vec![row]).unwrap();
        let t = coordinator::seat(&st, &p, "coordinator").unwrap();
        assert_eq!(routine::scope(&t), Some(scope));
        let request = || routine::Request::Github { tool: "github_issue_list", repo: "X/H" };
        assert!(routine::permits(&st, &t, request()));
        assert!(!routine::permits(&st, &t, routine::Request::ReviewedPublish { repo: "X/H" }));
        let mut other = t.clone();
        other.kind = "worker".into();
        assert!(!routine::permits(&st, &other, request()));
        input.repo_path = Some("/fixture/repo".into());
        let changed = st.store.update_project(&p.id, &input).unwrap();
        assert_eq!(routine::coordinator_scope(&st, &changed).unwrap().workspace, "/fixture/repo");
        assert!(!routine::permits(&st, &t, request()));
    }

    #[tokio::test]
    async fn stopped_seats_rebind_and_restart_only_with_fresh_workspace_grants() {
        let (_dir, st, sink, _, project) = setup(true);
        let repo = project.repo_path.clone().unwrap();
        let account = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Claude).unwrap();
        let mut input = project_input(&project);
        input.github_repo = Some("X/H".into());
        input.coordinator_account_id = Some(account.id.clone());
        input.reviewer_account_id = Some(account.id);
        let mut p = update_project(&st, &project.id, input.clone()).unwrap();
        let mut seat = coordinator::seat(&st, &p, "coordinator").unwrap();
        let reviewer = coordinator::seat(&st, &p, "reviewer").unwrap();
        let request = || routine::Request::Github { tool: "github_issue_list", repo: "X/H" };
        let row = |scope| routine::Grant {
            scope, tool: "github_issue_list".into(), operation: council_permissions::Operation::Github,
            target: "X/H".into(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
        };
        let mut rows = vec![row(routine::scope(&seat).unwrap())];
        routine::save(&st, vec![], rows.clone()).unwrap();
        for next in [None, Some(repo)] {
            assert!(routine::permits(&st, &seat, request()));
            st.store.set_thread_session(&seat.id, Some("old-provider")).unwrap();
            st.store.set_thread_session(&reviewer.id, Some("old-reviewer")).unwrap();
            st.store.set_thread_extra_allow(&seat.id, &["old-rule".into()]).unwrap();
            let stale = worker_spec(&st, &seat).await.unwrap();
            let old = crate::mcp::Grant {
                owner: crate::mcp::Owner::Coordinator, thread_id: seat.id.clone(), project_id: p.id.clone(),
                session: "old".into(), policy: stale.policy_stamp.clone(),
            };
            st.grants.issue(old.clone());
            input.repo_path = next;
            p = update_project(&st, &p.id, input.clone()).unwrap();
            for grant in &mut rows { grant.revoked = true; }
            assert!(!routine::permits(&st, &seat, request()));
            // A process may still be registered after its stored status changed.
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(seat.id.clone(), tx);
            assert!(coordinator::seat(&st, &p, "coordinator").is_err());
            let unchanged = st.store.thread(&seat.id).unwrap();
            assert_eq!(unchanged.worktree_path, seat.worktree_path);
            assert_eq!(unchanged.session_id.as_deref(), Some("old-provider"));
            st.workers.lock().await.remove(&seat.id);

            let target = routine::coordinator_scope(&st, &p).unwrap();
            let mut fresh = rows.clone();
            fresh.push(row(target.clone()));
            routine::save(&st, rows, fresh.clone()).unwrap();
            rows = fresh;
            assert!(!routine::permits(&st, &seat, request()));
            // A direct restart can bypass the chat entry point.
            let spec = worker_spec(&st, &seat).await.unwrap();
            assert_eq!(spec.cwd, PathBuf::from(&target.workspace));
            assert!(spec.resume.is_none() && spec.extra_allow.is_empty());
            assert!(!st.grants.active(&old));
            assert!(worker::spawn(st.clone(), sink.clone(), seat.id.clone(), stale, None).await.is_err());
            seat = coordinator::seat(&st, &p, "coordinator").unwrap();
            assert_eq!(routine::scope(&seat), Some(target));
            assert!(routine::permits(&st, &seat, request()));
            let r = coordinator::seat(&st, &p, "reviewer").unwrap();
            assert_eq!(r.worktree_path, seat.worktree_path);
            assert!(r.session_id.is_none() && !routine::permits(&st, &r, request()));
            resume(st.clone(), sink.clone(), &seat.id, None).await.unwrap();
            wait_status(&st, &seat.id, &["idle"]).await;
            stop_and_wait(&st, &seat.id).await;
            assert!(!is_running(&st, &seat.id).await);
        }
    }

    #[tokio::test]
    async fn tighter_policy_stops_a_live_fake_worker_and_keeps_work() {
        let (_dir, st, sink, _, project) = setup(false);
        let t = start_thread(st.clone(), sink.clone(), new(&project, &st, BackendKind::Claude, "Scoped")).await.unwrap();
        wait_status(&st, &t.id, &["waiting_for_you"]).await;
        let old = routine::stamp(&st, &t).unwrap();
        let row = routine::Grant {
            scope: routine::scope(&t).unwrap(), tool: "Read".into(), operation: council_permissions::Operation::Read,
            target: String::new(), argv: vec![], persistent: true, expires_ms: None, revoked: false
        };
        let work = Path::new(&row.scope.workspace).join("unsaved.txt");
        std::fs::write(&work, "keep").unwrap();
        let pending = open_approval(&st,&t.id);
        routine::save(&st, vec![], vec![row.clone()]).unwrap();
        assert!(!routine::current(&st,&t.id,&old));
        wait_status(&st, &t.id, &["stopped"]).await;
        stop_and_wait(&st,&t.id).await;
        assert_ne!(st.store.item(&pending.id).unwrap().status.as_deref(),Some("open"));
        let input = json!({"file_path": work});
        assert_eq!(routine::route(&st,&t,"Read",&input),routine::Route::Automatic);
        assert_eq!(routine::route(&st,&t,"Bash",&json!({"command":"cargo test"})),routine::Route::Owner);
        let stamp = routine::stamp(&st,&t).unwrap();
        resume(st.clone(),sink,&t.id,Some("Continue".into())).await.unwrap();
        wait_status(&st,&t.id,&["waiting_for_you"]).await;
        let mut change=project_input(&project);
        change.instructions="Tighter project rules".into();
        update_project(&st,&project.id,change).unwrap();
        assert!(!routine::current(&st,&t.id,&stamp));
        wait_status(&st,&t.id,&["stopped"]).await;
        update_project(&st,&project.id,project_input(&project)).unwrap();
        assert_eq!(routine::route(&st,&t,"Read",&input),routine::Route::Owner);
        assert_eq!(std::fs::read_to_string(work).unwrap(),"keep");
        assert!(st.store.items(&t.id,None).unwrap().iter().any(|i|i.text.contains("Paused for restart")));
        for cloud in [true,false] {
            let mut request=new(&project,&st,BackendKind::Codex,"unsupported");
            request.cloud=cloud;
            if !cloud { request.device=Some("remote".into()); }
            let err=start_thread(st.clone(),st.sink(),request).await.unwrap_err();
            assert!(err.to_string().contains("local worker"));
        }
        assert!(!crate::remote::REMOTE_COMMANDS.iter().any(|n| n.starts_with("grants_")));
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
    async fn one_program_probes_each_account_on_every_launch() {
        let (dir, st, _, _, project) = setup(false);
        let default = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        let second = st.store.add_account(BackendKind::Codex, "Second", Some(&dir.path().join("fixture-second"))).unwrap();
        let denied = st.store.add_account(BackendKind::Codex, "Denied", Some(&dir.path().join("fixture-denied"))).unwrap();
        for account in [&default, &second, &denied, &default] {
            let t = st.store.create_thread_kind(&project.id, "Test", "Check", "codex", &account.id, None, "read_only", "user", "worker").unwrap();
            st.store.set_thread_worktree(&t.id, dir.path().to_str().unwrap(), None, None).unwrap();
            let t = st.store.thread(&t.id).unwrap();
            let worker = worker_spec(&st, &t).await;
            let chat = crate::chats::seat_spec(&st, account, dir.path().to_owned()).await;
            if account == &denied {
                assert!(worker.is_err() && chat.is_err());
                continue;
            }
            let worker = worker.unwrap();
            let chat = chat.unwrap();
            if account == &second {
                assert_eq!(worker.disable_features, ["plugins"]);
                assert_eq!(worker.disable_mcp, ["second"]);
                assert_eq!(chat.disable_features, ["plugins"]);
            } else {
                assert_eq!(worker.disable_features, ["apps"]);
                assert_eq!(worker.disable_mcp, ["rea", "refuse_me"]);
                assert_eq!(chat.disable_features, ["apps", "shell_tool"]);
            }
        }
    }

    #[tokio::test]
    async fn denied_probe_preserves_the_failed_task_for_restart() {
        let (dir, st, sink, _, project) = setup(false);
        let mut n = new(&project, &st, BackendKind::Codex, "Probe denied");
        n.account_id = st.store.add_account(BackendKind::Codex, "Denied", Some(&dir.path().join("fixture-denied"))).unwrap().id;
        assert!(start_thread(st.clone(), sink, n).await.is_err());
        let t = st.store.threads(Some(&project.id)).unwrap().into_iter().find(|t| t.title == "Probe denied").unwrap();
        assert_eq!(t.status, "failed");
        assert!(!is_running(&st, &t.id).await);
        assert!(Path::new(t.worktree_path.as_deref().unwrap()).is_dir());
        assert!(st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "user" && i.text == t.task));
    }

    #[tokio::test]
    async fn scoped_codex_checks_search_before_sending_the_task() {
        for (folder, expected) in [("fixture-unverified", "failed"), ("fixture-verified", "waiting_for_you")] {
            let (dir, st, sink, _, project) = setup(false);
            let a = st.store.add_account(BackendKind::Codex, "Scoped", Some(&dir.path().join(folder))).unwrap();
            let t = st.store.create_thread_kind(&project.id, "Test", "Check", "codex", &a.id, None, "edit_in_worktree", "user", "worker").unwrap();
            st.store.set_thread_worktree(&t.id, dir.path().to_str().unwrap(), None, None).unwrap();
            let t = st.store.thread(&t.id).unwrap();
            routine::save(&st, vec![], vec![routine::Grant {
                scope: routine::scope(&t).unwrap(), tool: "commandExecution".into(), operation: council_permissions::Operation::Test,
                target: String::new(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
            }]).unwrap();
            let spec = worker_spec(&st, &t).await.unwrap();
            worker::spawn(st.clone(), sink, t.id.clone(), spec, Some(t.task.clone())).await.unwrap();
            assert_eq!(wait_status(&st, &t.id, &["failed", "waiting_for_you"]).await, expected);
            if expected == "failed" {
                assert!(st.store.thread(&t.id).unwrap().session_id.is_none());
            }
            stop_and_wait(&st, &t.id).await;
        }
    }

    #[tokio::test]
    async fn rejected_restriction_never_restarts_with_more_tools() {
        for scoped in [false, true] {
            let (dir, st, sink, _, project) = setup(false);
            let a = st.store.add_account(BackendKind::Codex, "Restricted", Some(&dir.path().join("fixture-refused"))).unwrap();
            let t = st.store.create_thread_kind(&project.id, "Test", "Check", "codex", &a.id, None, "edit_in_worktree", "user", "worker").unwrap();
            st.store.set_thread_worktree(&t.id, dir.path().to_str().unwrap(), None, None).unwrap();
            let t = st.store.thread(&t.id).unwrap();
            if scoped {
                routine::save(&st, vec![], vec![routine::Grant {
                    scope: routine::scope(&t).unwrap(), tool: "commandExecution".into(), operation: council_permissions::Operation::Test,
                    target: String::new(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
                }]).unwrap();
            }
            let spec = worker_spec(&st, &t).await.unwrap();
            assert_eq!(spec.scoped, scoped);
            worker::spawn(st.clone(), sink, t.id.clone(), spec, Some(t.task.clone())).await.unwrap();
            assert_eq!(wait_status(&st, &t.id, &["failed", "waiting_for_you"]).await, "failed");
            assert_eq!(std::fs::read_to_string(dir.path().join("startup-attempts")).unwrap(), "restricted\n");
            assert!(st.store.thread(&t.id).unwrap().session_id.is_none());
        }
    }

    #[tokio::test]
    async fn codex_worker_steer_interrupt_resume_and_isolation() {
        let (_t, st, sink, _ev, proj) = setup(true);
        let th = start_thread(st.clone(), sink.clone(), new(&proj, &st, BackendKind::Codex, "Write docs")).await.unwrap();
        assert_eq!(th.branch.as_deref(), Some("codex/dm-t1-write-docs"));
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let spec = worker_spec(&st, &st.store.thread(&th.id).unwrap()).await.unwrap();
        assert_eq!(spec.disable_features, ["apps"], "connectors off; shell stays on");
        assert_eq!(spec.disable_mcp, ["rea", "refuse_me"], "not in the shared list, so off");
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
        send(st.clone(), sink.clone(), &th.id, "use tabs", "User").await.unwrap();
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
