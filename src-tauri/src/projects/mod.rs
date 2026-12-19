//! Projects, and threads with one worker each (started by hand in milestone 5; by the coordinator in 6).

pub mod cloud;
pub mod coordinator;
mod dispatch;
pub(crate) mod waiters;
mod approvals;
pub mod files;
pub mod git;
pub mod heartbeat;
pub(crate) mod publication;
pub mod unattended;
pub mod routine;
pub mod status;
pub mod worker;

use crate::backends::{codex, Account, BackendKind, InputMode, LaunchSpec, PermissionProfile, Role};
use crate::chats::Sink;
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
    pub start_rejected: bool,
}

/// Report a status change to the supervisor (coordinator notes, the queue, notifications).
pub fn status_changed(st: &AppState, thread_id: &str, old: &str, new: &str) {
    report_status(st, thread_id, old, new, false);
}

fn report_status(st: &AppState, thread_id: &str, old: &str, new: &str, start_rejected: bool) {
    if old == new {
        return;
    }
    if matches!(new, "idle" | "done" | "stopped") {
        clean_worker_tmp(st, thread_id);
    }
    if let Some(tx) = st.status_tx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let _ = tx.send(StatusChange { thread_id: thread_id.into(), old: old.into(), new: new.into(), start_rejected });
    }
}

