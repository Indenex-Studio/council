//! The coordinator's setup tools: read Council's configuration for its project, and propose changes to
//! Settings and the project. Every change is shown to the user as an Allow/Deny card with the exact
//! before → after (always, whatever the GitHub confirmation setting says), and validated like the
//! Settings page. Signing in, adding shared tools, desktop control and account connectors stay with the
//! user.

use crate::settings::Settings;
use crate::state::AppState;
use crate::store::{Project, ProjectInput};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::Path;

fn names(st: &AppState, ids: &[String]) -> Vec<String> {
    ids.iter().filter_map(|id| st.store.account(id).ok().map(|a| a.name)).collect()
}

/// What's configured, and what looks missing, for the coordinator to walk the user through.
pub fn overview(st: &AppState, p: &Project) -> Value {
    let s = st.settings();
    let accounts: Vec<Value> = st
        .store
        .accounts()
        .unwrap_or_default()
        .iter()
        .map(|a| json!({"name": a.name, "backend": a.kind.as_str(), "at_usage_limit": crate::chats::exhausted(st, &a.id), "web_sessions_refused": crate::orchestration::web_refusal::held(&st.store, &a.id)}))
        .collect();
    let repo_files: Vec<&str> = p.repo_path.as_deref().map(|r| ["AGENTS.md", "CLAUDE.md", "COORDINATION.md", ".claude/skills", ".claude/settings.json"].into_iter().filter(|f| Path::new(r).join(f).exists()).collect()).unwrap_or_default();
    let mut todo: Vec<String> = vec![];
    if p.reviewer_account_id.is_none() {
        todo.push("No second seat: pick one (e.g. ChatGPT) for second opinions, reviews and group chats.".into());
    }
    if p.github_repo.is_some() && !s.github_enabled {
        todo.push("The project has a GitHub repo but GitHub features are off in Settings.".into());
    }
    if s.github_enabled && p.github_repo.is_none() {
        todo.push("GitHub features are on but this project has no GitHub repo set.".into());
    }
    if p.github_repo.is_some() && p.board.is_none() {
        todo.push("No GitHub Projects board picked for this project.".into());
    }
    if repo_files.iter().any(|f| f.starts_with("CLAUDE") || f.starts_with(".claude")) && !p.worker_tools.repo_settings {
        todo.push("The repo has CLAUDE.md or .claude files, but Claude doesn't load them (project switch off).".into());
    }
    if p.default_worker_accounts.is_empty() {
        todo.push("No default worker accounts for this project.".into());
    }
    if s.allowed_sites.is_empty() {
        todo.push("No allowed websites: every web fetch by a worker asks the user.".into());
    }
    json!({
        "project": {
            "name": p.name, "repo_path": p.repo_path, "github_repo": p.github_repo, "board": p.board,
            "coordinator": names(st, &p.coordinator_account_id.iter().cloned().collect::<Vec<_>>()).first(),
            "second_seat": names(st, &p.reviewer_account_id.iter().cloned().collect::<Vec<_>>()).first(),
            "both_reply": p.both_reply,
            "default_worker_accounts": names(st, &p.default_worker_accounts),
            "instructions": p.instructions,
            "coordinator_rules": p.coordinator_rules,
            "switches": {
                "repo_settings (Claude loads the repo's CLAUDE.md/skills/.claude settings)": p.worker_tools.repo_settings,
                "coordinator_approves (you may approve routine worker commands)": p.worker_tools.coordinator_approves,
                "codex_browser (Codex's built-in browser)": p.worker_tools.codex_browser,
                "player_reports (Council imports problems players report and starts workers on the bugs)": p.worker_tools.player_reports,
                "codex_computer_use (user-only)": p.worker_tools.codex_computer_use,
                "account_connectors (user-only)": p.worker_tools.account_connectors,
            },
            "shared_tools_off_for_this_project": p.worker_tools.mcp_off,
            "repo_files_found": repo_files,
        },
        "settings": {
            "allowed_sites": s.allowed_sites, "allowed_commands": s.command_allowlist,
            "claude_model": s.claude_model, "codex_model": s.codex_model, "max_workers": s.max_workers,
            "github_enabled": s.github_enabled, "github_confirm_writes": s.github_confirm_writes,
            "auto_update": s.auto_update, "notifications": s.notifications,
            "shared_tools": s.mcp_servers.iter().map(|m| json!({"name": m.name, "enabled": m.enabled})).collect::<Vec<_>>(),
        },
        "accounts": accounts,
        "looks_missing": todo,
        "only_the_user_can": ["sign in to Claude/ChatGPT/GitHub accounts (in a terminal)", "add or remove shared tools (MCP servers) and install software", "turn on Codex computer use or account connectors", "add accounts"],
    })
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
}

