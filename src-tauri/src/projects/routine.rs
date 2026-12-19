//! Desktop grant storage and the common adapter for CLI approvals and Council tools.
//! Never infer authority from the model's reason, title, cwd or recommended decision.
use crate::settings::Settings;
use crate::{
    state::{AppState, Shared},
    store::{now_ms, Item, Thread},
};
use anyhow::{ensure, Result};
pub use council_permissions::{evaluate, Context, Grant, Request, Scope};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, sync::Mutex};

fn security_settings(s: &Settings) -> Value {
    serde_json::json!([
        s.claude_path,
        s.codex_path,
        s.gh_path,
        s.allowed_sites,
        s.command_allowlist,
        s.mcp_servers,
        s.github_enabled,
        s.github_confirm_writes,
        s.coordinator_delegates,
        s.web_research,
        s.worker_rules,
        s.coordinator_rules,
        s.visual_rules,
        s.reviewer_rules
    ])
}

fn policy(st: &AppState, project: &str) -> Result<String> {
    let p = st.store.project(project)?;
    let inputs = serde_json::json!([
        security_settings(&st.settings()),
        p.worker_tools,
        p.repo_path,
        p.base_branch,
        p.github_repo,
        p.board,
        p.instructions,
        p.coordinator_rules,
        p.coordinator_prompt,
        p.coordinator_account_id,
        p.reviewer_account_id
    ]);
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&inputs)?)
    ))
}

#[cfg(test)]
tokio::task_local! {
    // Advance just the current test's policy clock across an outstanding lookup.
    pub(crate) static STAMP_TIME: std::cell::Cell<i64>;
}

// A CLI launch, its MCP token and a running fixture all use the same snapshot.
// Include the row index so revoke + regrant cannot revive the old session.
pub fn stamp(st: &AppState, t: &Thread) -> Result<String> {
    let rows = load(st)?;
    let scoped = rows.iter().any(|g| g.scope.project == t.project_id);
    // Legacy sessions carry no scoped authority. First opt-in invalidates every legacy launch.
    // A project seat must also pause on a workspace or account change before
    // the project's first grant, so its live session can never follow the move.
    // Read-only workers can record publication verdicts even before opt-in.
    // Bind them to the same review policy as dedicated reviewer seats.
    if !scoped && t.kind == "worker" && t.profile != "read_only" {
        return Ok("legacy".into());
    }
    let now = now_ms();
    #[cfg(test)]
    let now = STAMP_TIME.try_with(|clock| clock.get()).unwrap_or(now);
    let scope = scope(t);
    let active: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, g)| {
            Some(&g.scope) == scope.as_ref()
                && !g.revoked
                && g.expires_ms.map_or(true, |end| now < end)
        })
        .collect();
    let data = serde_json::json!([
        policy(st, &t.project_id)?,
        scoped,
        active,
        t.profile,
        t.visual,
        t.kind,
        t.worktree_path,
        t.account_id,
        t.cloud
    ]);
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&data)?)))
}

pub(crate) fn with_current<T>(st: &AppState, id: &str, expected: &str, write: impl FnOnce() -> Result<T>) -> Result<T> {
    let _lock = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    ensure!(current(st, id, expected), "The session policy expired while waiting for confirmation");
    write()
}

pub fn current(st: &AppState, id: &str, expected: &str) -> bool {
    st.store
        .thread(id)
        .and_then(|t| stamp(st, &t))
        .is_ok_and(|p| p == expected)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    grant: Grant,
    policy: String,
}

pub fn invalidate_settings(st: &AppState, next: &Settings) -> Result<()> {
    if security_settings(&st.settings()) != security_settings(next) {
        invalidate(st, None)?;
    }
    Ok(())
}

pub fn invalidate(st: &AppState, project: Option<&str>) -> Result<()> {
    let before = load(st)?;
    let mut next = before.clone();
    for g in &mut next {
        if project.map_or(true, |id| id == g.scope.project) {
            g.revoked = true;
        }
    }
    if next != before {
        save(st, before, next)?;
    }
    Ok(())
}

static SAVE: Mutex<()> = Mutex::new(());