fn release_submission(st: &AppState, sink: &Sink, id: &str, token: Option<i64>) -> Result<()> {
    if let Some(token) = token {
        if st.store.release_idle_worker(id, token)? {
            report_status(st, id, "starting", "idle", true);
            emit(sink, id, "status", json!({"status":"idle"}));
        }
    }
    Ok(())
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
        if t.kind != "worker" || st.store.require_dispatch_clear(&id).is_err()
            || !st.store.answer_batch(&id).is_ok_and(|batch| batch.is_empty()) {
            continue;
        }
        let msg = (!t.cloud).then(|| "Council restarted while you were working. Continue where you left off; check `git status` first.".to_string());
        let _guard = st.queue_lock.lock().await;
        let what = match resume_session(st.clone(), sink.clone(), &id, msg).await {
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
        cloud::brief(&project, thread, &house_rules(&st.settings(), thread))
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
    match profile {
        PermissionProfile::EditAndPush => {
            let who = if thread.backend == "codex" { "Built by Codex" } else { "Built by Claude" };
            s.push_str(&format!("- You may push this branch and open a pull request for it with `gh pr create`. The PR body's first line is \"{who}\"; add the label `lane: {}`", thread.backend));
            if let Some(n) = thread.issue {
                s.push_str(&format!(", and say `Part of #{n}` (or `Closes #{n}` if it fully resolves it)"));
            }
            s.push_str(". Never merge, and never add a `cleared` label.\n");
        }
        PermissionProfile::ReadOnly => s.push_str("- This is a read-only task: don't change files.\n- If you're reviewing another worker's branch: resolve its full SHA before review, read `git diff <its base>...<SHA>` and the changed files, run read-only checks, then call Council's `record_review` tool once with that same expected_sha, passed true/false and a short summary (for a fail, exactly what must change).\n"),
        PermissionProfile::EditInWorktree => s.push_str("- Don't run `git push` yourself. When your work is committed and a reviewer has passed it, open the pull request with Council's `open_pr` tool (Council pushes for you). If it hasn't been reviewed yet, say it's ready for review.\n"),
    }
    s.push_str("- Edit files with your file tools, and run shell commands one at a time (no `&&` chains or redirects): each command is checked against your allowed list, and anything else needs the user's approval.\n");
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    if thread.visual {
        s.push_str("- This is graphical work, and the user wants to see it as it goes. Use Council's `share_media` tool (an image, video or GLB/FBX model file's absolute path, a kind and a caption):\n  1. Concept first: before building anything, make concept art (in Tripo when the project uses it; follow the repository's asset docs), share it as kind \"concept\", then call `request_visual_signoff` and wait. Build only from an approved concept; if the user asks for changes, revise and ask again.\n  2. Progress: at each milestone, share a screenshot, render, short video or the model itself (GLB/FBX, with its animations) as kind \"progress\" with a caption saying what changed.\n  3. Finish: share the final look as kind \"final\", get the code review, then call `request_visual_signoff` on the finished work. Your PR can only open after both.\n");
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
    let project = st.store.project(&thread.project_id)?;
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
    let seat = thread.kind != "worker";
    spec.role = if seat { Role::Coordinator } else { Role::Worker };
    spec.profile = if seat { PermissionProfile::ReadOnly } else { profile };
    spec.input = InputMode::Streaming;
    spec.allowlist = s.command_allowlist.clone();
    spec.branch = thread.branch.clone();
    spec.extra_allow = thread.extra_allow.clone();
    spec.system_append = Some(if seat { coordinator::prompt(st, &project, &thread.kind) } else { brief(&project, thread, profile, &house_rules(&s, thread)) });
    let owner = match thread.kind.as_str() {
        "coordinator" => crate::mcp::Owner::Coordinator,
        "reviewer" => crate::mcp::Owner::Reviewer,
        _ => crate::mcp::Owner::Worker,
    };
    spec.mcp = crate::mcp::launch_for(st, owner, &project.id, &thread.id);
    spec.repo_settings = project.worker_tools.repo_settings;
    spec.model = thread.model.clone().or(match account.kind {
        BackendKind::Claude => Some(s.claude_model.clone()),
        BackendKind::Codex => Some(s.codex_model.clone()),
    })
    .filter(|m| !m.is_empty());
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
            let (known, codex_servers) = codex_worker_env(st, &program).await;
            let tools = &project.worker_tools;
            let keep = |f: &str| match f {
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
                .filter(|n| !(tools.codex_browser && browser_backends.contains(&n.as_str())))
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
    if let Some((dev, dir)) = remote {
        let d = crate::devices::get(&dev)?;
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
        spec.remote = Some(crate::backends::RemoteTarget { device: d, cwd: dir, forwards: vec![(fwd, crate::mcp::socket_path(st))] });
    }
    Ok(spec)
}

/// Codex's known feature names and the MCP servers enabled in its own config. Cached per program.
async fn codex_worker_env(st: &AppState, program: &Path) -> (Vec<String>, Vec<String>) {
    if let Some((p, f, m)) = st.codex_worker_env.lock().await.as_ref() {
        if p == program {
            return (f.clone(), m.clone());
        }
    }
    let run = |args: &'static [&'static str]| {
        let program = program.to_path_buf();
        async move {
            tokio::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output().await.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
        }
    };
    let features = codex::parse_feature_names(&run(&["features", "list"]).await);
    let mcp: Vec<String> = serde_json::from_str::<serde_json::Value>(&run(&["mcp", "list", "--json"]).await)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|x| x["enabled"].as_bool().unwrap_or(false))
        .filter_map(|x| x["name"].as_str().map(String::from))
        .collect();
    *st.codex_worker_env.lock().await = Some((program.to_path_buf(), features.clone(), mcp.clone()));
    (features, mcp)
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

/// Create a thread, give it its own worktree (or scratch folder), and start its worker with the task.
pub async fn start_thread(st: Arc<AppState>, sink: Sink, n: NewThread) -> Result<Thread> {
    st.store.require_spawn_clear(&n.project_id)?;
    let project = st.store.project(&n.project_id)?;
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
        return start_cloud_thread(st, sink, &project, &account, thread, &n.created_by).await;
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
                let dir = st.paths.data.join("projects").join(&project.id).join("scratch").join(&thread.id);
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
    // Issue work: claim it on GitHub (labels, assignee, CLAIM comment) when GitHub features are on.
    if let (Some(issue), Some(repo), Some(branch)) = (thread.issue, project.github_repo.clone(), thread.branch.clone()) {
        if st.settings().github_enabled {
            let (st2, sink2, tid, backend, next) = (st.clone(), sink.clone(), thread.id.clone(), account.kind.as_str().to_string(), thread.title.clone());
            tokio::spawn(async move {
                let msg = match crate::github::claim(&st2, &repo, issue, &backend, &branch, &next).await {
                    Ok(()) => format!("Claimed issue #{issue} on GitHub (labels claimed and lane: {backend}, assigned to you, CLAIM comment)."),
                    Err(e) => format!("Couldn't claim issue #{issue} on GitHub: {e:#}"),
                };
                note(&st2, &sink2, &tid, &msg);
            });
        }
    }
    let label = if n.created_by == "user" { st.settings().user_name } else { "Coordinator".into() };
    let it = st.store.add_item(&thread.id, "user", &label, &thread.task, None, None, None)?;
    emit_item(&sink, &it);
    // The cap: extra workers wait in the queue and start when a slot frees.
    let _guard = st.queue_lock.lock().await;
    if !coordinator::admit(&st, &thread, coordinator::Entry::Direct)? {
        st.store.set_thread_kind_status_queued(&thread.id)?;
        note(&st, &sink, &thread.id, &format!("Queued: {} workers are already running (the limit in Settings).", st.settings().max_workers));
        emit(&sink, &thread.id, "status", json!({"status": "queued"}));
        return st.store.thread(&thread.id);
    }
    let spec = worker_spec(&st, &thread).await?;
    worker::spawn(st.clone(), sink, thread.id.clone(), spec, Some(thread.task.clone())).await?;
    st.store.thread(&thread.id)
}

/// A new cloud worker: name its branch, claim its issue, and start the Codex cloud task with its brief.
async fn start_cloud_thread(st: Arc<AppState>, sink: Sink, project: &Project, account: &Account, thread: Thread, created_by: &str) -> Result<Thread> {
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
    if let (Some(issue), Some(repo)) = (thread.issue, project.github_repo.clone()) {
        if st.settings().github_enabled {
            let (st2, sink2, tid, next) = (st.clone(), sink.clone(), thread.id.clone(), thread.title.clone());
            let branch = branch.clone();
            tokio::spawn(async move {
                let msg = match crate::github::claim(&st2, &repo, issue, "codex", &branch, &next).await {
                    Ok(()) => format!("Claimed issue #{issue} on GitHub."),
                    Err(e) => format!("Couldn't claim issue #{issue} on GitHub: {e:#}"),
                };
                note(&st2, &sink2, &tid, &msg);
            });
        }
    }
    let label = if created_by == "user" { st.settings().user_name } else { "Coordinator".into() };
    let it = st.store.add_item(&thread.id, "user", &label, &thread.task, None, None, None)?;
    emit_item(&sink, &it);
    let brief = cloud::brief(project, &thread, &house_rules(&st.settings(), &thread));
    start_cloud(st.clone(), sink, &thread, Some(brief)).await?;
    st.store.thread(&thread.id)
}

/// Start (or reconnect) the cloud task for a cloud thread, with an optional message.
pub async fn start_cloud(st: Arc<AppState>, sink: Sink, thread: &Thread, first: Option<String>) -> Result<()> {
    coordinator::require_slot(&st, thread, coordinator::Entry::Direct)?;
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
    let wt = PathBuf::from(t.worktree_path.clone().context("This worker has no branch")?);
    Ok(git::git(&wt, &["rev-parse", "HEAD"])?.trim().to_string())
}

pub(crate) fn note(st: &AppState, sink: &Sink, thread_id: &str, text: &str) {
    if let Ok(it) = st.store.add_item(thread_id, "system", "Council", text, None, None, None) {
        emit_item(sink, &it);
    }
}

pub async fn is_running(st: &AppState, thread_id: &str) -> bool {
    st.workers.lock().await.contains_key(thread_id)
}

/// Recheck the review after owner confirmation. Never replace the confirmed
/// commit with a newly reviewed one while the prompt was open.
async fn publication_head(st: &AppState, t: &Thread, expected: Option<&str>) -> Result<String> {
    let reviewed = review_gate(st, t).await?;
    publication::require_head(expected.unwrap_or(&reviewed), Some(&reviewed))?;
    Ok(reviewed)
}

pub async fn open_pr(st: &AppState, sink: &Sink, thread_id: &str, title: &str, closes: bool, expected: Option<&str>) -> Result<String> {
    let t = st.store.thread(thread_id)?;
    let reviewed = publication_head(st, &t, expected).await?;
    let project = st.store.project(&t.project_id)?;
    let repo = project.github_repo.context("Set the project's GitHub repo first (Project → Settings)")?;
    let branch = t.branch.as_deref().context("This worker has no branch")?;
    let base = t.base.as_deref().unwrap_or("main");
    crate::github::check_repo(&repo)?;
    publication::worker_branch(branch, base)?;
    let summary = st.store.items(thread_id, None)?.iter().rev().find(|i| i.kind == "assistant").map(|i| i.text.clone()).unwrap_or_default();
    let body = crate::github::pr_body(&t.backend, t.issue, closes, &summary);
    let title = if title.trim().is_empty() { &t.title } else { title.trim() };
    if !t.cloud {
        let wt = t.worktree_path.as_deref().context("Missing worker checkout")?;
        crate::github::push_branch(st, Path::new(wt), branch, base, &reviewed).await?;
    }
    let url = crate::github::open_pr_for_pushed(st, &repo, branch, base, title, &body, &t.backend, &reviewed).await?;
    st.store.set_thread_pr(thread_id, &url)?;
    note(st, sink, thread_id, &format!("Verified draft {url} at {reviewed}. Check its head again before marking ready."));
    emit(sink, thread_id, "status", json!({"status": t.status}));
    Ok(url)
}

pub async fn update_pr(st: &AppState, sink: &Sink, thread_id: &str, url: &str, expected: &str) -> Result<()> {
    let t = st.store.thread(thread_id)?;
    let reviewed = publication_head(st, &t, Some(expected)).await?;
    let repo = st.store.project(&t.project_id)?.github_repo.context("Missing GitHub repo")?;
    let branch = t.branch.as_deref().context("Missing worker branch")?;
    let base = t.base.as_deref().unwrap_or("main");
    crate::github::check_repo(&repo)?;
    publication::worker_branch(branch, base)?;
    if t.pr_url.as_deref() != Some(url) { bail!("Pull request changed during confirmation"); }
    if !t.cloud {
        let wt = t.worktree_path.as_deref().context("Missing worker checkout")?;
        crate::github::push_branch(st, Path::new(wt), branch, base, &reviewed).await?;
    }
    crate::github::verify_publication(st, &repo, branch, base, url, &reviewed, t.cloud).await?;
    note(st, sink, thread_id, &format!("Verified reviewed commit {reviewed} on {url}."));
    Ok(())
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

/// A worker's branch may be pushed by the coordinator or the worker itself only when the latest review
/// passed and covers the branch's current commit, and nothing is left uncommitted.
pub async fn review_gate(st: &AppState, t: &Thread) -> Result<String> {
    let head = current_head(st, t).await?;
    let review = st.store.items(&t.id, None)?.into_iter().rev().find(|i| i.kind == "review");
    let Some(r) = review else { bail!("No review yet: start a read-only reviewer on this branch; it records its verdict with record_review") };
    let d = r.data.clone().unwrap_or_default();
    if d["passed"] != true || d["invalidated"] == true {
        bail!("The latest review failed: {}", r.text);
    }
    if d["commit"].as_str() != Some(head.as_str()) {
        bail!("The branch has new commits since the review passed; it needs a new review");
    }
    publication::verify_review(d["expected_sha"].as_str(), &head)?;
    let branch = t.branch.as_deref().context("Missing worker branch")?;
    let base = t.base.as_deref().unwrap_or("main");
    publication::worker_branch(branch, base)?;
    if d["branch"].as_str().is_some_and(|b| b != branch) { bail!("The reviewed branch changed"); }
    if !t.cloud {
        let wt = t.worktree_path.as_deref().context("Missing worker checkout")?;
        publication::pinned_refspec(Path::new(wt), branch, base, &head)?;
        if git::is_dirty(Path::new(wt))? {
            bail!("The worktree has uncommitted changes. Ask the worker to commit (and get them reviewed) first.");
        }
    }
    if t.visual {
        st.store.require_visual_approval(t, &head)?;
    }
    Ok(head)
}

/// Release a claimed issue: remove the labels and comment where the work stands.
pub async fn release_issue(st: &AppState, sink: &Sink, thread_id: &str, where_: &str) -> Result<()> {
    let t = st.store.thread(thread_id)?;
    let project = st.store.project(&t.project_id)?;
    let (Some(issue), Some(repo)) = (t.issue, project.github_repo) else { bail!("This worker isn't working on a GitHub issue") };
    let where_ = if where_.trim().is_empty() { format!("Work so far is on branch {}.", t.branch.clone().unwrap_or_default()) } else { where_.to_string() };
    crate::github::release(st, &repo, issue, &t.backend, &where_).await?;
    note(st, sink, thread_id, &format!("Released issue #{issue} on GitHub."));
    Ok(())
}

pub(crate) async fn command(st: &AppState, thread_id: &str, cmd: Cmd) -> Result<()> {
    let w = st.workers.lock().await;
    let tx = w.get(thread_id).context("This worker isn't running")?;
    tx.send(cmd).map_err(|_| anyhow::anyhow!("This worker has stopped"))
}

/// A message from the user (or the coordinator) to the worker. Starts the session again if needed.
pub async fn send(st: Arc<AppState>, sink: Sink, thread_id: &str, text: &str, from: &str) -> Result<()> {
    crate::chats::validate_prompt(text)?;
    let _guard = st.queue_lock.lock().await;
    let thread = st.store.thread(thread_id)?;
    coordinator::require_available(&thread)?;
    // A running process is not permission to bypass a project or manual hold.
    coordinator::require_slot(&st, &thread, coordinator::Entry::Direct)?;
    if thread.status == "done" {
        bail!("This thread is marked done; resume it first");
    }
    let labelled = if from == "Coordinator" { format!("[Coordinator]: {text}") } else { text.to_string() };
    let receipt = if thread.cloud {
        if is_running(&st, thread_id).await {
            command(&st, thread_id, Cmd::Send(labelled)).await?;
        } else {
            start_cloud(st.clone(), sink.clone(), &thread, Some(labelled)).await?;
        }
        None
    } else {
        let running = is_running(&st, thread_id).await;
        let reservation = if running && thread.kind == "worker" && thread.status == "idle" {
            Some(st.store.reserve_idle_worker(thread_id)?)
        } else {
            None
        };
        let (cmd, receipt) = if thread.backend == "claude" {
            let (reply, written) = tokio::sync::oneshot::channel();
            (Cmd::Submit { text: labelled, reply, reservation }, Some(written))
        } else {
            (Cmd::Send(labelled), None)
        };
        if running {
            if let Err(err) = command(&st, thread_id, cmd).await {
                release_submission(&st, &sink, thread_id, reservation)?;
                return Err(err);
            }
        } else {
            let spec = worker_spec(&st, &thread).await?;
            worker::spawn_command(st.clone(), sink.clone(), thread_id.to_string(), spec, Some(cmd)).await?;
        }
        receipt
    };
    // Dispatch must acquire this same lock to claim capacity. A mailbox
    // enqueue alone does not mean Claude received the prompt.
    drop(_guard);
    if let Some(written) = receipt {
        written.await.context("Worker stopped before confirming message delivery")??;
    }
    let it = st.store.add_item(thread_id, "user", from, text, None, None, None)?;
    emit_item(&sink, &it);
    if from != "Coordinator" && from != "Council" && thread.kind == "worker" {
        let short: String = text.chars().take(300).collect();
        coordinator::note(&st, &sink, &thread.project_id, format!("[Council] The user wrote to thread {} \"{}\": {short}", thread.number, thread.title)).await;
    }
    Ok(())
}

pub async fn answer(st: &AppState, thread_id: &str, item_id: &str, allow: bool, remember: bool) -> Result<()> {
    st.store.require_open_request(thread_id, item_id)?;
    let (reply, result) = tokio::sync::oneshot::channel();
    command(st, thread_id, Cmd::Answer { item_id: item_id.to_string(), allow, remember, reply }).await?;
    result.await.context("Worker stopped before answering the request")?
}

pub async fn interrupt(st: &AppState, thread_id: &str) -> Result<()> {
    // Persist before enqueueing: a concurrent idle event or restart must
    // not race the user and redispatch the interrupted delivery.
    if !st.store.thread(thread_id)?.cloud && is_running(st, thread_id).await {
        waiters::cancel(st, thread_id, true).await?;
    }
    command(st, thread_id, Cmd::Interrupt).await
}

pub async fn stop(st: &AppState, thread_id: &str) -> Result<()> {
    waiters::cancel(st, thread_id, false).await?;
    command(st, thread_id, Cmd::Stop).await
}

async fn stop_and_wait(st: &AppState, thread_id: &str) {
    if stop(st, thread_id).await.is_ok() {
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
    let _guard = st.queue_lock.lock().await;
    coordinator::require_slot(&st, &st.store.thread(thread_id)?, coordinator::Entry::Resume)?;
    if is_running(&st, thread_id).await {
        if !st.store.delivery_paused(thread_id)? || st.store.thread(thread_id)?.status != "idle" || message.is_some() {
            bail!("This worker is already running");
        }
        st.store.set_delivery_paused(thread_id, false)?;
        emit(&sink, thread_id, "status", json!({"status":"idle"}));
        return command(&st, thread_id, Cmd::PendingAnswers).await;
    }
    st.store.set_delivery_paused(thread_id, false)?;
    resume_session(st.clone(), sink, thread_id, message).await
}

async fn resume_session(st: Arc<AppState>, sink: Sink, thread_id: &str, message: Option<String>) -> Result<()> {
    coordinator::require_slot(&st, &st.store.thread(thread_id)?, coordinator::Entry::Direct)?;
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
            (None, None) => Some(cloud::brief(&st.store.project(&thread.project_id)?, &thread, &house_rules(&st.settings(), &thread))),
        };
        return start_cloud(st.clone(), sink, &thread, first).await;
    }
    let spec = worker_spec(&st, &thread).await?;
    worker::spawn(st.clone(), sink, thread_id.to_string(), spec, msg).await
}

/// Sessions don't carry across accounts or CLIs, so switching starts a fresh session with a handoff.
pub async fn switch(st: Arc<AppState>, sink: Sink, thread_id: &str, account_id: &str, model: Option<String>) -> Result<()> {
    coordinator::require_slot(&st, &st.store.thread(thread_id)?, coordinator::Entry::Direct)?;
    let account = st.store.account(account_id)?;
    if st.store.thread(thread_id)?.cloud {
        bail!("A cloud worker can't move to another account; start a new one from its branch instead");
    }
    // The exiting worker can itself be waiting for the scheduler lock.
    stop_and_wait(&st, thread_id).await;
    let _guard = st.queue_lock.lock().await;
    let thread = st.store.thread(thread_id)?;
    coordinator::require_slot(&st, &thread, coordinator::Entry::Direct)?;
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
    if thread.backend != "claude" {
        bail!("Only Claude workers deny actions without asking");
    }
    coordinator::require_slot(&st, &thread, coordinator::Entry::Direct)?;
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
    pub delivery_paused: bool,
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
    Ok(ThreadView { delivery_paused: st.store.delivery_paused(thread_id)?, items: st.store.items(thread_id, None)?, running: is_running(st, thread_id).await, thread, dirty, delivery })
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

    #[tokio::test]
    async fn codex_interrupt_before_id_targets_only_pending_start() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id,"Task","Task","codex","a",None,"read_only","user").unwrap();
        worker::pre_id_interrupt(&st,&sink,&t.id).await;
    }

    #[tokio::test]
    async fn coordinator_message_cannot_restart_held_local_or_cloud_worker() {
        let (_dir, st, sink, _, p) = setup(false);
        for cloud in [false, true] {
            let t = st.store.create_thread(&p.id, "Held", "Task", "codex", "a", None, "read_only", "user").unwrap();
            if cloud { st.store.set_thread_cloud(&t.id, None, "worker", "main").unwrap(); }
            st.store.add_item(&t.id, "approval", "Bash", "Run?", None, Some("open"), None).unwrap();
            st.store.mark_threads_interrupted().unwrap();
            let err = send(st.clone(), sink.clone(), &t.id, "Continue", "Coordinator").await.unwrap_err();
            assert!(err.to_string().contains("owner review"));
            assert_eq!(st.store.thread(&t.id).unwrap().status, "stopped");
            assert!(!st.store.items(&t.id, None).unwrap().iter().any(|i| i.kind == "user"));
        }
    }

    #[tokio::test]
    async fn acknowledgment_cannot_wake_stopped_or_failed_recipient() {
        let (_dir, st, sink, _, p) = setup(false);
        for status in ["stopped", "failed"] {
            let t = st.store.create_thread(&p.id, "Held", "Task", "codex", "a", None, "read_only", "user").unwrap();
            let q = st.store.add_decision(&p.id, &t.id, "Worker", "Which?", &[], None).unwrap();
            st.store.add_item(&t.id, "approval", "Bash", "Run?", None, Some("open"), None).unwrap();
            let review = st.store.close_open_approvals(&t.id).unwrap().unwrap();
            st.store.set_thread_status(&t.id, status, None).unwrap();
            st.store.answer_decision(&q.id, "Red").unwrap();
            st.store.route_answer(&t.id, &q.id, false).unwrap();
            st.store.answer_decision(&review.id, "Reviewed").unwrap();
            for _ in 0..2 {
                assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
                coordinator::wake_answers(&st, &sink, &t.id, true).await.unwrap();
                assert!(st.store.require_dispatch_clear(&t.id).is_err());
                assert_eq!(st.store.thread(&t.id).unwrap().status, status);
            }
            st.store.set_delivery_paused(&t.id, false).unwrap();
            assert!(st.store.answer_batch(&t.id).unwrap()[0].text.ends_with("Red"));
        }
    }

    #[tokio::test]
    async fn project_hold_blocks_sibling_recovery_messages_and_answer_wakes() {
        let (_dir, st, sink, _, p) = setup(false);
        let make = |name| st.store.create_thread(&p.id,name,name,"codex","a",None,"read_only","user").unwrap();
        let owner = make("Owner");
        let local = make("Local");
        let cloud = make("Cloud");
        st.store.set_thread_cloud(&cloud.id,None,"worker","main").unwrap();
        let independent = st.store.create_project(&crate::store::ProjectInput {name:"Other".into(), short:"other".into(), ..Default::default()}).unwrap();
        let free = st.store.create_thread(&independent.id,"Free","Free","codex","a",None,"read_only","user").unwrap();
        st.store.add_item(&owner.id,"approval","Bash","Run?",None,Some("open"),None).unwrap();
        for t in [&local,&cloud] {
            let d = st.store.add_decision(&p.id,&t.id,"Worker","Which?",&[],None).unwrap();
            st.store.answer_decision(&d.id,"Red").unwrap();
            st.store.route_answer(&t.id,&d.id,false).unwrap();
        }
        assert_eq!(st.store.mark_threads_interrupted().unwrap(),[free.id]);
        for t in [&local,&cloud] {
            assert!(send(st.clone(),sink.clone(),&t.id,"Continue","Coordinator").await.is_err());
            coordinator::wake_answers(&st,&sink,&t.id,true).await.unwrap();
            assert!(st.store.require_dispatch_clear(&t.id).is_err());
            assert_eq!(st.store.thread(&t.id).unwrap().status,"stopped");
            assert!(!st.store.items(&t.id,None).unwrap().iter().any(|i|i.kind=="user"));
        }
        let review = st.store.open_decisions().unwrap().pop().unwrap();
        st.store.answer_decision(&review.id,"Reviewed").unwrap();
        for t in [&local,&cloud] {
            st.store.require_dispatch_clear(&t.id).unwrap();
            assert_eq!(st.store.answer_batch(&t.id).unwrap().len(),1);
        }
    }

    #[tokio::test]
    async fn terminated_limited_seat_switches_only_to_available_destination() {
        let (_dir, st, sink, _, mut p) = setup(false);
        let old = st.store.add_account(BackendKind::Claude, "Previous", Some(std::path::Path::new("fixture-old"))).unwrap();
        let new = st.store.add_account(BackendKind::Claude, "Replacement", Some(std::path::Path::new("fixture-new"))).unwrap();
        crate::chats::set_limit(&st, &sink, &old.id, true, None);
        for kind in ["coordinator", "reviewer"] {
            let t = st.store.create_thread_kind(&p.id,"Seat","Chat","claude",&old.id,None,"read_only","user",kind).unwrap();
            st.store.set_thread_session(&t.id,Some("old-session")).unwrap();
            st.store.set_thread_status(&t.id,"usage_limit",None).unwrap();
            if kind == "coordinator" { p.coordinator_account_id = Some(new.id.clone()); }
            else { p.reviewer_account_id = Some(new.id.clone()); }
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(t.id.clone(),tx);
            assert!(coordinator::destination(&st,&p,kind).is_err());
            assert_eq!(st.store.thread(&t.id).unwrap().account_id.as_ref(), Some(&old.id));
            assert!(rx.try_recv().is_err());
            st.workers.lock().await.remove(&t.id);
            crate::chats::set_limit(&st,&sink,&new.id,true,None);
            assert!(coordinator::destination(&st,&p,kind).is_err());
            assert_eq!(st.store.thread(&t.id).unwrap().session_id.as_deref(),Some("old-session"));
            crate::chats::set_limit(&st,&sink,&new.id,false,None);
            let selected = coordinator::destination(&st,&p,kind).unwrap();
            assert_eq!(selected.account_id.as_ref(),Some(&new.id));
            assert_eq!(selected.status,"stopped");
            assert!(selected.session_id.is_none());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(t.id.clone(),tx);
            assert!(coordinator::deliver(&st,&sink,&t,"user","Owner","Stale","Stale",None).await.is_err());
            assert!(rx.try_recv().is_err());
            let submit = || coordinator::deliver(&st,&sink,&selected,"user","Owner","Follow up","Follow up",None);
            let (result, ()) = tokio::join!(submit(),worker::seat_reply(&st,&sink,&t.id,&mut rx,false));
            result.unwrap();
        }
    }

    #[tokio::test]
    async fn claude_usage_limit_before_or_during_chat_send_rejects_without_submission() {
        for behind_turn in [false, true] {
            let (_dir, st, sink, _, p) = setup(false);
            let t = st.store.create_thread_kind(&p.id,"Seat","Chat","claude","a",None,"read_only","user","coordinator").unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(t.id.clone(),tx);
            let submit = || coordinator::deliver(&st,&sink,&t,"user","Owner","Draft","Draft",None);
            let (result, ()) = tokio::join!(submit(),worker::limited_seat(&st,&sink,&t.id,&mut rx,behind_turn));
            assert!(result.unwrap_err().to_string().contains("usage limit"));
            assert_eq!(st.store.thread(&t.id).unwrap().status,"usage_limit");
            assert!(submit().await.unwrap_err().to_string().contains("usage limit"));
            assert!(rx.try_recv().is_err());
            assert!(st.store.items(&t.id,None).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn coordinator_interrupt_rejects_unaccepted_chat_without_recording_or_clearing_holds() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread_kind(&p.id,"Seat","Chat","claude","a",None,"read_only","user","coordinator").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(),tx);
        let submit = || coordinator::deliver(&st,&sink,&t,"user","Owner","Follow up","Follow up",None);
        let (result, ()) = tokio::join!(submit(),worker::seat_reply(&st,&sink,&t.id,&mut rx,true));
        assert!(result.unwrap_err().to_string().contains("Interruption"));
        interrupt(&st,&t.id).await.unwrap();
        assert!(matches!(rx.try_recv(),Ok(Cmd::Interrupt)));
        assert!(submit().await.is_err());
        st.store.set_thread_status(&t.id,"idle",None).unwrap();
        assert!(submit().await.is_err());
        let d = st.store.add_decision(&p.id,&t.id,"Coordinator","Proceed?",&[],None).unwrap();
        assert!(resume(st.clone(),sink.clone(),&t.id,None).await.is_err());
        assert!(st.store.delivery_paused(&t.id).unwrap());
        assert!(st.store.items(&t.id,None).unwrap().is_empty() && rx.try_recv().is_err());
        st.store.answer_decision(&d.id,"Yes").unwrap();
        resume(st.clone(),sink.clone(),&t.id,None).await.unwrap();
        assert!(matches!(rx.try_recv(),Ok(Cmd::PendingAnswers)));
        let (result, ()) = tokio::join!(submit(),worker::seat_reply(&st,&sink,&t.id,&mut rx,false));
        result.unwrap();
        let items = st.store.items(&t.id,None).unwrap();
        assert_eq!(items.iter().filter(|i| i.kind=="user" && i.text=="Follow up").count(),1);
    }

    #[tokio::test]
    async fn stalled_heartbeat_and_answer_pipes_allow_unrelated_launches_without_overbooking() {
        for answers in [false, true] {
            let (_dir, st, sink, _, p) = setup(false);
            st.settings.write().unwrap().max_workers = if answers { 2 } else { 1 };
            let kind = if answers { "worker" } else { "coordinator" };
            let recipient = st.store.create_thread_kind(&p.id,"Recipient","Task","claude","a",None,"read_only","user",kind).unwrap();
            st.store.set_thread_status(&recipient.id,"idle",None).unwrap();
            if answers {
                let d = st.store.add_decision(&p.id,&recipient.id,"Worker","Which?",&[],None).unwrap();
                st.store.answer_decision(&d.id,"Pending").unwrap();
                st.store.route_answer(&recipient.id,&d.id,false).unwrap();
            } else {
                st.store.queue_heartbeat(&recipient.id,"stall:test","Check progress",1).unwrap().unwrap();
            }
            for task in ["Next", "Later"] {
                let t = st.store.create_thread(&p.id,task,task,"claude","a",None,"read_only","user").unwrap();
                st.store.set_thread_kind_status_queued(&t.id).unwrap();
            }
            let (log, mut starts) = tokio::sync::mpsc::unbounded_channel();
            coordinator::TEST_LAUNCH.scope(log, async {
                worker::stalled_pipe(&st,&sink,&recipient.id,answers).await;
                assert!(starts.try_recv().is_ok());
                assert!(starts.try_recv().is_err());
                assert_eq!(st.store.queued_threads().unwrap().len(),1);
                let pending = if answers { st.store.answer_batch(&recipient.id) }
                    else { st.store.heartbeat_batch(&recipient.id,2) };
                assert_eq!(pending.unwrap().len(),1);
            }).await;
        }
    }

    #[tokio::test]
    async fn rejected_codex_start_advances_queue_outside_window_without_answer_retry_loop() {
        for error in [true, false] {
            let (_dir, st, sink, _, p) = setup(false);
            st.settings.write().unwrap().max_workers = 1;
            assert!(!unattended::active(&st));
            let make = |name| st.store.create_thread(&p.id,name,name,"codex","a",None,"read_only","user").unwrap();
            let t = make("Active");
            let queued = make("Next");
            st.store.set_thread_kind_status_queued(&queued.id).unwrap();
            st.store.set_thread_status(&t.id,"idle",None).unwrap();
            let d = st.store.add_decision(&p.id,&t.id,"Worker","Which?",&[],None).unwrap();
            st.store.answer_decision(&d.id,"Pending").unwrap();
            st.store.route_answer(&t.id,&d.id,false).unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(t.id.clone(),tx);
            let (events, mut changes) = tokio::sync::mpsc::unbounded_channel();
            *st.status_tx.lock().unwrap() = Some(events);
            worker::reject_start(&st,&sink,&t.id,error).await;
            assert_eq!(changes.try_recv().unwrap().new,"working");
            let released = changes.try_recv().unwrap();
            assert!(released.start_rejected && released.old == "working" && released.new == "idle");
            assert!(changes.try_recv().is_err());
            let (log, mut starts) = tokio::sync::mpsc::unbounded_channel();
            coordinator::TEST_LAUNCH.scope(log, async {
                coordinator::on_status(&st,&sink,&released).await;
                let (next, task, _rx) = starts.try_recv().unwrap();
                assert_eq!(next,queued.id);
                assert_eq!(task.as_deref(),Some("Next"));
                assert!(starts.try_recv().is_err());
                assert!(rx.try_recv().is_err());
                assert_eq!(st.store.answer_batch(&t.id).unwrap().len(),1);
                st.store.set_thread_status(&next,"idle",None).unwrap();
                coordinator::start_queued(&st,&sink).await;
                assert!(rx.try_recv().is_err());
                coordinator::wake_answers(&st,&sink,&t.id,false).await.unwrap();
                assert!(matches!(rx.try_recv(),Ok(Cmd::PendingAnswers)));
                assert!(rx.try_recv().is_err());
            }).await;
        }
    }

    #[tokio::test]
    async fn hold_after_reservation_rejects_without_dispatch_and_advances_independent_queue() {
        let (_dir, st, sink, _, p) = setup(false);
        st.settings.write().unwrap().max_workers = 1;
        let t = st.store.create_thread(&p.id,"Idle","Task","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_status(&t.id,"idle",None).unwrap();
        let other = st.store.create_project(&crate::store::ProjectInput {
            name:"Independent".into(), short:"independent".into(), ..Default::default()
        }).unwrap();
        let next = st.store.create_thread(&other.id,"Next","Independent task","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_kind_status_queued(&next.id).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(),tx);
        let (events, mut changes) = tokio::sync::mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(events);
        let pending = send(st.clone(),sink.clone(),&t.id,"Keep this draft","Owner");
        tokio::pin!(pending);
        tokio::select! {
            biased;
            result = &mut pending => panic!("premature receipt: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(st.store.thread(&t.id).unwrap().status,"starting");
        // Only a sibling has an unanswered question. The project gate
        // closes after the mailbox accepts the command, before consumption.
        let sibling = st.store.create_thread(&p.id,"Sibling","Review","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_status(&sibling.id,"stopped",None).unwrap();
        let hold = st.store.add_decision(&p.id,&sibling.id,"Worker","Proceed?",&[],None).unwrap();
        let (log, mut starts) = tokio::sync::mpsc::unbounded_channel();
        coordinator::TEST_LAUNCH.scope(log, async {
            coordinator::start_queued(&st,&sink).await;
            assert!(starts.try_recv().is_err());
            worker::reject_held_submission(&st,&sink,&t.id,rx).await;
            assert!(pending.await.unwrap_err().to_string().contains("owner review"));
            assert_eq!(st.store.thread(&t.id).unwrap().status,"idle");
            assert!(st.store.items(&t.id,None).unwrap().is_empty());
            let released = changes.try_recv().unwrap();
            assert!(released.start_rejected && released.old == "starting" && released.new == "idle");
            coordinator::on_status(&st,&sink,&released).await;
            let (id, task, _rx) = starts.try_recv().unwrap();
            assert_eq!(id,next.id);
            assert_eq!(task.as_deref(),Some("Independent task"));
            assert!(starts.try_recv().is_err() && changes.try_recv().is_err());
            assert_eq!(coordinator::running_workers(&st,None),1);
            assert!(st.store.project_held(&p.id).unwrap());
            assert!(st.store.decision(&hold.id).unwrap().answer.is_none());
        }).await;
    }

    #[tokio::test]
    async fn stale_submission_cannot_release_newer_work_or_another_reservation() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id,"Idle","Task","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_status(&t.id,"idle",None).unwrap();
        let first = st.store.reserve_idle_worker(&t.id).unwrap();
        st.store.set_thread_status(&t.id,"working",None).unwrap();
        release_submission(&st,&sink,&t.id,Some(first)).unwrap();
        assert_eq!(st.store.thread(&t.id).unwrap().status,"working");
        st.store.set_thread_status(&t.id,"idle",None).unwrap();
        let second = st.store.reserve_idle_worker(&t.id).unwrap();
        release_submission(&st,&sink,&t.id,Some(first)).unwrap();
        assert_eq!(st.store.thread(&t.id).unwrap().status,"starting");
        assert!(st.store.release_idle_worker(&t.id,second).unwrap());
        assert!(!st.store.release_idle_worker(&t.id,second).unwrap());
    }

    #[tokio::test]
    async fn ordinary_claude_worker_reports_limit_during_queued_send_without_false_submission() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id,"Worker","Task","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_status(&t.id,"working",None).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), tx);
        let submit = || send(st.clone(),sink.clone(),&t.id,"Keep this draft","Owner");
        let (result, ()) = tokio::join!(submit(),worker::limited_seat(&st,&sink,&t.id,&mut rx,true));
        assert!(result.unwrap_err().to_string().contains("usage limit"));
        assert!(st.store.items(&t.id,None).unwrap().is_empty());
        assert!(rx.try_recv().is_err());
        assert!(st.queue_lock.try_lock().is_ok());
    }

    #[tokio::test]
    async fn delayed_claude_messages_keep_single_slot_until_second_turn_interrupted() {
        let (_dir, st, sink, _, p) = setup(false);
        st.settings.write().unwrap().max_workers = 1;
        let make = |name| st.store.create_thread(&p.id,name,name,"claude","a",None,"read_only","user").unwrap();
        let t = make("Active");
        let queued = make("Next");
        st.store.set_thread_kind_status_queued(&queued.id).unwrap();
        st.store.set_thread_status(&t.id,"working",None).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(),tx);
        let one = send(st.clone(),sink.clone(),&t.id,"one","Coordinator");
        let two = send(st.clone(),sink.clone(),&t.id,"two","Coordinator");
        tokio::pin!(one, two);
        tokio::select! {
            biased;
            r = &mut one => panic!("premature acknowledgment: {r:?}"),
            r = &mut two => panic!("premature acknowledgment: {r:?}"),
            _ = std::future::ready(()) => {}
        }
        assert!(st.store.items(&t.id,None).unwrap().is_empty());
        st.store.set_thread_status(&t.id,"idle",None).unwrap();
        let (log, mut starts) = tokio::sync::mpsc::unbounded_channel();
        coordinator::TEST_LAUNCH.scope(log, async {
            coordinator::start_queued(&st,&sink).await;
            let (id, first, _rx) = starts.try_recv().unwrap();
            assert_eq!(id, queued.id);
            assert_eq!(first.as_deref(), Some("Next"));
            worker::delayed_message(&st,&sink,&t.id,&id,rx).await;
            one.await.unwrap();
            two.await.unwrap();
            assert_eq!(st.store.items(&t.id,None).unwrap().len(), 2);
            let (_, task, _rx) = starts.try_recv().unwrap();
            assert_eq!(task.as_deref(), Some("Next task"));
            assert!(starts.try_recv().is_err());
        }).await;
    }

    #[tokio::test]
    async fn claude_interrupt_before_first_submission_settles_and_resume_delivers_pending_answer() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id,"Task","Canceled task","claude","a",None,"read_only","user").unwrap();
        let d = st.store.add_decision(&p.id,&t.id,"Worker","Which?",&[],None).unwrap();
        st.store.answer_decision(&d.id,"Pending answer").unwrap();
        st.store.route_answer(&t.id,&d.id,false).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(Cmd::Send(t.task.clone())).unwrap();
        st.workers.lock().await.insert(t.id.clone(),tx);
        interrupt(&st,&t.id).await.unwrap();
        worker::cancel_first_claude(&st,&sink,&t.id,rx).await;
    }

    #[tokio::test]
    async fn interrupted_waiter_keeps_late_answer_until_resume_and_cannot_restore_working() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id,"Task","Task","claude","a",None,"read_only","user").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), tx);
        let d = st.store.add_decision(&p.id,&t.id,"Worker","Which?",&[],None).unwrap();
        let (_, waiter) = waiters::register(&st,&t.id,&d.id).await.unwrap().unwrap();
        interrupt(&st,&t.id).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Interrupt)));
        st.store.set_thread_status(&t.id,"idle",None).unwrap();
        coordinator::answer_decision(st.clone(),sink.clone(),&d.id,"Late").await.unwrap();
        assert!(waiter.await.is_err());
        assert!(rx.try_recv().is_err());
        assert_eq!(st.store.answer_recipients().unwrap(),[t.id.clone()]);
        resume(st.clone(),sink.clone(),&t.id,None).await.unwrap();
        assert!(!waiters::finish(&st,&t.id,&d.id).await.unwrap());
        assert_eq!(st.store.thread(&t.id).unwrap().status,"idle");
        let id = t.id;
        let wire = worker::capture_answer_turn(&st,&sink,&id,rx).await;
        assert_eq!(String::from_utf8(wire).unwrap().matches("Late").count(),1);
        assert!(st.store.answer_recipients().unwrap().is_empty());
    }

    #[tokio::test]
    async fn interrupt_blocks_idle_and_monitor_commands_until_explicit_resume() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id, "Task", "Task", "codex", "a", None, "read_only", "user").unwrap();
        let d = st.store.add_decision(&p.id, &t.id, "Worker", "Which?", &[], None).unwrap();
        st.store.answer_decision(&d.id, "Red").unwrap();
        st.store.route_answer(&t.id, &d.id, false).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), tx);
        st.store.set_thread_status(&t.id, "working", None).unwrap();
        interrupt(&st, &t.id).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Interrupt)));
        st.store.set_thread_status(&t.id, "idle", None).unwrap();
        let change = StatusChange { start_rejected: false, thread_id: t.id.clone(), old: "working".into(), new: "idle".into() };
        coordinator::on_status(&st, &sink, &change).await;
        coordinator::wake_answers(&st, &sink, &t.id, true).await.unwrap();
        assert!(rx.try_recv().is_err());
        resume(st.clone(), sink, &t.id, None).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::PendingAnswers)));
        assert!(rx.try_recv().is_err());
        assert_eq!(st.store.answer_batch(&t.id).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stale_approval_clicks_never_reach_the_replacement_session() {
        let (_dir, st, _, _, p) = setup(false);
        let t = st.store.create_thread(&p.id, "Worker", "Task", "codex", "a", None, "read_only", "user").unwrap();
        let card = st.store.add_item(&t.id, "approval", "Bash", "Run?", None, Some("open"), None).unwrap();
        st.store.expire_approvals(&t.id).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), tx);
        for (allow, remember) in [(true, false), (true, true), (false, false)] {
            let err = answer(&st, &t.id, &card.id, allow, remember).await.unwrap_err();
            assert!(err.to_string().contains("isn't open"));
        }
        assert!(rx.try_recv().is_err());
        assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("expired"));
    }

    #[tokio::test]
    async fn direct_messages_cannot_steer_held_or_interrupted_running_workers() {
        let (_dir, st, sink, _, p) = setup(false);
        let make = |name| st.store.create_thread(&p.id, name, name, "codex", "a", None, "read_only", "user").unwrap();
        let sibling = make("Sibling");
        let t = make("Running");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), tx);
        st.store.set_thread_status(&t.id, "working", None).unwrap();
        let d = st.store.add_decision(&p.id, &sibling.id, "Worker", "Proceed?", &[], None).unwrap();
        for sender in ["Owner", "Coordinator", "Council"] {
            assert!(send(st.clone(), sink.clone(), &t.id, "Continue", sender).await.is_err());
        }
        st.store.answer_decision(&d.id, "Yes").unwrap();
        st.store.set_delivery_paused(&t.id, true).unwrap();
        assert!(send(st.clone(), sink, &t.id, "Continue", "Owner").await.is_err());
        assert!(st.store.items(&t.id, None).unwrap().is_empty());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn review_releases_stopped_sibling_once_without_waking_interrupted_recipient() {
        let (_dir, st, sink, _, p) = setup(false);
        let make = |name| st.store.create_thread(&p.id, name, name, "claude", "a", None, "read_only", "user").unwrap();
        let held = make("Interrupted");
        let sibling = make("Sibling");
        st.store.add_item(&held.id, "approval", "Bash", "Run?", None, Some("open"), None).unwrap();
        for t in [&held, &sibling] {
            let q = st.store.add_decision(&p.id, &t.id, "Worker", "Which?", &[], None).unwrap();
            st.store.answer_decision(&q.id, &t.title).unwrap();
            st.store.route_answer(&t.id, &q.id, false).unwrap();
        }
        assert!(st.store.mark_threads_interrupted().unwrap().is_empty());
        let review = st.store.open_decisions().unwrap().pop().unwrap();
        let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
        coordinator::TEST_LAUNCH.scope(tx, async {
            coordinator::wake_answers(&st, &sink, &sibling.id, true).await.unwrap();
            assert!(starts.try_recv().is_err());
            coordinator::answer_decision(st.clone(), sink.clone(), &review.id, "Reviewed").await.unwrap();
            let (id, first, rx) = starts.try_recv().unwrap();
            // A second poll races the launch before the worker reads the first wake.
            coordinator::wake_project_answers(&st, &sink, &p.id, None).await;
            assert_eq!(id,sibling.id);
            assert!(first.is_none());
            let wire = worker::capture_answer_turn(&st,&sink,&id,rx).await;
            let line: serde_json::Value = serde_json::from_slice(&wire).unwrap();
            let body = line["message"]["content"].as_str().unwrap();
            assert_eq!(body.matches("Sibling").count(),1);
            assert!(!body.contains("Interrupted"));
            coordinator::wake_project_answers(&st,&sink,&p.id,None).await;
            assert!(starts.try_recv().is_err());
            assert!(st.store.answer_batch(&id).unwrap().is_empty());
            assert_eq!(st.store.answer_recipients().unwrap(),[held.id.clone()]);
            assert!(st.store.delivery_paused(&held.id).unwrap());
            assert_eq!(st.store.thread(&held.id).unwrap().status,"stopped");
        }).await;
    }

    #[tokio::test]
    async fn queued_resume_rejected_even_with_free_slot_and_no_hold() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id,"Queued","Original","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_kind_status_queued(&t.id).unwrap();
        assert!(!st.store.project_held(&p.id).unwrap());
        assert_eq!(coordinator::running_workers(&st,None),0);
        assert!(resume(st.clone(),sink.clone(),&t.id,None).await.is_err());
        assert!(send(st.clone(),sink.clone(),&t.id,"Replace","Owner").await.is_err());
        assert!(st.store.items(&t.id,None).unwrap().is_empty());
        let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
        coordinator::TEST_LAUNCH.scope(tx,coordinator::start_queued(&st,&sink)).await;
        let (id, first, _) = starts.try_recv().unwrap();
        assert_eq!(id,t.id);
        assert_eq!(first.as_deref(),Some("Original"));
    }

    #[tokio::test]
    async fn single_slot_preserves_queued_task_then_delivers_sibling_once() {
        let (_dir, st, sink, _, p) = setup(false);
        st.settings.write().unwrap().max_workers = 1;
        let make = |name| st.store.create_thread(&p.id,name,name,"claude","a",None,"read_only","user").unwrap();
        let held = make("Interrupted");
        let sibling = make("Sibling");
        let queued = make("Original task");
        st.store.set_thread_kind_status_queued(&queued.id).unwrap();
        st.store.add_item(&held.id,"approval","Bash","Run?",None,Some("open"),None).unwrap();
        let q = st.store.add_decision(&p.id,&sibling.id,"Worker","Which?",&[],None).unwrap();
        st.store.answer_decision(&q.id,"Blue").unwrap();
        st.store.route_answer(&sibling.id,&q.id,false).unwrap();
        st.store.mark_threads_interrupted().unwrap();
        let review = st.store.open_decisions().unwrap().pop().unwrap();
        let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
        coordinator::TEST_LAUNCH.scope(tx, async {
            for msg in [None, Some("Replace".into())] {
                let err = resume(st.clone(),sink.clone(),&queued.id,msg).await.unwrap_err();
                assert!(err.to_string().contains("queue"));
            }
            assert_eq!(st.store.thread(&queued.id).unwrap().status,"queued");
            assert!(st.store.items(&queued.id,None).unwrap().is_empty());
            coordinator::answer_decision(st.clone(),sink.clone(),&review.id,"Reviewed").await.unwrap();
            let (first, task, _rx) = starts.try_recv().unwrap();
            assert_eq!(first,queued.id);
            assert_eq!(task.as_deref(),Some("Original task"));
            assert!(resume(st.clone(),sink.clone(),&sibling.id,None).await.is_err());
            coordinator::wake_project_answers(&st,&sink,&p.id,None).await;
            assert!(starts.try_recv().is_err());
            assert_eq!(coordinator::running_workers(&st,None),1);
            st.store.set_delivery_paused(&first,true).unwrap();
            st.store.set_thread_status(&first,"idle",None).unwrap();
            let change = StatusChange{start_rejected:false,thread_id:first,old:"working".into(),new:"idle".into()};
            coordinator::on_status(&st,&sink,&change).await;
            coordinator::start_queued(&st,&sink).await;
            let (id, task, rx) = starts.try_recv().unwrap();
            assert_eq!(id,sibling.id);
            assert!(task.is_none() && starts.try_recv().is_err());
            assert_eq!(coordinator::running_workers(&st,None),1);
            let wire = worker::capture_answer_turn(&st,&sink,&id,rx).await;
            assert_eq!(String::from_utf8(wire).unwrap().matches("Blue").count(),1);
            assert!(st.store.answer_recipients().unwrap().is_empty());
        }).await;
    }

    #[tokio::test]
    async fn paused_idle_advances_independent_queue_once_outside_window() {
        let (_dir, st, sink, _, p) = setup(false);
        let active = st.store.create_thread(&p.id,"Active","Task","claude","a",None,"read_only","user").unwrap();
        let other = st.store.create_project(&crate::store::ProjectInput{name:"Other".into(),short:"other".into(),..Default::default()}).unwrap();
        let queued = st.store.create_thread(&other.id,"Queued","Next","claude","a",None,"read_only","user").unwrap();
        st.store.set_thread_kind_status_queued(&queued.id).unwrap();
        st.store.set_thread_status(&active.id,"working",None).unwrap();
        st.settings.write().unwrap().max_workers = 1;
        assert!(!unattended::active(&st));
        let (tx, mut starts) = tokio::sync::mpsc::unbounded_channel();
        coordinator::TEST_LAUNCH.scope(tx, async {
            coordinator::start_queued(&st,&sink).await;
            assert!(starts.try_recv().is_err());
            st.store.set_delivery_paused(&active.id,true).unwrap();
            st.store.set_thread_status(&active.id,"idle",None).unwrap();
            let change=StatusChange{start_rejected:false,thread_id:active.id.clone(),old:"working".into(),new:"idle".into()};
            for _ in 0..2 { coordinator::on_status(&st,&sink,&change).await; }
            let (id, first, _rx) = starts.try_recv().unwrap();
            assert_eq!(id,queued.id);
            assert_eq!(first.as_deref(),Some("Next"));
            assert!(starts.try_recv().is_err());
            assert!(st.store.delivery_paused(&active.id).unwrap());
        }).await;
    }

    #[tokio::test]
    async fn interruption_rejects_an_already_enqueued_remember_click() {
        let (_dir, st, sink, _, p) = setup(false);
        let t = st.store.create_thread(&p.id, "Task", "Task", "claude", "a", None, "read_only", "user").unwrap();
        let card = st.store.add_item(&t.id, "approval", "Bash", "Run?", None, Some("open"), None).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(t.id.clone(), tx);
        let (result, ()) = tokio::join!(
            answer(&st, &t.id, &card.id, true, true),
            worker::interrupt_before_click(&st, &sink, &t.id, &card.id, rx),
        );
        assert!(result.is_err());
        assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("expired"));
        assert!(st.store.thread(&t.id).unwrap().extra_allow.is_empty());
        assert!(st.store.delivery_paused(&t.id).unwrap());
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
        // The plugin server the fake refuses was dropped and the session still started; the others stay off.
        let (_, mcp) = st.codex_worker_env.lock().await.clone().map(|(_, f, m)| (f, m)).unwrap();
        assert_eq!(mcp, ["rea", "refuse_me"]);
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
