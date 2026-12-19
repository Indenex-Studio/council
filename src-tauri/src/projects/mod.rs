//! Projects, and threads with one worker each (started by hand in milestone 5; by the coordinator in 6).

pub mod cloud;
pub mod coordinator;
pub mod files;
pub mod git;
pub mod heartbeat;
pub mod routine;
pub mod file_approval;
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
}

/// Report a status change to the supervisor (coordinator notes, the queue, notifications).
pub fn status_changed(st: &AppState, thread_id: &str, old: &str, new: &str) {
    if old == new {
        return;
    }
    if matches!(new, "idle" | "done" | "stopped") {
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
        PermissionProfile::ReadOnly => s.push_str("- This is a read-only task: don't change files.\n- If you're reviewing another worker's branch: read `git diff <its base>...<its branch>` and the changed files, run read-only checks, then call Council's `record_review` tool once with passed true/false and a short summary (for a fail, exactly what must change).\n"),
        PermissionProfile::EditInWorktree => s.push_str("- Don't run `git push` yourself. When your work is committed and a reviewer has passed it, open the pull request with Council's `open_pr` tool (Council pushes for you). If it hasn't been reviewed yet, say it's ready for review.\n"),
    }
    if thread.backend == "codex" && profile != PermissionProfile::ReadOnly {
        s.push_str("- Council can apply an approved document patch itself. Codex will then report a declined write. Check the resulting file before continuing. Never retry or use another tool to bypass a denial.\n");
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
    if coordinator::running_workers(&st, Some(&thread.id)) >= st.settings().max_workers as usize {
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

/// Push the worker's branch and open its PR with Council's body and lane label.
pub async fn open_pr(st: &AppState, sink: &Sink, thread_id: &str, title: &str, closes: bool) -> Result<String> {
    let t = st.store.thread(thread_id)?;
    let project = st.store.project(&t.project_id)?;
    let repo = project.github_repo.clone().context("Set the project's GitHub repo first (Project → Settings)")?;
    if t.cloud {
        let (branch, base) = (t.branch.clone().context("No branch")?, t.base.clone().unwrap_or_else(|| "main".into()));
        cloud::remote_head(st, &project, &t).await?.context("The worker's branch isn't on GitHub yet")?;
        let summary = st.store.items(thread_id, None)?.iter().rev().find(|i| i.kind == "assistant").map(|i| i.text.clone()).unwrap_or_default();
        let body = crate::github::pr_body(&t.backend, t.issue, closes, &summary);
        let title = if title.trim().is_empty() { t.title.clone() } else { title.trim().to_string() };
        let url = crate::github::open_pr_for_pushed(st, &repo, &branch, &base, &title, &body, &t.backend).await?;
        st.store.set_thread_pr(thread_id, &url)?;
        note(st, sink, thread_id, &format!("Opened a pull request: {url}"));
        emit(sink, thread_id, "status", json!({"status": t.status}));
        return Ok(url);
    }
    let (wt, branch, base) = match (&t.worktree_path, &t.branch, &t.base) {
        (Some(w), Some(b), Some(base)) => (PathBuf::from(w), b.clone(), base.clone()),
        _ => bail!("This worker has no branch"),
    };
    if git::is_dirty(&wt)? {
        bail!("The worktree has uncommitted changes. Ask the worker to commit first.");
    }
    let summary = st.store.items(thread_id, None)?.iter().rev().find(|i| i.kind == "assistant").map(|i| i.text.clone()).unwrap_or_default();
    let body = crate::github::pr_body(&t.backend, t.issue, closes, &summary);
    let title = if title.trim().is_empty() { t.title.clone() } else { title.trim().to_string() };
    let url = crate::github::open_pr(st, &repo, &wt, &branch, &base, &title, &body, &t.backend).await?;
    st.store.set_thread_pr(thread_id, &url)?;
    note(st, sink, thread_id, &format!("Opened a pull request: {url}"));
    emit(sink, thread_id, "status", json!({"status": t.status}));
    Ok(url)
}

/// Push a worker's newly reviewed commits to its open pull request (the caller checked the review gate).
pub async fn update_pr(st: &AppState, sink: &Sink, thread_id: &str, url: &str) -> Result<()> {
    let t = st.store.thread(thread_id)?;
    if t.cloud {
        // Codex cloud pushes the branch itself; the PR already shows what's on GitHub.
        note(st, sink, thread_id, &format!("The branch is pushed from the cloud; {url} shows its latest commits."));
        return Ok(());
    }
    let (Some(wt), Some(branch)) = (&t.worktree_path, &t.branch) else { bail!("This worker has no branch") };
    if crate::devices::split(wt).is_some() {
        git::git(Path::new(wt), &["push", "origin", branch])?;
    } else {
        crate::github::push_branch(st, Path::new(wt), branch).await?;
    }
    let head = current_head(st, &t).await.unwrap_or_default();
    note(st, sink, thread_id, &format!("Pushed reviewed commits (now at {}) to {url}", &head[..head.len().min(8)]));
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
pub async fn review_gate(st: &AppState, t: &Thread) -> Result<()> {
    let head = current_head(st, t).await?;
    let review = st.store.items(&t.id, None)?.into_iter().rev().find(|i| i.kind == "review");
    let Some(r) = review else { bail!("No review yet: start a read-only reviewer on this branch; it records its verdict with record_review") };
    let d = r.data.clone().unwrap_or_default();
    if d["passed"] != true {
        bail!("The latest review failed: {}", r.text);
    }
    if d["commit"].as_str() != Some(head.as_str()) {
        bail!("The branch has new commits since the review passed; it needs a new review");
    }
    if let Some(wt) = t.worktree_path.as_deref().filter(|_| !t.cloud) {
        if git::is_dirty(Path::new(wt))? {
            bail!("The worktree has uncommitted changes. Ask the worker to commit (and get them reviewed) first.");
        }
    }
    if t.visual {
        let s = st.store.items(&t.id, None)?.into_iter().rev().find(|i| i.kind == "signoff");
        let Some(s) = s else { bail!("This is graphical work: the user hasn't signed off its visuals yet. Share the final images and call request_visual_signoff") };
        let d = s.data.clone().unwrap_or_default();
        if d["approved"] != true {
            bail!("The user asked for changes to the visuals: {}", s.text);
        }
        if d["commit"].as_str() != Some(head.as_str()) {
            bail!("The branch has new commits since the user signed off the visuals; share the latest and ask again");
        }
    }
    Ok(())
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
    let thread = st.store.thread(thread_id)?;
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
    answer_request(st, thread_id, item_id, allow, remember, false).await
}

pub(crate) async fn answer_request(st: &AppState, thread_id: &str, item_id: &str, allow: bool, remember: bool, delegated: bool) -> Result<()> {
    answer_with_lease(st, thread_id, item_id, allow, remember, delegated, None).await
}

pub(crate) async fn answer_with_lease(st: &AppState, thread_id: &str, item_id: &str, allow: bool, remember: bool, delegated: bool, lease: Option<std::sync::Weak<crate::mcp::Grant>>) -> Result<()> {
    let it = worker::inspect(st, st.store.item(item_id)?);
    if it.thread_id != thread_id || it.kind != "approval" || it.status.as_deref() != Some("open") {
        bail!("That request isn't open any more");
    }
    let (reply, received) = tokio::sync::oneshot::channel();
    command(st, thread_id, Cmd::Answer { item_id: item_id.to_string(), allow, remember, delegated, lease, reply }).await?;
    received.await.context("Worker stopped before answering the request")?
}

pub async fn interrupt(st: &AppState, thread_id: &str) -> Result<()> {
    command(st, thread_id, Cmd::Interrupt).await
}

pub async fn stop(st: &AppState, thread_id: &str) -> Result<()> {
    command(st, thread_id, Cmd::Stop).await
}

async fn stop_and_wait(st: &AppState, thread_id: &str) -> Result<()> {
    wait_for_shutdown(st, thread_id, std::time::Duration::from_secs(5)).await
}

// A closed receiver or an elapsed timeout is not a join. Registration is
// retained until the process has been reaped and synchronous writes returned.
async fn wait_for_shutdown(st: &AppState, thread_id: &str, limit: std::time::Duration) -> Result<()> {
    tokio::time::timeout(limit, async {
        let sender = st.workers.lock().await.get(thread_id).cloned();
        if let Some(tx) = sender {
            let _ = tx.send(Cmd::Stop);
            while is_running(st, thread_id).await {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }
    }).await.context("Worker shutdown is unconfirmed. The worktree was kept. Try again after the worker exits.")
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
    let account = st.store.account(account_id)?;
    if st.store.thread(thread_id)?.cloud {
        bail!("A cloud worker can't move to another account; start a new one from its branch instead");
    }
    stop_and_wait(&st, thread_id).await?;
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
    stop_and_wait(st, thread_id).await?;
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
    if !thread.extra_allow.contains(&rule) {
        thread.extra_allow.push(rule.clone());
        st.store.set_thread_extra_allow(thread_id, &thread.extra_allow)?;
    }
    st.store.update_item(item_id, None, None, Some("approved"))?;
    stop_and_wait(&st, thread_id).await?;
    let what = cmd.unwrap_or(tool);
    resume(st, sink, thread_id, Some(format!("I approved this action, which was blocked before: `{what}`. Please run it now and continue."))).await
}

/// Remove a thread. Its worktree is deleted only if `delete_worktree` (and only if clean, unless
/// `force`). The branch is never deleted.
pub async fn remove_thread(st: &AppState, thread_id: &str, delete_worktree: bool, force: bool) -> Result<()> {
    remove_after_shutdown(st, thread_id, delete_worktree, force, std::time::Duration::from_secs(5)).await
}

async fn remove_after_shutdown(st: &AppState, thread_id: &str, delete_worktree: bool, force: bool, limit: std::time::Duration) -> Result<()> {
    wait_for_shutdown(st, thread_id, limit).await?;
    // Serialize the final check and removal with both local and cloud
    // registration. A concurrently restarted worker must keep its worktree.
    let workers = st.workers.lock().await;
    if workers.contains_key(thread_id) { bail!("Worker restarted. The worktree was kept."); }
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
    let running = is_running(st, thread_id).await;
    let items = st.store.items(thread_id, None)?.into_iter().map(|i| worker::inspect(st, i)).collect();
    Ok(ThreadView { items, running, thread, dirty, delivery })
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

// Probe decisions must never infer safety from a redacted history row.
// Commands and additional permissions are outside the probe allowlist.
#[cfg(test)]
fn probe_approval(st: &AppState, thread: &str, row: &Item, web: bool) -> bool {
    let card = worker::inspect(st, row.clone());
    let Some(data) = card.data else { return false };
    if card.thread_id != thread || card.kind != "approval" || card.status.as_deref() != Some("open")
        || data["live"] != true || data["tool"] != card.label { return false; }
    match card.label.as_str() {
        "WebFetch" => web && data["input"]["url"] == "https://example.com",
        "fileChange" => {
            let file = &data["fileChange"];
            file["verified"] == true && file["managed"] == true &&
                file["changes"].as_array().is_some_and(|changes| matches!(changes.as_slice(),
                    [change] if change["kind"]["type"] == "add" && change["path"] == "hello.txt"
                        && matches!(change["diff"].as_str(), Some("hi" | "hi\n"))))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(council_t12, council_t15_fixture, target_os = "linux"))]
    mod ordinary;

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

    // Explicit test grant for ordinary fake-provider lifecycle tests only.
    // Production never infers authority from a missing permissions file.
    struct FixturePolicy;
    impl file_approval::policy::Evaluator for FixturePolicy {
        fn stamp(&self, _: &AppState, t: &Thread) -> Result<String> { Ok(t.id.clone()) }
        fn permits(&self, st: &AppState, _: &Thread, r: &file_approval::policy::FileRequest) -> bool {
            r.tool == "Write" && r.path == "test.md" && !st.paths.config.join("permissions.json").exists()
        }
        fn with_current(&self, _: &AppState, t: &Thread, stamp: &str,
            commit: Box<dyn FnOnce() -> Result<()> + '_>) -> Result<()> {
            anyhow::ensure!(stamp == t.id, "wrong worker");
            commit()
        }
    }

    fn setup(with_repo: bool) -> (tempfile::TempDir, Arc<AppState>, Sink, Events, Project) {
        setup_with_policy(with_repo, Some(Arc::new(FixturePolicy)))
    }

    fn setup_with_policy(with_repo: bool, fixture: Option<Arc<dyn file_approval::policy::Evaluator>>)
        -> (tempfile::TempDir, Arc<AppState>, Sink, Events, Project) {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let mut s = Settings::default();
        s.claude_path = fake("fake_claude_worker.sh");
        s.codex_path = fake("fake_codex_appserver.py");
        let mut state = AppState::new(p, Store::in_memory().unwrap(), s);
        if fixture.is_some() { state.file_policy = fixture; }
        let st = Arc::new(state);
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
        st.store.items(id, None).unwrap().into_iter().rev().map(|i| worker::inspect(st, i)).find(|i| i.kind == "approval" && i.status.as_deref() == Some("open")).expect("an open approval")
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

    fn persisted_events(st: &AppState, thread_id: &str) -> String {
        st.store.conn().query_row(
            "SELECT group_concat(raw, char(10)) FROM events WHERE owner_kind='thread' AND owner_id=?1",
            [thread_id], |r| r.get(0),
        ).unwrap()
    }

    #[tokio::test]
    async fn cloud_worker_diagnostics_never_forward_sensitive_output() {
        let (dir, st, sink, events, proj) = setup(false);
        st.settings.write().unwrap().notifications = false;
        enable_test_coordinator(&st, &proj);
        let codex = st.store.accounts().unwrap().into_iter().find(|a| a.kind == BackendKind::Codex).unwrap();
        for scenario in ["sensitive-stderr", "sensitive-json"] {
            let th = st.store.create_thread(&proj.id, "Cloud", "Task", "codex", &codex.id, None, "edit_in_worktree", "user").unwrap();
            st.store.set_thread_cloud(&th.id, None, "codex/test", "main").unwrap();
            let launch = worker::CloudLaunch { program: fake("fake_codex_cloud.sh").into(), account: codex.clone(), cwd: dir.path().into(), env: None, model: None };
            worker::spawn_cloud(st.clone(), sink.clone(), th.id.clone(), launch, Some(scenario.into())).await.unwrap();
            wait_status(&st, &th.id, &["failed"]).await;
            coordinator::on_status(&st, &sink, &StatusChange { thread_id: th.id.clone(), old: "working".into(), new: "failed".into() }).await;
            let notes = coordinator::take_notes(&st, &proj.id).join("\n");
            let saved = st.store.thread(&th.id).unwrap();
            let error = saved.error.as_deref().unwrap();
            assert!(error.len() < 128 && notes.contains(error));
            let timeline = json!(st.store.items(&th.id, None).unwrap()).to_string();
            let emitted = json!(*events.lock().unwrap()).to_string();
            assert!(timeline.contains(error) && emitted.contains(error));
            for output in [persisted_events(&st, &th.id), timeline, emitted, notes, json!(saved).to_string()] {
                assert!(!output.contains("private-marker") && !output.contains("/outside/secrets") && !output.contains("diff --git"));
            }
            stop(&st, &th.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn cloud_worker_runs_reconnects_and_takes_follow_ups() {
        std::env::set_var("COUNCIL_CLOUD_RETRY_MS", "200");
        let (t, st, sink, events, proj) = setup(false);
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
        let raw = persisted_events(&st, &th.id);
        assert!(raw.contains("thread.started") && raw.contains("turn.completed"));
        let timeline = json!(st.store.items(&th.id, None).unwrap()).to_string();
        assert!(timeline.contains("File change"));
        for output in [raw, timeline, json!(*events.lock().unwrap()).to_string()] {
            assert!(!output.contains("/private/cloud-file") && !output.contains("cloud-patch-marker"));
        }
    }

    fn new(proj: &Project, st: &AppState, kind: BackendKind, title: &str) -> NewThread {
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == kind).unwrap();
        NewThread { project_id: proj.id.clone(), title: title.into(), task: "Do the thing".into(), account_id: a.id, profile: "edit_in_worktree".into(), model: None, created_by: "user".into(), issue: None, visual: false, cloud: false, device: None, start_from: None }
    }

    #[tokio::test]
    async fn claude_approval_denials_are_correlated_privately_for_the_current_turn() {
        let (_dir, st, sink, events, proj) = setup(true);
        let mut launch = new(&proj, &st, BackendKind::Claude, "Private denial");
        launch.task = "private-denial-fixture".into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let card = open_approval(&st, &th.id);
        assert_eq!(card.data.unwrap()["input"]["command"], "private-denial-marker");
        answer(&st, &th.id, &card.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        stop_and_wait(&st, &th.id).await.unwrap();
        let items = st.store.items(&th.id, None).unwrap();
        let denied: Vec<_> = items.iter().filter(|i| i.kind == "denied").collect();
        assert_eq!(denied.len(), 1);
        assert_eq!(denied[0].text, "other-profile-block");
        assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("denied"));
        for value in [json!(items), json!(*events.lock().unwrap()), json!(persisted_events(&st, &th.id)), json!(st.store.thread(&th.id).unwrap())] {
            assert!(!value.to_string().contains("private-denial-marker"));
        }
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
    async fn codex_permissions_approval_refuses_once_even_on_insert_failure() {
        for abort in [false, true] {
            let (_dir, st, sink, events, proj) = setup(true);
            if abort {
                st.store.conn().execute_batch(
                    "CREATE TEMP TRIGGER fail_insert BEFORE INSERT ON thread_items
                     WHEN NEW.kind='approval' BEGIN SELECT RAISE(ABORT, 'private-permission'); END;"
                ).unwrap();
            }
            let mut launch = new(&proj, &st, BackendKind::Codex, "Permission");
            launch.task = "permissions-fixture".into();
            let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
            if !abort {
                wait_status(&st, &th.id, &["waiting_for_you"]).await;
                let card = open_approval(&st, &th.id);
                assert_eq!(card.label, "permissions");
                assert_eq!(card.data.unwrap()["input"]["permissions"]["network"]["enabled"], true);
                assert!(answer(&st, &th.id, &card.id, true, true).await.is_err());
                answer(&st, &th.id, &card.id, false, false).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Permission refusal received") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            command(&st, &th.id, Cmd::Send("Finish".into())).await.unwrap();
            wait_status(&st, &th.id, &["idle"]).await;
            let rows = st.store.items(&th.id, None).unwrap();
            assert_eq!(rows.iter().filter(|i| i.kind == "approval").count(), usize::from(!abort));
            assert!(!json!(rows).to_string().contains("private-permission"));
            assert!(!persisted_events(&st, &th.id).contains("private-permission"));
            assert!(!json!(*events.lock().unwrap()).to_string().contains("private-permission"));
            stop_and_wait(&st, &th.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn probe_approval_requires_matching_live_hello_evidence() {
        let (_dir, st, sink, _events, proj) = setup(true);
        let mut launch = new(&proj, &st, BackendKind::Codex, "Hello probe");
        launch.task = "file-approval-fixture probe-hello".into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let card = open_approval(&st, &th.id);
        let row = st.store.item(&card.id).unwrap();
        assert!(row.data.is_none());
        assert!(probe_approval(&st, &th.id, &row, false));
        assert!(!probe_approval(&st, "other", &row, true));
        answer(&st, &th.id, &row.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        // Neither the stale summary nor a cached copy of the full evidence suffices.
        assert!(!probe_approval(&st, &th.id, &row, false));
        assert!(!probe_approval(&st, &th.id, &card, true));
        stop_and_wait(&st, &th.id).await.unwrap();
    }

    #[tokio::test]
    async fn probe_approval_denies_missing_or_prohibited_live_evidence() {
        let (_dir, st, sink, _events, proj) = setup(true);
        for mode in ["missing", "blank", "outside", "network"] {
            let mut launch = new(&proj, &st, BackendKind::Codex, "Probe");
            launch.task = format!("probe-approval-fixture {mode}");
            let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
            wait_status(&st, &th.id, &["waiting_for_you"]).await;
            let card = open_approval(&st, &th.id);
            let row = st.store.item(&card.id).unwrap();
            assert!(row.data.is_none());
            for web in [true, false] {
                assert!(!probe_approval(&st, &th.id, &row, web));
            }
            answer(&st, &th.id, &row.id, false, false).await.unwrap();
            wait_status(&st, &th.id, &["idle"]).await;
            assert!(!probe_approval(&st, &th.id, &row, true));
            stop_and_wait(&st, &th.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn codex_file_approval_insert_failure_declines_once_and_retires_evidence() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        st.store.conn().execute_batch(
            "CREATE TEMP TRIGGER fail_insert BEFORE INSERT ON thread_items
             WHEN NEW.kind='approval' BEGIN SELECT RAISE(ABORT, 'private-insert-error'); END;"
        ).unwrap();
        let mut launch = new(&proj, &st, BackendKind::Codex, "Storage failure");
        launch.task = "file-approval-fixture abort-insert".into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        for marker in ["Insert refusal received", "Replay sent"] {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == marker) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_eq!(st.store.thread(&th.id).unwrap().status, "working");
            if marker == "Insert refusal received" {
                // A replay would now be able to create a card.
                st.store.conn().execute_batch("DROP TRIGGER fail_insert;").unwrap();
            }
            command(&st, &th.id, Cmd::Send("Continue".into())).await.unwrap();
        }
        wait_status(&st, &th.id, &["idle"]).await;
        stop_and_wait(&st, &th.id).await.unwrap();
        let items = st.store.items(&th.id, None).unwrap();
        assert!(!items.iter().any(|i| i.kind == "approval"));
        let errors: Vec<_> = items.iter().filter(|i| i.kind == "error").collect();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].text.contains("could not save the approval card"));
        let emitted = json!(*events.lock().unwrap()).to_string();
        assert!(emitted.contains(&errors[0].text) && !emitted.contains("waiting_for_you"));
        let notes = coordinator::take_notes(&st, &proj.id).join("\n");
        for output in [persisted_events(&st, &th.id), json!(items).to_string(), emitted, notes] {
            for secret in ["private-insert-error", "Expected contents", "test.md"] {
                assert!(!output.contains(secret));
            }
        }
    }

    #[tokio::test]
    async fn codex_file_approval_server_resolutions_are_terminal_only_for_one_connection() {
        let (_dir, st, sink, events, proj) = setup(true);
        let mut launch = new(&proj, &st, BackendKind::Codex, "RPC replay");
        launch.task = "terminal-rpc-fixture".into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        for (round, count) in [(0, 2), (1, 3), (2, 5)] {
            if round == 1 {
                command(&st, &th.id, Cmd::Send("terminal-rpc-fixture".into())).await.unwrap();
            } else if round == 2 {
                stop_and_wait(&st, &th.id).await.unwrap();
                resume(st.clone(), sink.clone(), &th.id, Some("terminal-rpc-fixture".into())).await.unwrap();
            }
            let cards = tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    let cards: Vec<_> = st.store.items(&th.id, None).unwrap().into_iter().filter(|i| i.kind == "approval").map(|i| worker::inspect(&st, i)).collect();
                    if cards.last().is_some_and(|c| c.status.as_deref() == Some("open")
                        && c.data.as_ref().unwrap()["fileChange"]["changes"][0]["path"] == "legitimate") { break cards; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_eq!(cards.len(), count);
            assert_eq!(cards.iter().filter(|i| i.status.as_deref() == Some("open")).count(), 1);
            if round != 1 { assert_eq!(cards[count - 2].status.as_deref(), Some("expired")); }
            answer(&st, &th.id, &cards.last().unwrap().id, false, false).await.unwrap();
            wait_status(&st, &th.id, &["idle"]).await;
        }
        stop_and_wait(&st, &th.id).await.unwrap();
        let emitted = events.lock().unwrap();
        assert_eq!(emitted.iter().filter(|(_, e)| e["kind"] == "item" && e["item"]["kind"] == "approval").count(), 5);
        assert!(!json!(*emitted).to_string().contains("private-replay-path"));
        let raw = persisted_events(&st, &th.id);
        assert!(raw.contains("serverRequest/resolved") && !raw.contains("terminal test"));
    }

    #[tokio::test]
    async fn codex_file_approval_resolution_expires_only_the_matching_card_before_turn_end() {
        let (_dir, st, sink, events, proj) = setup(true);
        let mut launch = new(&proj, &st, BackendKind::Codex, "Resolve file requests");
        launch.task = "resolve-file-fixture".into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        let cards = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let cards: Vec<_> = st.store.items(&th.id, None).unwrap().into_iter().filter(|i| i.kind == "approval").collect();
                if cards.len() == 2 && cards[0].status.as_deref() == Some("expired") { break cards; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert_eq!(cards[1].status.as_deref(), Some("open"));
        assert_eq!(st.store.thread(&th.id).unwrap().status, "waiting_for_you");
        assert!(answer(&st, &th.id, &cards[0].id, false, false).await.is_err());
        send(st.clone(), sink.clone(), &th.id, "Resolve second", "User").await.unwrap();
        wait_status(&st, &th.id, &["working"]).await;
        assert_eq!(st.store.thread(&th.id).unwrap().last_activity.as_deref(), Some("Codex resolved the request"));
        for card in &cards {
            assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("expired"));
            assert!(events.lock().unwrap().iter().any(|(_, e)| e["kind"] == "item_updated"
                && e["item"]["id"] == card.id && e["item"]["status"] == "expired"));
            assert!(answer(&st, &th.id, &card.id, true, false).await.is_err());
            assert!(answer(&st, &th.id, &card.id, false, false).await.is_err());
        }
        send(st.clone(), sink.clone(), &th.id, "Finish turn", "User").await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        stop(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["stopped"]).await;
    }

    fn enable_test_coordinator(st: &AppState, proj: &Project) -> ProjectInput {
        let mut project: ProjectInput = serde_json::from_value(serde_json::to_value(proj).unwrap()).unwrap();
        project.worker_tools.coordinator_approves = true;
        st.store.update_project(&proj.id, &project).unwrap();
        let account = st.store.accounts().unwrap().remove(0);
        st.store.create_thread_kind(&proj.id, "Coordinator", "Project chat", account.kind.as_str(), &account.id, None, "read_only", "user", "coordinator").unwrap();
        project
    }

    async fn queued_file_request(st: &Arc<AppState>, sink: &Sink, proj: &Project, scenario: &str) -> (Thread, Item) {
        let mut launch = new(proj, st, BackendKind::Codex, "Approval lifecycle");
        launch.task = format!("file-approval-fixture {scenario}");
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        wait_status(st, &th.id, &["waiting_for_you"]).await;
        let card = open_approval(st, &th.id);
        assert_eq!(card.data.as_ref().unwrap()["fileChange"]["verified"], true);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !st.pending_notes.lock().unwrap().get(&proj.id).is_some_and(|notes| {
                notes.iter().any(|n| matches!(n, coordinator::PendingNote::ApprovalReview(id, _) if id == &card.id))
            }) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        (th, card)
    }

    fn assert_expired(st: &AppState, events: &Events, th: &Thread, card: &Item) {
        let saved = st.store.item(&card.id).unwrap();
        assert_eq!(saved.status.as_deref(), Some("expired"));
        assert_eq!(saved.data.as_ref().unwrap()["fileChange"], json!({"verified":false,"changes":[]}));
        assert!(coordinator::approval_routine(&saved).is_none());
        assert!(coordinator::take_notes(st, &th.project_id).is_empty());
        assert!(events.lock().unwrap().iter().any(|(_, e)| e["kind"] == "item_updated" && e["item"] == json!(saved)));
    }

    #[tokio::test]
    async fn codex_file_approval_expiry_is_scoped_and_suppresses_delayed_notes() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        for scenario in ["patch-replaced", "item-complete", "turn-complete", "new-turn"] {
            let (th, card) = queued_file_request(&st, &sink, &proj, &format!("scope-fixture {scenario}")).await;
            command(&st, &th.id, Cmd::Send("Send unrelated notifications".into())).await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Scope checks sent") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_eq!(st.store.thread(&th.id).unwrap().status, "waiting_for_you");
            assert_eq!(open_approval(&st, &th.id), card);
            assert_eq!(st.store.item_by_ref(&th.id, "tool", "c2").unwrap().unwrap().status.as_deref(), Some("running"));
            let notes = coordinator::take_notes(&st, &proj.id);
            assert!(notes.iter().any(|n| n.contains(&card.id) && n.contains("Expected contents")));
            let live = Arc::new(());
            coordinator::queue_review(&st, &sink, &card, Arc::downgrade(&live)).await;
            command(&st, &th.id, Cmd::Send("Invalidate it".into())).await.unwrap();
            wait_status(&st, &th.id, &[if scenario == "turn-complete" { "idle" } else { "working" }]).await;
            assert_expired(&st, &events, &th, &card);
            for allow in [true, false] {
                assert!(answer(&st, &th.id, &card.id, allow, false).await.is_err());
            }
            if scenario == "patch-replaced" {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Replacement replay sent") {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.unwrap();
                command(&st, &th.id, Cmd::Send("Finish".into())).await.unwrap();
                wait_status(&st, &th.id, &["idle"]).await;
                assert_eq!(st.store.items(&th.id, None).unwrap().iter().filter(|i| i.kind == "approval").count(), 1);
                assert!(!PathBuf::from(th.worktree_path.as_ref().unwrap()).join("test.md").exists());
            }
            stop(&st, &th.id).await.unwrap();
            wait_status(&st, &th.id, &["stopped"]).await;
            assert!(!persisted_events(&st, &th.id).contains("replacement-secret"));
            assert!(!json!(*events.lock().unwrap()).to_string().contains("replacement-secret"));
        }
    }

    #[tokio::test]
    async fn codex_file_approval_ignores_delayed_starts_and_accepts_the_next_turn() {
        let (_dir, st, sink, _events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let (th, card) = queued_file_request(&st, &sink, &proj, "out-of-order").await;
        command(&st, &th.id, Cmd::Send("Replay older turns".into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Delayed starts sent") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert_eq!(st.store.thread(&th.id).unwrap().status, "waiting_for_you");
        assert_eq!(open_approval(&st, &th.id), card);
        assert!(coordinator::take_notes(&st, &proj.id).iter().any(|n| n.contains(&card.id) && n.contains("Expected contents")));
        answer(&st, &th.id, &card.id, true, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        command(&st, &th.id, Cmd::Send("file-approval-fixture managed-edit".into())).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let next = open_approval(&st, &th.id);
        assert_ne!(next.id, card.id);
        assert!(coordinator::approval_routine(&next).is_some());
        answer(&st, &th.id, &next.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        stop(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["stopped"]).await;
    }

    #[tokio::test]
    async fn codex_file_approval_delivery_consumes_request_even_when_history_fails() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        for failure in ["history", "abort", "ignore"] {
            let block_expiry = failure != "history";
            let (th, card) = queued_file_request(&st, &sink, &proj, "db-failure").await;
            st.store.conn().execute_batch(if failure == "ignore" {
                "CREATE TEMP TRIGGER fail_history BEFORE UPDATE ON thread_items
                 WHEN OLD.kind='approval' BEGIN SELECT RAISE(IGNORE); END;"
            } else if block_expiry {
                "CREATE TEMP TRIGGER fail_history BEFORE UPDATE ON thread_items
                 WHEN OLD.kind='approval' BEGIN SELECT RAISE(ABORT, 'private-database-error'); END;"
            } else {
                "CREATE TEMP TRIGGER fail_history BEFORE UPDATE ON thread_items
                 WHEN OLD.kind='approval' AND NEW.status='approved'
                 BEGIN SELECT RAISE(ABORT, 'private-database-error'); END;"
            }).unwrap();
            let err = answer(&st, &th.id, &card.id, true, false).await.unwrap_err();
            assert!(err.to_string().contains("decision was sent"));
            assert!(!err.to_string().contains("private-database-error"));
            tokio::time::timeout(Duration::from_secs(3), async {
                while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Received decline") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_eq!(st.store.thread(&th.id).unwrap().status, "working");
            assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some(if block_expiry { "open" } else { "expired" }));
            assert!(events.lock().unwrap().iter().any(|(_, e)| e["kind"] == "item_updated"
                && e["item"]["id"] == card.id && e["item"]["status"] == "expired"));
            assert!(coordinator::take_notes(&st, &proj.id).is_empty());

            assert_eq!(st.store.items(&th.id, None).unwrap().iter().filter(|i| i.kind == "approval").count(), 1);
            // Simulate an answer already queued before the first write completed.
            for allow in [false, true] {
                let (reply, result) = tokio::sync::oneshot::channel();
                command(&st, &th.id, Cmd::Answer { item_id: card.id.clone(), allow, remember: false, delegated: false, lease: None, reply }).await.unwrap();
                assert!(result.await.unwrap().unwrap_err().to_string().contains("isn't open"));
            }
            st.store.conn().execute_batch("DROP TRIGGER fail_history;").unwrap();
            command(&st, &th.id, Cmd::Send("Finish turn".into())).await.unwrap();
            wait_status(&st, &th.id, &["idle"]).await;
            assert_expired(&st, &events, &th, &card);
            assert!(!json!(*events.lock().unwrap()).to_string().contains("private-database-error"));
            stop(&st, &th.id).await.unwrap();
            wait_status(&st, &th.id, &["stopped"]).await;
        }
    }

    #[tokio::test]
    async fn codex_file_approval_retires_by_id_even_when_history_cannot_be_read() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let (th, card) = queued_file_request(&st, &sink, &proj, "abort-expiry").await;
        // Hide only this fixture's table. Both UPDATE and the fallback SELECT fail.
        st.store.conn().execute_batch("ALTER TABLE thread_items RENAME TO unavailable").unwrap();
        command(&st, &th.id, Cmd::Send("Withdraw".into())).await.unwrap();
        wait_status(&st, &th.id, &["working"]).await;
        assert!(st.store.item(&card.id).is_err());
        assert!(events.lock().unwrap().iter().any(|(_, event)| *event == json!({
            "kind":"approval_retired", "thread_id":th.id, "item_id":card.id
        })));
        assert!(!st.approval_reviews.lock().unwrap().contains_key(&card.id));
        st.store.conn().execute_batch("ALTER TABLE unavailable RENAME TO thread_items").unwrap();
        let reopened = thread_view(&st, &th.id).await.unwrap();
        assert!(reopened.items.iter().any(|i| i.id == card.id && i.status.as_deref() == Some("expired") && i.data.is_none()));
        assert!(coordinator::take_notes(&st, &proj.id).is_empty());
        stop_and_wait(&st, &th.id).await.unwrap();
    }

    #[tokio::test]
    async fn codex_file_approval_aborted_expiry_reconciles_without_reopening_or_stopping() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let (th, card) = queued_file_request(&st, &sink, &proj, "abort-expiry").await;
        st.store.conn().execute_batch(
            "CREATE TEMP TRIGGER fail_expiry BEFORE UPDATE ON thread_items
             WHEN OLD.kind='approval' AND NEW.status='expired'
             BEGIN SELECT RAISE(ABORT, 'private-expiry-diagnostic'); END;"
        ).unwrap();
        for marker in ["Resolution replayed", "Worker still running"] {
            command(&st, &th.id, Cmd::Send("Continue".into())).await.unwrap();
            tokio::time::timeout(Duration::from_secs(4), async {
                while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == marker) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_eq!(st.store.thread(&th.id).unwrap().status, "working");
            assert!(coordinator::take_notes(&st, &proj.id).is_empty());
            for allow in [true, false] {
                let (reply, result) = tokio::sync::oneshot::channel();
                command(&st, &th.id, Cmd::Answer { item_id: card.id.clone(), allow, remember: false, delegated: false, lease: None, reply }).await.unwrap();
                assert!(result.await.unwrap().unwrap_err().to_string().contains("isn't open"));
            }
            if marker == "Resolution replayed" {
                assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("open"));
                let view = thread_view(&st, &th.id).await.unwrap();
                let retired = view.items.iter().find(|i| i.id == card.id).unwrap();
                assert!(retired.data.is_none() && retired.status.as_deref() == Some("expired"));
                assert!(events.lock().unwrap().iter().any(|(_, e)| e["kind"] == "item_updated"
                    && e["item"]["id"] == card.id && e["item"]["status"] == "expired"
                    && e["item"]["data"].is_null() && e["item"]["text"] == "Request closed. History update pending."));
                st.store.conn().execute_batch("DROP TRIGGER fail_expiry;").unwrap();
                // The timer must repair history while the CLI is waiting, before turn end.
                tokio::time::timeout(Duration::from_secs(4), async {
                    while st.store.item(&card.id).unwrap().status.as_deref() != Some("expired") {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.unwrap();
            }
            assert_expired(&st, &events, &th, &card);
        }
        command(&st, &th.id, Cmd::Send("Finish".into())).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        stop_and_wait(&st, &th.id).await.unwrap();
        let items = st.store.items(&th.id, None).unwrap();
        assert_eq!(items.iter().filter(|i| i.kind == "approval").count(), 1);
        assert!(!items.iter().any(|i| i.kind == "error"));
        let emitted = json!(*events.lock().unwrap()).to_string();
        let raw = persisted_events(&st, &th.id);
        assert!(raw.contains("serverRequest/resolved"));
        let notes = coordinator::take_notes(&st, &proj.id).join("\n");
        for output in [raw, emitted, json!(items).to_string(), notes, json!(st.store.thread(&th.id).unwrap()).to_string()] {
            assert!(!output.contains("private-expiry-diagnostic"));
        }
    }

    #[tokio::test]
    async fn codex_review_dispatch_rechecks_delegation_after_enqueue() {
        let (_dir, st, sink, _, proj) = setup(true);
        let mut project = enable_test_coordinator(&st, &proj);
        let (th, card) = queued_file_request(&st, &sink, &proj, "dispatch").await;
        let c = st.store.seat_thread(&proj.id, "coordinator").unwrap().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(c.id.clone(), tx);
        st.store.set_thread_status(&c.id, "idle", None).unwrap();
        coordinator::wake(&st, &sink, &c).await;
        let Cmd::Notes(mut pending) = rx.try_recv().unwrap() else { panic!("expected queued IDs") };
        assert!(Cmd::Notes(pending.clone()).dispatch_text(&st, &th.id).is_none());
        project.worker_tools.coordinator_approves = false;
        st.store.update_project(&proj.id, &project).unwrap();
        assert!(Cmd::Notes(pending.clone()).dispatch_text(&st, &c.id).is_none());
        pending.push(coordinator::PendingNote::Text("Keep this message".into()));
        assert_eq!(Cmd::Notes(pending).dispatch_text(&st, &c.id).as_deref(), Some("Keep this message"));
        answer(&st, &th.id, &card.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        stop_and_wait(&st, &th.id).await.unwrap();
    }

    #[tokio::test]
    async fn codex_file_approval_only_sends_live_evidence_to_the_authorized_session() {
        for mode in ["abort", "ignore"] {
            let (dir, st, sink, events, proj) = setup(true);
            enable_test_coordinator(&st, &proj);
            let (th, card) = queued_file_request(&st, &sink, &proj, "abort-expiry").await;
            let c = st.store.seat_thread(&proj.id, "coordinator").unwrap().unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(c.id.clone(), tx);
            st.store.set_thread_status(&c.id, "idle", None).unwrap();
            coordinator::wake(&st, &sink, &c).await;
            let queued = rx.try_recv().unwrap();
            assert!(!format!("{queued:?}").contains("Expected contents"));
            let Cmd::Notes(notes) = queued else { panic!("no review") };
            let prompt = Cmd::Notes(notes.clone()).dispatch_text(&st, &c.id).unwrap();
            assert!(prompt.contains(&card.id) && prompt.contains("test.md") && prompt.contains("Expected contents"));
            let owner = thread_view(&st, &th.id).await.unwrap();
            assert!(owner.items.contains(&card));
            assert!(st.store.items(&c.id, None).unwrap().is_empty());
            st.store.conn().execute_batch(if mode == "abort" {
                "CREATE TRIGGER blocked BEFORE UPDATE ON thread_items WHEN NEW.status='expired'
                 BEGIN SELECT RAISE(ABORT, 'expiry-secret'); END;"
            } else {
                "CREATE TRIGGER blocked BEFORE UPDATE ON thread_items WHEN NEW.status='expired'
                 BEGIN SELECT RAISE(IGNORE); END;"
            }).unwrap();
            command(&st, &th.id, Cmd::Send("Withdraw".into())).await.unwrap();
            wait_status(&st, &th.id, &["working"]).await;
            assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("open"));
            assert!(Cmd::Notes(notes).dispatch_text(&st, &c.id).is_none());
            let db = dir.path().join("restart.sqlite");
            st.store.snapshot_to(&db).unwrap();
            let restart = AppState::new(Paths::under(dir.path()), Store::open(&db).unwrap(), Settings::default());
            restart.store.mark_threads_interrupted().unwrap();
            for state in [st.as_ref(), &restart] {
                let view = thread_view(state, &th.id).await.unwrap();
                let row = view.items.iter().find(|i| i.id == card.id).unwrap();
                assert!(row.data.is_none() && row.status.as_deref() == Some("expired"));
                assert!(answer_request(state, &th.id, &card.id, true, false, true).await.is_err());
            }
            stop_and_wait(&st, &th.id).await.unwrap();
            let chat = coordinator::chat_view(&st, &proj.id).await.unwrap();
            for output in [json!(chat), json!(st.store.items(&th.id, None).unwrap()), json!(*events.lock().unwrap()), json!(persisted_events(&st, &th.id))] {
                for secret in ["test.md", "Expected contents", "expiry-secret"] {
                    assert!(!output.to_string().contains(secret));
                }
            }
        }
    }

    #[tokio::test]
    async fn codex_command_approval_is_private_and_never_reopens_from_history() {
        for mode in ["answer", "abort", "ignore"] {
            let (dir, st, sink, events, proj) = setup(true);
            enable_test_coordinator(&st, &proj);
            let mut launch = new(&proj, &st, BackendKind::Codex, "Private review");
            launch.task = if mode == "answer" { "private-approval" } else { "private-approval withdraw" }.into();
            let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
            wait_status(&st, &th.id, &["waiting_for_you"]).await;
            let card = open_approval(&st, &th.id);
            let view = thread_view(&st, &th.id).await.unwrap();
            assert!(view.items.contains(&card));
            assert_eq!(card.data.as_ref().unwrap()["input"]["command"], "cargo test confidential-argv");
            let summary = st.store.item(&card.id).unwrap();
            assert!(summary.data.is_none() && coordinator::approval_routine(&summary).is_none());
            let mut wrong = summary.clone();
            wrong.thread_id = "foreign".into();
            assert_eq!(worker::inspect(&st, wrong).status.as_deref(), Some("expired"));
            tokio::time::timeout(Duration::from_secs(3), async {
                while !st.pending_notes.lock().unwrap().contains_key(&proj.id) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            if mode == "answer" {
                let notes = coordinator::take_notes(&st, &proj.id);
                assert!(notes.iter().any(|n| n.contains("cargo test confidential-argv") && n.contains(&card.id)));
                let token = fixture_coordinator(&st, &proj);
                assert!(approve_fixture(&st, &token, &th, &card).await);
            } else {
                st.store.conn().execute_batch(if mode == "abort" {
                    "CREATE TRIGGER fail_close BEFORE UPDATE ON thread_items WHEN NEW.status='expired'
                     BEGIN SELECT RAISE(ABORT, 'confidential-database'); END;"
                } else {
                    "CREATE TRIGGER fail_close BEFORE UPDATE ON thread_items WHEN NEW.status='expired'
                     BEGIN SELECT RAISE(IGNORE); END;"
                }).unwrap();
                command(&st, &th.id, Cmd::Send("Resolve".into())).await.unwrap();
                wait_status(&st, &th.id, &["working"]).await;
                assert!(coordinator::take_notes(&st, &proj.id).is_empty());
                assert_eq!(st.store.item(&card.id).unwrap(), summary);
                let db = dir.path().join("reopened.sqlite");
                st.store.snapshot_to(&db).unwrap();
                let restart = AppState::new(Paths::under(dir.path()), Store::open(&db).unwrap(), Settings::default());
                restart.store.mark_threads_interrupted().unwrap();
                for state in [st.as_ref(), &restart] {
                    let reopened = thread_view(state, &th.id).await.unwrap();
                    let row = reopened.items.iter().find(|i| i.id == card.id).unwrap();
                    assert_eq!(row.status.as_deref(), Some("expired"));
                    assert!(row.data.is_none());
                    assert!(answer(state, &th.id, &row.id, true, false).await.is_err());
                }
                command(&st, &th.id, Cmd::Send("Finish".into())).await.unwrap();
            }
            wait_status(&st, &th.id, &["idle"]).await;
            stop_and_wait(&st, &th.id).await.unwrap();
            let history = st.store.items(&th.id, None).unwrap();
            assert_eq!(history.iter().filter(|i| i.kind == "approval").count(), 1);
            assert!(history.iter().any(|i| i.kind == "tool" && i.status.as_deref() == Some("error")));
            let after = thread_view(&st, &th.id).await.unwrap();
            assert!(after.items.iter().all(|i| i.kind != "approval" || (i.data.is_none() && i.status.as_deref() != Some("open"))));
            for output in [json!(history), json!(after), json!(*events.lock().unwrap()), json!(persisted_events(&st, &th.id))] {
                assert!(!output.to_string().contains("confidential-"));
            }
        }
    }

    #[tokio::test]
    async fn codex_file_approval_keeps_review_evidence_but_redacts_local_failures() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let (th, card) = queued_file_request(&st, &sink, &proj, "sensitive-local").await;
        let notes = coordinator::take_notes(&st, &proj.id).join("\n");
        assert!(notes.contains("test.md") && notes.contains("Expected contents"));
        assert_eq!(card.data.as_ref().unwrap()["fileChange"]["verified"], true);
        answer(&st, &th.id, &card.id, true, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        stop(&st, &th.id).await.unwrap();
        wait_status(&st, &th.id, &["stopped"]).await;
        for key in ["bad-status", "bad-exit", "snake"] {
            let row = st.store.item_by_ref(&th.id, "tool", key).unwrap().unwrap();
            assert_eq!(row.status.as_deref(), Some("error"));
            assert_eq!(row.text, "Run command");
            let data = row.data.unwrap();
            assert!(data["input"].is_null());
            assert_eq!(data["output"], "Command failed.");
        }
        let timeline = json!(st.store.items(&th.id, None).unwrap()).to_string();
        let emitted = json!(*events.lock().unwrap()).to_string();
        assert!(!timeline.contains("Expected contents") && !emitted.contains("Expected contents"));
        assert!(timeline.contains("approval decline") && emitted.contains("Command failed."));
        for output in [persisted_events(&st, &th.id), timeline, emitted, notes, json!(st.store.thread(&th.id).unwrap()).to_string()] {
            assert!(!output.contains("private-argv-marker"));
            assert!(!output.contains("private-local-marker") && !output.contains("/outside/private"));
        }
    }

    #[tokio::test]
    async fn codex_file_approval_cleanup_on_worker_errors() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        for scenario in ["duplicate-id", "broken-pipe", "unexpected-eof"] {
            let (th, card) = queued_file_request(&st, &sink, &proj, scenario).await;
            if scenario == "broken-pipe" {
                let err = answer(&st, &th.id, &card.id, true, false).await.unwrap_err();
                assert!(err.is::<std::io::Error>(), "{err}");
            } else {
                command(&st, &th.id, Cmd::Send("Trigger failure".into())).await.unwrap();
            }
            wait_status(&st, &th.id, &["failed"]).await;
            if scenario == "duplicate-id" {
                assert!(st.store.thread(&th.id).unwrap().error.unwrap().contains("reused"));
            }
            assert_expired(&st, &events, &th, &card);
            let raw = persisted_events(&st, &th.id);
            assert!(raw.contains("turn/started") && !raw.contains("Expected contents") && !raw.contains("test.md"));
        }
    }

    fn fixture_coordinator(st: &AppState, proj: &Project) -> String {
        let c = st.store.seat_thread(&proj.id, "coordinator").unwrap().unwrap();
        st.grants.issue(crate::mcp::Grant {
            owner: crate::mcp::Owner::Coordinator, thread_id: c.id, project_id: proj.id.clone()
        })
    }

    async fn approve_fixture(st: &Arc<AppState>, token: &str, th: &Thread, card: &Item) -> bool {
        let msg = json!({"token":token, "msg":{"id":42, "method":"tools/call", "params":{
            "name":"approve_worker_request", "arguments":{"id":th.id,"request":card.id,"allow":true}
        }}});
        let result = crate::mcp::handle_line(st, &msg.to_string()).await;
        result["result"]["isError"] == false
    }

    #[tokio::test]
    async fn managed_queued_denial_requires_current_coordinator_issuance() {
        let (_dir, st, sink, _, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let token = fixture_coordinator(&st, &proj);
        let (th, card) = queued_file_request(&st, &sink, &proj, "managed-create").await;
        let mut msg = json!({"token":token, "msg":{"id":1, "method":"tools/call", "params":{
            "name":"approve_worker_request", "arguments":{"id":th.id,"request":card.id,"allow":false}
        }}});
        // Capture the actual queued command before it reaches the worker.
        let (gate, mut pending) = tokio::sync::mpsc::unbounded_channel();
        let worker = st.workers.lock().await.insert(th.id.clone(), gate).unwrap();
        let state = st.clone();
        let input = msg.to_string();
        let first = tokio::spawn(async move { crate::mcp::handle_line(&state, &input).await });
        let queued = tokio::time::timeout(Duration::from_secs(3), pending.recv()).await.unwrap().unwrap();
        assert!(matches!(&queued, Cmd::Answer { allow:false, delegated:true, lease:Some(_), .. }));
        let prior = st.grants.get(&token).unwrap();
        st.grants.revoke_thread(&prior.thread_id);
        msg["token"] = json!(fixture_coordinator(&st, &proj));
        st.workers.lock().await.insert(th.id.clone(), worker.clone());
        worker.send(queued).unwrap();
        assert_eq!(first.await.unwrap()["result"]["isError"], true);
        assert_eq!(open_approval(&st, &th.id), card);
        let current = crate::mcp::handle_line(&st, &msg.to_string()).await;
        assert_eq!(current["result"]["isError"], false);
        wait_status(&st, &th.id, &["idle"]).await;
        assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("denied"));
        assert!(!PathBuf::from(th.worktree_path.unwrap()).join("test.md").exists());
        stop_and_wait(&st, &th.id).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn managed_removal_waits_for_publication_guard_and_child_exit() {
        // Stop the fake worker inside its final synchronous policy guard,
        // after Codex's terminal decline and before the filesystem commit.
        struct Paused {
            entered: StdMutex<Option<tokio::sync::oneshot::Sender<()>>>,
            release: StdMutex<std::sync::mpsc::Receiver<()>>,
        }
        impl file_approval::policy::Evaluator for Paused {
            fn stamp(&self, _: &AppState, t: &Thread) -> Result<String> { Ok(t.id.clone()) }
            fn permits(&self, _: &AppState, _: &Thread, req: &file_approval::policy::FileRequest) -> bool {
                req.tool == "Write" && req.path == "test.md"
            }
            fn with_current(&self, st: &AppState, t: &Thread, stamp: &str,
                commit: Box<dyn FnOnce() -> Result<()> + '_>) -> Result<()> {
                anyhow::ensure!(stamp == t.id, "wrong worker");
                if st.approval_reviews.lock().unwrap().is_empty() {
                    if let Some(entered) = self.entered.lock().unwrap().take() {
                        entered.send(()).unwrap();
                        tokio::task::block_in_place(||
                            self.release.lock().unwrap().recv_timeout(Duration::from_secs(5)))?;
                    }
                }
                commit()
            }
        }
        let (entered, inside) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let policy = Paused { entered: StdMutex::new(Some(entered)), release: StdMutex::new(resume) };
        let (_dir, st, sink, _, proj) = setup_with_policy(true, Some(Arc::new(policy)));
        enable_test_coordinator(&st, &proj);
        let token = fixture_coordinator(&st, &proj);
        let seat = st.grants.get(&token).unwrap();
        let (th, card) = queued_file_request(&st, &sink, &proj, "managed-create").await;
        let root = PathBuf::from(th.worktree_path.as_ref().unwrap());
        let state = st.clone();
        let worker = th.clone();
        let attempt = tokio::spawn(async move { approve_fixture(&state, &token, &worker, &card).await });
        tokio::time::timeout(Duration::from_secs(3), inside).await.unwrap().unwrap();
        let err = remove_after_shutdown(&st, &th.id, true, false, Duration::from_millis(50)).await.unwrap_err();
        assert!(err.to_string().contains("shutdown is unconfirmed"));
        assert!(root.join("a.txt").exists());
        assert!(is_running(&st, &th.id).await);
        st.grants.revoke_thread(&seat.thread_id);
        release.send(()).unwrap();
        assert!(!attempt.await.unwrap());
        stop_and_wait(&st, &th.id).await.unwrap();
        assert!(!root.join("test.md").exists());
        assert!(st.store.thread(&th.id).is_ok());
    }

    #[tokio::test]
    async fn managed_removal_requires_quiescence_even_when_worker_channel_closes() {
        let (_dir, st, sink, _, proj) = setup(true);
        let th = start_thread(st.clone(), sink, new(&proj, &st, BackendKind::Codex, "Removal")).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        stop_and_wait(&st, &th.id).await.unwrap();
        let root = PathBuf::from(th.worktree_path.unwrap());
        // Simulate a publisher still inside the synchronous guard and a
        // process whose command loop ended before reaping was confirmed.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(th.id.clone(), tx);
        for closed in [false, true] {
            if closed { rx.close(); }
            let err = remove_after_shutdown(&st, &th.id, true, false, Duration::from_millis(40)).await.unwrap_err();
            assert!(err.to_string().contains("shutdown is unconfirmed"));
            if !closed { assert!(matches!(rx.try_recv(), Ok(Cmd::Stop))); }
            assert!(root.join("a.txt").is_file());
            assert!(st.store.thread(&th.id).is_ok());
        }
        st.workers.lock().await.remove(&th.id);
        wait_for_shutdown(&st, &th.id, Duration::from_secs(1)).await.unwrap();
    }

    #[tokio::test]
    async fn managed_approval_cannot_publish_on_withdrawal_or_replacement_during_blocked_decline() {
        for scenario in ["inflight-withdraw", "inflight-replace"] {
            let (_dir, st, sink, events, proj) = setup(true);
            enable_test_coordinator(&st, &proj);
            let token = fixture_coordinator(&st, &proj);
            let (th, card) = queued_file_request(&st, &sink, &proj, scenario).await;
            let target = PathBuf::from(th.worktree_path.as_ref().unwrap()).join("test.md");
            assert!(!approve_fixture(&st, &token, &th, &card).await);
            tokio::time::timeout(Duration::from_secs(5), async {
                while !st.store.items(&th.id, None).unwrap().iter().any(|i| i.text == "Blocked decline consumed") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_expired(&st, &events, &th, &card);
            assert!(!approve_fixture(&st, &token, &th, &card).await);
            command(&st, &th.id, Cmd::Send("Finish".into())).await.unwrap();
            wait_status(&st, &th.id, &["idle"]).await;
            assert!(!target.exists());
            assert_eq!(st.store.items(&th.id, None).unwrap().iter().filter(|i| i.kind == "approval").count(), 1);
            stop_and_wait(&st, &th.id).await.unwrap();
            for output in [persisted_events(&st, &th.id), json!(*events.lock().unwrap()).to_string()] {
                assert!(!output.contains("replacement-private") && !output.contains("Expected contents"));
            }
        }
    }

    #[tokio::test]
    async fn managed_approval_requires_exact_terminal_file_decline() {
        for scenario in ["no-confirmation", "foreign-confirmation", "mismatch-confirmation", "withdraw-confirmation"] {
            let (_dir, st, sink, events, proj) = setup(true);
            enable_test_coordinator(&st, &proj);
            let (th, card) = queued_file_request(&st, &sink, &proj, scenario).await;
            let err = answer(&st, &th.id, &card.id, true, false).await.unwrap_err();
            assert!(err.to_string().contains("terminal file decline"), "{scenario}");
            wait_status(&st, &th.id, &["idle"]).await;
            assert_expired(&st, &events, &th, &card);
            assert!(!PathBuf::from(th.worktree_path.as_ref().unwrap()).join("test.md").exists());
            stop_and_wait(&st, &th.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn managed_production_no_grant_never_falls_back() {
        let (_dir, st, sink, _, proj) = setup_with_policy(true, None);
        enable_test_coordinator(&st, &proj);
        let token = fixture_coordinator(&st, &proj);
        let mut launch = new(&proj, &st, BackendKind::Codex, "No file grants");
        launch.task = "file-approval-fixture managed-create".into();
        let th = start_thread(st.clone(), sink, launch).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let card = open_approval(&st, &th.id);
        assert!(!worker::can_delegate_file(&st, &card));
        assert!(!approve_fixture(&st, &token, &th, &card).await);
        assert!(coordinator::take_notes(&st, &proj.id).is_empty());
        assert_eq!(open_approval(&st, &th.id), card);
        assert!(!PathBuf::from(th.worktree_path.unwrap()).join("test.md").exists());
        stop_and_wait(&st, &th.id).await.unwrap();
    }

    #[cfg(council_t12)]
    #[tokio::test]
    async fn managed_production_t12_scoped_create_and_revoke() {
        use council_permissions::Operation;
        let (_dir, st, sink, _, proj) = setup_with_policy(true, None);
        assert!(st.file_policy.is_some());
        enable_test_coordinator(&st, &proj);
        let token = fixture_coordinator(&st, &proj);
        let mut launch = new(&proj, &st, BackendKind::Codex, "T12 integration");
        let task = "file-approval-fixture managed-create";
        launch.task = task.into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        let file = PathBuf::from(th.worktree_path.as_ref().unwrap()).join("test.md");
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let grant = routine::Grant {
            scope: routine::scope(&th).unwrap(), tool: "Write".into(), operation: Operation::Edit,
            argv: vec![], target: String::new(), expires_ms: None, persistent: true, revoked: false,
        };
        let mut active = vec![grant.clone()];
        routine::save(&st, vec![], active.clone()).unwrap();
        // A new grant cannot elevate a session launched without one.
        assert!(!worker::can_delegate_file(&st, &open_approval(&st, &th.id)));
        stop_and_wait(&st, &th.id).await.unwrap();
        for scenario in ["revoke", "remove-policy", "grant"] {
            resume(st.clone(), sink.clone(), &th.id, Some(task.into())).await.unwrap();
            wait_status(&st, &th.id, &["waiting_for_you"]).await;
            let card = open_approval(&st, &th.id);
            assert!(worker::can_delegate_file(&st, &card));
            if scenario == "revoke" {
                let mut revoked = active.clone();
                revoked[0].revoked = true;
                routine::save(&st, active, revoked.clone()).unwrap();
                assert!(!worker::can_delegate_file(&st, &card));
                active = revoked.clone();
                active.push(grant.clone());
                routine::save(&st, revoked, active.clone()).unwrap();
                assert!(!worker::can_delegate_file(&st, &card));
            } else if scenario == "remove-policy" {
                let file = st.paths.config.join("permissions.json");
                let saved = st.paths.config.join("saved-policy");
                std::fs::rename(&file, &saved).unwrap();
                assert!(!worker::can_delegate_file(&st, &card));
                assert!(!approve_fixture(&st, &token, &th, &card).await);
                std::fs::rename(saved, file).unwrap();
                stop_and_wait(&st, &th.id).await.unwrap();
                continue;
            }
            assert_eq!(approve_fixture(&st, &token, &th, &card).await, scenario == "grant");
            assert!(!approve_fixture(&st, &token, &th, &card).await);
            assert_eq!(file.exists(), scenario == "grant");
            stop_and_wait(&st, &th.id).await.unwrap();
        }
        assert_eq!(std::fs::read_to_string(file).unwrap(), "Expected contents\n");
    }

    #[tokio::test]
    async fn managed_scoped_file_approval_checks_worker_stamp_request_and_final_revocation() {
        use super::file_approval::policy::{Evaluator, FileRequest};
        // A fixture for T12's stamp / with_current / permits contract. Only
        // this worker's exact local file is eligible, even for a coordinator.
        struct Scoped {
            epoch: StdMutex<u32>,
            permitted: StdMutex<Vec<&'static str>>,
            seen: StdMutex<Vec<String>>,
        }
        impl Evaluator for Scoped {
            fn stamp(&self, _: &AppState, worker: &Thread) -> Result<String> {
                Ok(format!("{}:{}", worker.id, self.epoch.lock().unwrap()))
            }

            fn with_current(&self, _: &AppState, worker: &Thread, expected: &str,
                commit: Box<dyn FnOnce() -> Result<()> + '_>) -> Result<()> {
                let epoch = self.epoch.lock().unwrap();
                anyhow::ensure!(expected == format!("{}:{}", worker.id, epoch), "stale");
                commit()
            }

            fn permits(&self, _: &AppState, worker: &Thread, req: &FileRequest) -> bool {
                assert!(self.epoch.try_lock().is_err());
                assert_eq!(worker.kind, "worker");
                assert_eq!(worker.worktree_path.as_deref(), Some(req.workspace.as_str()));
                assert_eq!(req.path, "test.md");
                self.seen.lock().unwrap().push(req.tool.into());
                self.permitted.lock().unwrap().pop() == Some(req.tool)
            }
        }
        for mode in ["grant", "stale", "revoked", "wrong-tool", "revoke-at-publication"] {
            let (_dir, mut st, sink, _, proj) = setup(true);
            let policy = Arc::new(Scoped {
                epoch: StdMutex::new(1),
                permitted: StdMutex::new(vec!["Write"; 20]),
                seen: Default::default(),
            });
            Arc::get_mut(&mut st).unwrap().file_policy = Some(policy.clone());
            enable_test_coordinator(&st, &proj);
            let token = fixture_coordinator(&st, &proj);
            let (th, card) = queued_file_request(&st, &sink, &proj, "managed-create").await;
            let file = PathBuf::from(th.worktree_path.as_ref().unwrap()).join("test.md");
            match mode {
                "stale" => *policy.epoch.lock().unwrap() = 2,
                "revoked" => policy.permitted.lock().unwrap().clear(),
                "wrong-tool" => *policy.permitted.lock().unwrap() = vec!["Edit"; 4],
                _ => {}
            }
            let notes = coordinator::take_notes(&st, &proj.id);
            let disclosed = notes.iter().any(|n| n.contains("Expected contents"));
            assert_eq!(disclosed, matches!(mode, "grant" | "revoke-at-publication"));
            if mode == "grant" {
                // A policy adapter can replace the callback error with its
                // own denial. Keep the safe recovery diagnostic for the user.
                let session = super::file_approval::policy::Session::launch(&st, &th);
                let intent = FileRequest {
                    tool: "Write", path: "test.md".into(),
                    workspace: th.worktree_path.clone().unwrap(),
                };
                let error = session.guard(&st, &th.id, Some(&intent), ||
                    Err(super::file_approval::PublicationFailure.into())).unwrap_err();
                assert!(error.is::<super::file_approval::PublicationFailure>());
                assert!(error.to_string().contains("without replacement"));
            }
            if mode == "revoke-at-publication" {
                // Permit the answer preflight but refuse the guard after the
                // duplicate provider write has been declined.
                *policy.permitted.lock().unwrap() = vec!["Write"];
            }
            let ok = approve_fixture(&st, &token, &th, &card).await;
            assert_eq!(ok, mode == "grant", "{mode}");
            assert!(!approve_fixture(&st, &token, &th, &card).await);
            if ok {
                wait_status(&st, &th.id, &["idle"]).await;
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "Expected contents\n");
                *policy.permitted.lock().unwrap() = vec!["Edit"; 20];
                command(&st, &th.id, Cmd::Send("file-approval-fixture managed-edit".into())).await.unwrap();
                wait_status(&st, &th.id, &["waiting_for_you"]).await;
                let edit = open_approval(&st, &th.id);
                assert_eq!(edit.data.as_ref().unwrap()["fileChange"]["managed"], false);
                assert!(!approve_fixture(&st, &token, &th, &edit).await);
                assert!(answer(&st, &th.id, &edit.id, true, false).await.is_err());
                answer(&st, &th.id, &edit.id, false, false).await.unwrap();
                wait_status(&st, &th.id, &["idle"]).await;
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "Expected contents\n");
                assert!(!policy.seen.lock().unwrap().iter().any(|s| s == "Edit"));
            } else {
                if mode == "revoke-at-publication" {
                    wait_status(&st, &th.id, &["idle"]).await;
                    assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some("expired"));
                }
                assert!(!file.exists());
            }
            stop_and_wait(&st, &th.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn managed_mcp_file_approval_creates_once_and_refuses_edits_without_safe_cleanup() {
        let (_dir, st, sink, events, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let token = fixture_coordinator(&st, &proj);
        let (th, first) = queued_file_request(&st, &sink, &proj, "managed-create").await;
        let root = PathBuf::from(st.store.thread(&th.id).unwrap().worktree_path.unwrap());
        let file = root.join("test.md");
        assert!(!file.exists());
        assert_eq!(first.data.as_ref().unwrap()["fileChange"]["managed"], true);
        for i in 0..2 {
            if i == 1 {
                command(&st, &th.id, Cmd::Send("file-approval-fixture managed-edit".into())).await.unwrap();
                wait_status(&st, &th.id, &["waiting_for_you"]).await;
            }
            let card = open_approval(&st, &th.id);
            let evidence = &card.data.as_ref().unwrap()["fileChange"];
            assert_eq!(evidence["verified"], true);
            assert_eq!(evidence["managed"], i == 0);
            assert_eq!(approve_fixture(&st, &token, &th, &card).await, i == 0);
            if i == 1 {
                assert!(evidence["changes"][0]["diff"].as_str().unwrap().contains("# Revised"));
                assert!(answer(&st, &th.id, &card.id, true, false).await.is_err());
                answer(&st, &th.id, &card.id, false, false).await.unwrap();
            }
            wait_status(&st, &th.id, &["idle"]).await;
            assert!(!approve_fixture(&st, &token, &th, &card).await);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "Expected contents\n");
            assert_eq!(st.store.item(&card.id).unwrap().status.as_deref(), Some(if i == 0 { "approved" } else { "denied" }));
        }
        stop_and_wait(&st, &th.id).await.unwrap();
        let history = st.store.items(&th.id, None).unwrap();
        assert_eq!(history.iter().filter(|i| i.kind == "approval").count(), 2);
        assert_eq!(history.iter().filter(|i| i.kind == "assistant" && i.text.contains("approval decline")).count(), 2);
        assert!(!std::fs::read_dir(root).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".council-patch-")));
        for log in [json!(history).to_string(), json!(*events.lock().unwrap()).to_string(), persisted_events(&st, &th.id)] {
            assert!(!log.contains("# Revised") && !log.contains("Expected contents"));
        }
    }

    #[tokio::test]
    async fn managed_file_approval_revocation_and_scope_are_checked_at_publication() {
        for scenario in ["revoke", "profile", "withdraw", "symlink", "scope", "scoped-policy", "escape-fixture"] {
            let (dir, st, sink, _, proj) = setup(true);
            let mut project = enable_test_coordinator(&st, &proj);
            let token = fixture_coordinator(&st, &proj);
            let mut launch = new(&proj, &st, BackendKind::Codex, "Managed document");
            let mode = if scenario == "withdraw" { "abort-expiry" } else { scenario };
            launch.task = format!("file-approval-fixture managed-{mode}");
            let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
            wait_status(&st, &th.id, &["waiting_for_you"]).await;
            let card = open_approval(&st, &th.id);
            let file = PathBuf::from(st.store.thread(&th.id).unwrap().worktree_path.unwrap()).join("test.md");
            let outside = dir.path().join("outside.md");
            std::fs::write(&outside, "intact").unwrap();
            let grant = st.grants.get(&token).unwrap();
            let lease = st.grants.lease(&grant).unwrap();
            match scenario {
                "revoke" => {
                    st.grants.revoke_thread(&grant.thread_id);
                    let _replacement = fixture_coordinator(&st, &proj);
                    // An already queued handle cannot use an equivalent replacement.
                    assert!(answer_with_lease(&st,&th.id,&card.id,true,false,true,Some(lease)).await.is_err());
                }
                "profile" => {
                    st.store.conn().execute("UPDATE threads SET profile='read_only' WHERE id=?1", [&th.id]).unwrap();
                }
                "withdraw" => {
                    command(&st, &th.id, Cmd::Send("Withdraw".into())).await.unwrap();
                    wait_status(&st, &th.id, &["working"]).await;
                }
                "symlink" => {
                    std::os::unix::fs::symlink(&outside, &file).unwrap();
                }
                "scoped-policy" => {
                    // Isolated config only. Even an empty T12 policy cannot fall back.
                    std::fs::write(st.paths.config.join("permissions.json"), "[]").unwrap();
                }
                "scope" => {
                    project.worker_tools.coordinator_approves = false;
                    st.store.update_project(&proj.id, &project).unwrap();
                }
                _ => assert_eq!(card.data.as_ref().unwrap()["fileChange"]["verified"], false),
            }
            assert!(!approve_fixture(&st, &token, &th, &card).await, "{scenario}");
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), "intact");
            assert!(!file.exists() || file.is_symlink());
            assert!(!file.parent().unwrap().parent().unwrap().join("outside.md").exists());
            stop_and_wait(&st, &th.id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn codex_file_approval_no_delegated_write_even_before_late_symlink_swap() {
        let (dir, st, sink, _, proj) = setup(true);
        enable_test_coordinator(&st, &proj);
        let mut launch = new(&proj, &st, BackendKind::Codex, "Late swap");
        launch.task = "file-approval-fixture late-swap".into();
        let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
        wait_status(&st, &th.id, &["waiting_for_you"]).await;
        let card = open_approval(&st, &th.id);
        assert!(!worker::can_delegate_file(&st, &card));
        let root = PathBuf::from(st.store.thread(&th.id).unwrap().worktree_path.unwrap());
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        // A coordinator decision made before substitution must never release a write.
        let err = answer_request(&st, &th.id, &card.id, true, false, true).await.unwrap_err();
        assert!(err.to_string().contains("write-time containment"));
        std::os::unix::fs::symlink(&outside, root.join("docs")).unwrap();
        assert!(answer(&st, &th.id, &card.id, true, false).await.is_err());
        assert!(answer_request(&st, &th.id, &card.id, false, false, true).await.is_err());
        answer(&st, &th.id, &card.id, false, false).await.unwrap();
        wait_status(&st, &th.id, &["idle"]).await;
        assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.text.contains("approval decline")));
        assert!(!outside.join("test.md").exists());
        stop_and_wait(&st, &th.id).await.unwrap();
    }

    #[tokio::test]
    async fn codex_file_approval_checks_live_policy_and_worker_scope() {
        let (_dir, st, sink, _ev, proj) = setup(true);
        let mut project = enable_test_coordinator(&st, &proj);
        for profile in ["edit_in_worktree", "read_only"] {
            let mut launch = new(&proj, &st, BackendKind::Codex, "File test");
            launch.task = "file-approval-fixture".into();
            launch.profile = profile.into();
            let th = start_thread(st.clone(), sink.clone(), launch).await.unwrap();
            wait_status(&st, &th.id, &["waiting_for_you"]).await;
            let a = open_approval(&st, &th.id);
            let card = &a.data.as_ref().unwrap()["fileChange"];
            assert!(!json!(a).to_string().contains("other.txt"));
            assert!(answer(&st, &th.id, &a.id, true, true).await.is_err());
            if profile == "read_only" {
                assert!(coordinator::approval_routine(&a).is_none());
                assert_eq!(card, &json!({"verified":false,"changes":[]}));
                assert!(coordinator::take_notes(&st, &proj.id).is_empty());
                let timeline = json!(st.store.items(&th.id, None).unwrap()).to_string();
                assert!(!timeline.contains("Expected contents") && !timeline.contains("test.md"));
                assert!(answer(&st, &th.id, &a.id, true, false).await.is_err());
                answer(&st, &th.id, &a.id, false, false).await.unwrap();
            } else {
                assert_eq!(card["changes"][0]["diff"], "Expected contents\n");
                assert_eq!(card["changes"][0]["path"], "test.md");
                let note = tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        if let Some(note) = coordinator::take_notes(&st, &proj.id).pop() { break note; }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.unwrap();
                assert!(note.contains("test.md") && note.contains("Expected contents") && !note.contains("other.txt"));
                assert!(note.contains(&a.id));
                assert!(coordinator::approval_routine(&a).unwrap().contains("test.md"));
                let live = Arc::new(());
                coordinator::queue_review(&st, &sink, &a, Arc::downgrade(&live)).await;
                project.worker_tools.coordinator_approves = false;
                st.store.update_project(&proj.id, &project).unwrap();
                assert!(coordinator::take_notes(&st, &proj.id).is_empty(), "revoked before delivery");
                coordinator::queue_review(&st, &sink, &a, Arc::downgrade(&live)).await;
                assert!(coordinator::take_notes(&st, &proj.id).is_empty(), "disabled at enqueue");
                assert!(answer_request(&st, &th.id, &a.id, true, false, true).await.is_err());
                project.worker_tools.coordinator_approves = true;
                st.store.update_project(&proj.id, &project).unwrap();
                assert!(answer_request(&st, &th.id, &a.id, true, false, true).await.unwrap_err().to_string().contains("grant"));
                answer(&st, &th.id, &a.id, true, false).await.unwrap();
            }
            wait_status(&st, &th.id, &["idle"]).await;
            let expected = "approval decline";
            assert_eq!(PathBuf::from(st.store.thread(&th.id).unwrap().worktree_path.unwrap()).join("test.md").exists(), profile != "read_only");
            assert!(st.store.items(&th.id, None).unwrap().iter().any(|i| i.kind == "assistant" && i.text.contains(expected)));
            assert!(answer(&st, &th.id, &a.id, true, false).await.is_err());
            stop(&st, &th.id).await.unwrap();
            wait_status(&st, &th.id, &["stopped"]).await;
        }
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
        assert!(items.iter().any(|i| i.kind == "tool" && i.text == "Run command" && i.status.as_deref() == Some("ok")));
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
                        let allow = probe_approval(&st, id, &i, true);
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
                        let allow = probe_approval(&st, id, &i, false);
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