/// Called under the workers lock at registration, then before every dispatch.
/// A concurrent grant save either completes first, or sees a registered worker.
pub(super) fn check_cloud(st: &AppState, id: &str) -> Result<()> {
    let _lock = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let t = st.store.thread(id)?;
    super::cloud::check_profile(&t.profile)?;
    ensure!(t.cloud && !scoped(st, &t.project_id), "Cloud sessions cannot enforce local grants");
    Ok(())
}

fn load(st: &AppState) -> Result<Vec<Grant>> {
    let file = st.paths.config.join("permissions.json");
    match fs::read(file) {
        Ok(bytes) => {
            let mut policies = std::collections::HashMap::new();
            match serde_json::from_slice::<Vec<Saved>>(&bytes) {
                Ok(rows) => Ok(rows
                    .into_iter()
                    .map(|row| {
                        let mut g = row.grant;
                        let expected = policies
                            .entry(g.scope.project.clone())
                            .or_insert_with(|| policy(st, &g.scope.project).ok());
                        if expected.as_ref() != Some(&row.policy) {
                            g.revoked = true
                        }
                        g
                    })
                    .collect()),
                // Older unbound rows are history only. Never silently adopt an old permission.
                Err(_) => Ok(serde_json::from_slice::<Vec<Grant>>(&bytes)?
                    .into_iter()
                    .map(|mut g| {
                        g.revoked = true;
                        g
                    })
                    .collect()),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn coordinator_scope(st: &AppState, project: &crate::store::Project) -> Result<Scope> {
    let dir = super::coordinator::workspace(st, project);
    ensure!(dir.is_absolute(), "Coordinator workspace must be local");
    Ok(Scope {
        project: project.id.clone(),
        role: "coordinator".into(),
        device: "this".into(),
        workspace: dir.into_os_string().into_string().map_err(|_| anyhow::anyhow!("Invalid coordinator workspace"))?,
    })
}

/// Settings can bind a coordinator grant before the seat has been started.
#[tauri::command]
pub fn coordinator_grant_scope(st: tauri::State<'_, Shared>, project_id: String) -> Result<Scope, String> {
    st.store.project(&project_id).and_then(|project| coordinator_scope(&st, &project)).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn grants_get(st: tauri::State<'_, Shared>) -> Result<Vec<Grant>, String> {
    load(&st).map_err(|e| e.to_string())
}

// Append and revoke only. A stale Settings tab cannot restore a revoked grant.
pub(crate) fn save(st: &AppState, before: Vec<Grant>, next: Vec<Grant>) -> Result<()> {
    let _lock = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    ensure!(load(st)? == before, "Permissions changed. Reopen Settings.");
    ensure!(next.len() >= before.len(), "Revoke grants individually");
    for (old, new) in before.iter().zip(&next) {
        let mut expected = old.clone();
        expected.revoked |= new.revoked;
        ensure!(&expected == new, "Existing permissions can only be revoked");
    }
    for g in &next[before.len()..] {
        ensure!(
            g.valid() && !g.revoked && g.expires_ms.map_or(true, |end| end > now_ms()),
            "Invalid scope, tool, target or expiration"
        );
        let project = st.store.project(&g.scope.project)?;
        if g.scope.role == "coordinator" {
            ensure!(g.scope == coordinator_scope(st, &project)?, "Coordinator workspace changed. Reopen Settings.");
            let target = if g.tool == "board_list" { project.board } else { project.github_repo };
            ensure!(target.as_deref() == Some(g.target.as_str()), "Coordinator target changed. Reopen Settings.");
        }
        for t in st.store.threads(Some(&g.scope.project))? {
            if t.cloud
                || t.worktree_path
                    .as_deref()
                    .and_then(crate::devices::split)
                    .is_some()
            {
                // Never await workers while holding SAVE. Registration holds
                // workers while checking SAVE, so contention must fail closed.
                ensure!(
                    st.workers.try_lock().is_ok_and(|w| !w.contains_key(&t.id)),
                    "Finish remote and cloud sessions before enabling local grants"
                );
                ensure!(
                    matches!(
                        t.status.as_str(),
                        "stopped" | "done" | "failed" | "usage_limit"
                    ),
                    "Finish remote and cloud sessions before enabling local grants"
                );
            }
        }
    }
    fs::create_dir_all(&st.paths.config)?;
    let tmp = st.paths.config.join("permissions.json.tmp");
    let rows = next
        .into_iter()
        .map(|grant| -> Result<Saved> {
            let policy = if grant.revoked {
                String::new()
            } else {
                policy(st, &grant.scope.project)?
            };
            Ok(Saved { grant, policy })
        })
        .collect::<Result<Vec<_>>>()?;
    fs::write(&tmp, serde_json::to_vec_pretty(&rows)?)?;
    fs::rename(tmp, st.paths.config.join("permissions.json"))?;
    Ok(())
}

#[tauri::command]
pub fn grants_set(
    st: tauri::State<'_, Shared>,
    before: Vec<Grant>,
    next: Vec<Grant>,
) -> Result<(), String> {
    save(&st, before, next).map_err(|e| e.to_string())
}

pub fn scoped(st: &AppState, project: &str) -> bool {
    load(st).map_or(true, |list| list.iter().any(|g| g.scope.project == project))
}

pub fn scope(t: &Thread) -> Option<Scope> {
    if t.cloud
        || !matches!(
            t.profile.as_str(),
            "edit_in_worktree" | "edit_and_push" | "read_only"
        )
    {
        return None;
    }
    let path = t.worktree_path.as_deref()?;
    let (device, workspace) = match crate::devices::split(path) {
        Some(_) => return None,
        None => ("this", path),
    };
    Some(Scope {
        project: t.project_id.clone(),
        role: t.kind.clone(),
        device: device.into(),
        workspace: workspace.into(),
    })
}

pub fn permits(st: &AppState, t: &Thread, request: Request<'_>) -> bool {
    let (Some(scope), Ok(grants)) = (scope(t), load(st)) else {
        return false;
    };
    if t.kind == "coordinator" && !st.store.project(&t.project_id)
        .and_then(|p| coordinator_scope(st, &p)).is_ok_and(|expected| expected == scope) {
        return false;
    }
    if t.visual && !matches!(request, Request::Github { .. }) {
        return false;
    }
    // Browser permissions require the project tool switches and the delegated approval path.
    if matches!(request, Request::Browser { .. }) {
        return false;
    }
    evaluate(
        &grants,
        &Context {
            allowed_sites: &[],
            scope: &scope,
            writable: t.profile != "read_only",
            now_ms: now_ms(),
        },
        request,
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Owner,
    Automatic,
    Coordinator,
}

pub fn route(st: &AppState, t: &Thread, tool: &str, input: &Value) -> Route {
    let (Some(scope), Ok(grants), Ok(project)) =
        (scope(t), load(st), st.store.project(&t.project_id))
    else {
        return Route::Owner;
    };
    let settings = st.settings();
    let ctx = Context {
        allowed_sites: &settings.allowed_sites,
        scope: &scope,
        writable: t.profile != "read_only",
        now_ms: now_ms(),
    };
    if (tool == "commandExecution" && t.backend != "codex") || t.visual || !council_permissions::approval(&grants, &ctx, tool, input) {
        return Route::Owner;
    }
    if tool.starts_with("mcp__browser__") {
        if t.backend != "claude"
            || !project.worker_tools.coordinator_approves
            || project.worker_tools.mcp_off.iter().any(|n| n == "browser")
            || !settings
                .mcp_servers
                .iter()
                .any(|m| m.name == "browser" && m.enabled)
        {
            return Route::Owner;
        }
        return Route::Coordinator;
    }
    Route::Automatic
}

pub fn delegated(st: &AppState, t: &Thread, i: &Item) -> Option<String> {
    let data = i.data.as_ref()?;
    let tool = data["tool"].as_str()?;
    (i.thread_id == t.id
        && i.kind == "approval"
        && i.status.as_deref() == Some("open")
        && route(st, t, tool, &data["input"]) == Route::Coordinator)
        .then(|| format!("{tool} {}", data["input"]["url"]))
}