fn edit_list(list: &mut Vec<String>, add: &[String], remove: &[String], what: &str, diff: &mut Vec<String>) {
    for a in add {
        if !list.contains(a) {
            list.push(a.clone());
            diff.push(format!("{what}: add {a}"));
        }
    }
    for r in remove {
        if let Some(i) = list.iter().position(|x| x == r) {
            list.remove(i);
            diff.push(format!("{what}: remove {r}"));
        }
    }
}

/// The new Settings and a readable list of changes (empty = nothing to do). Validated.
pub fn settings_change(cur: &Settings, a: &Value) -> Result<(Settings, Vec<String>)> {
    let mut s = cur.clone();
    let mut diff = vec![];
    let sites: Vec<String> = strs(&a["add_allowed_sites"]).into_iter().map(|x| x.to_lowercase()).collect();
    edit_list(&mut s.allowed_sites, &sites, &strs(&a["remove_allowed_sites"]), "Allowed websites", &mut diff);
    edit_list(&mut s.command_allowlist, &strs(&a["add_allowed_commands"]), &strs(&a["remove_allowed_commands"]), "Allowed commands", &mut diff);
    for (key, field, label) in [("claude_model", &mut s.claude_model, "Claude model"), ("codex_model", &mut s.codex_model, "Codex model")] {
        if let Some(v) = a[key].as_str() {
            if v.trim() != field.as_str() {
                let before = if field.is_empty() { "(CLI default)".to_string() } else { field.clone() };
                diff.push(format!("{label}: {before} → {}", if v.trim().is_empty() { "(CLI default)" } else { v.trim() }));
                *field = v.trim().to_string();
            }
        }
    }
    if let Some(n) = a["max_workers"].as_u64() {
        if n as u32 != s.max_workers {
            diff.push(format!("Workers at once: {} → {n}", s.max_workers));
            s.max_workers = n as u32;
        }
    }
    for (key, field, label) in [
        ("github_enabled", &mut s.github_enabled, "GitHub features"),
        ("github_confirm_writes", &mut s.github_confirm_writes, "Ask before the coordinator changes GitHub"),
        ("auto_update", &mut s.auto_update, "Automatic updates"),
        ("notifications", &mut s.notifications, "Desktop notifications"),
    ] {
        if let Some(v) = a[key].as_bool() {
            if v != *field {
                diff.push(format!("{label}: {} → {}", if *field { "on" } else { "off" }, if v { "on" } else { "off" }));
                *field = v;
            }
        }
    }
    s.validate()?;
    Ok((s, diff))
}

