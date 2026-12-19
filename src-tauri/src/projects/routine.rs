//! Desktop grant storage and the common adapter for CLI approvals and Council tools.
//! Never infer authority from the model's reason, title, cwd or recommended decision.
use crate::{
    state::{AppState, Shared},
    store::{now_ms, Item, Thread},
};
use anyhow::{ensure, Result};
pub use council_permissions::{evaluate, Context, Grant, Request, Scope};
use serde_json::Value;
use std::{fs, sync::Mutex};

static SAVE: Mutex<()> = Mutex::new(());

fn load(st: &AppState) -> Result<Vec<Grant>> {
    let file = st.paths.config.join("permissions.json");
    match fs::read(file) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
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
        st.store.project(&g.scope.project)?;
    }
    fs::create_dir_all(&st.paths.config)?;
    let tmp = st.paths.config.join("permissions.json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&next)?)?;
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
        Some(("this", _)) => return None,
        Some(pair) => pair,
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
    evaluate(
        &grants,
        &Context {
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
    let ctx = Context {
        scope: &scope,
        writable: t.profile != "read_only",
        now_ms: now_ms(),
    };
    if t.visual || !council_permissions::approval(&grants, &ctx, tool, input) {
        return Route::Owner;
    }
    if tool.starts_with("mcp__browser__") {
        let settings = st.settings();
        if !project.worker_tools.coordinator_approves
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