/// The new project fields and a readable list of changes. Validated by the store when saved.
pub fn project_change(st: &AppState, p: &Project, a: &Value) -> Result<(ProjectInput, Vec<String>)> {
    let mut i = crate::projects::project_input(p);
    let mut diff = vec![];
    let account = |name: &str| -> Result<String> {
        st.store.accounts()?.into_iter().find(|x| x.name.eq_ignore_ascii_case(name.trim()) || x.id == name).map(|x| x.id).with_context(|| format!("No account named {name:?}"))
    };
    if let Some(r) = a["github_repo"].as_str() {
        let r = r.trim();
        if !r.is_empty() && !r.contains('/') {
            bail!("github_repo looks like owner/name");
        }
        diff.push(format!("GitHub repo: {} → {}", p.github_repo.as_deref().unwrap_or("none"), if r.is_empty() { "none" } else { r }));
        i.github_repo = (!r.is_empty()).then(|| r.to_string());
    }
    if let Some(b) = a["board"].as_str() {
        let b = b.trim();
        if !b.is_empty() {
            crate::github::board::parse_ref(b)?;
        }
        diff.push(format!("Board: {} → {}", p.board.as_deref().unwrap_or("none"), if b.is_empty() { "none" } else { b }));
        i.board = (!b.is_empty()).then(|| b.to_string());
    }
    if let Some(n) = a["second_seat"].as_str() {
        let id = if n.trim().is_empty() || n.eq_ignore_ascii_case("none") { None } else { Some(account(n)?) };
        if id.is_some() && id == p.coordinator_account_id {
            bail!("The second seat must be a different account from the coordinator");
        }
        diff.push(format!("Second seat: {} → {}", names(st, &p.reviewer_account_id.iter().cloned().collect::<Vec<_>>()).first().map(String::as_str).unwrap_or("none"), names(st, &id.iter().cloned().collect::<Vec<_>>()).first().map(String::as_str).unwrap_or("none")));
        i.reviewer_account_id = id;
    }
    if let Some(v) = a["both_reply"].as_bool() {
        diff.push(format!("Both seats reply: {} → {}", p.both_reply, v));
        i.both_reply = v;
    }
    if a["default_worker_accounts"].is_array() {
        let ids = strs(&a["default_worker_accounts"]).iter().map(|n| account(n)).collect::<Result<Vec<_>>>()?;
        diff.push(format!("Default worker accounts: {} → {}", names(st, &p.default_worker_accounts).join(", "), names(st, &ids).join(", ")));
        i.default_worker_accounts = ids;
    }
    for (key, label) in [("repo_settings", "Claude loads the repo's CLAUDE.md, skills and .claude settings"), ("coordinator_approves", "Coordinator approves routine worker commands"), ("codex_browser", "Codex built-in browser")] {
        if let Some(v) = a[key].as_bool() {
            let field = match key {
                "repo_settings" => &mut i.worker_tools.repo_settings,
                "coordinator_approves" => &mut i.worker_tools.coordinator_approves,
                _ => &mut i.worker_tools.codex_browser,
            };
            if *field != v {
                diff.push(format!("{label}: {} → {}", if *field { "on" } else { "off" }, if v { "on" } else { "off" }));
                *field = v;
            }
        }
    }
    let r = &mut i.worker_tools.player_reports;
    if let Some(v) = a["player_reports"].as_bool().filter(|v| *v != r.enabled) {
        diff.push(format!("Start work on player reports automatically: {} → {}", if r.enabled { "on" } else { "off" }, if v { "on" } else { "off" }));
        r.enabled = v;
    }
    for (key, label, field) in [("player_reports_title", "Player reports have a title that starts with", &mut r.title_prefix), ("player_reports_label", "Player reports have the label", &mut r.label)] {
        if let Some(v) = a[key].as_str().map(str::trim).filter(|v| v != field) {
            diff.push(format!("{label}: {} → {}", if field.is_empty() { "(any)" } else { field.as_str() }, if v.is_empty() { "(any)" } else { v }));
            *field = v.to_owned();
        }
    }
    let known: Vec<String> = st.settings().mcp_servers.iter().map(|m| m.name.clone()).collect();
    for t in strs(&a["tools_off"]) {
        if !known.contains(&t) {
            bail!("No shared tool named {t:?}");
        }
        if !i.worker_tools.mcp_off.contains(&t) {
            i.worker_tools.mcp_off.push(t.clone());
            diff.push(format!("Shared tool {t}: off for this project"));
        }
    }
    for t in strs(&a["tools_on"]) {
        if let Some(k) = i.worker_tools.mcp_off.iter().position(|x| *x == t) {
            i.worker_tools.mcp_off.remove(k);
            diff.push(format!("Shared tool {t}: on for this project"));
        }
    }
    if let Some(text) = a["instructions"].as_str() {
        let text = text.trim();
        if text.len() > 20_000 {
            bail!("Project instructions are limited to 20,000 characters");
        }
        diff.push(format!("Project instructions ({} → {} characters):\n{}", p.instructions.chars().count(), text.chars().count(), text.chars().take(1500).collect::<String>()));
        i.instructions = text.to_string();
    }
    if let Some(text) = a["coordinator_rules"].as_str() {
        let text = text.trim();
        if text.len() > 20_000 {
            bail!("Coordinator rules are limited to 20,000 characters");
        }
        diff.push(format!("Coordinator rules ({} → {} characters):\n{}", p.coordinator_rules.chars().count(), text.chars().count(), text.chars().take(1500).collect::<String>()));
        i.coordinator_rules = text.to_string();
    }
    Ok((i, diff))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_changes_are_listed_and_validated() {
        let cur = Settings::default();
        let (s, d) = settings_change(&cur, &json!({"add_allowed_sites": ["Tripo3d.ai", "tripo3d.com"], "add_allowed_commands": ["tools/art/tripo/fetch.sh"], "claude_model": "opus", "max_workers": 4, "github_enabled": true})).unwrap();
        assert_eq!(s.allowed_sites, ["tripo3d.ai", "tripo3d.com"]);
        assert!(s.command_allowlist.contains(&"tools/art/tripo/fetch.sh".to_string()));
        assert_eq!((s.claude_model.as_str(), s.max_workers, s.github_enabled), ("opus", 4, true));
        assert_eq!(d, ["Allowed websites: add tripo3d.ai", "Allowed websites: add tripo3d.com", "Allowed commands: add tools/art/tripo/fetch.sh", "Claude model: (CLI default) → opus", "Workers at once: 3 → 4", "GitHub features: off → on"]);
        // The same rules as the Settings page.
        assert!(settings_change(&cur, &json!({"add_allowed_commands": ["git push"]})).is_err());
        assert!(settings_change(&cur, &json!({"add_allowed_sites": ["https://x.com/a"]})).is_err());
        assert!(settings_change(&cur, &json!({"max_workers": 99})).is_err());
        assert!(settings_change(&cur, &json!({})).unwrap().1.is_empty());
    }
}
