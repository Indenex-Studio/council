//! Read-only migration inventory for one project. Supply the already loaded
//! Settings. Nothing here discovers accounts, creates seats or saves policy.
//! A route describes configuration, never permission to launch or spend.
use super::{dispatch, events, routing};
use crate::{
    backends::{Account, BackendKind},
    settings::Settings,
    store::{Project, Seat, Store, Thread},
};
use anyhow::Result;
use serde_json::{json, Value};

// Include overrides even for disconnected accounts and unused providers. Match
// the exact scope keys accepted by orchestration::save, never a project prefix.
const OVERRIDES: &str = r#"
    WITH owners(scope, id) AS (
        SELECT 'global', ''
        UNION ALL SELECT 'provider', ''
        UNION ALL SELECT 'project', ?1
        UNION ALL SELECT 'agent', id FROM threads WHERE project_id = ?1
        UNION ALL SELECT 'agent', s.id FROM seats s JOIN chats c ON c.id = s.chat_id
                  WHERE c.project_id = ?1 AND c.kind = 'group'
    ), qualifiers(provider) AS (VALUES (''), ('claude'), ('codex'))
    SELECT o.scope, o.id, q.provider, p.body
    FROM owners o CROSS JOIN qualifiers q
    JOIN orchestration_policy p ON p.scope = json_array(o.scope, o.id, q.provider)
    WHERE (o.scope != 'global' OR q.provider = '')
      AND (o.scope != 'provider' OR q.provider != '')
    ORDER BY p.scope
"#;

fn overrides(store: &Store, project: &str) -> Result<Vec<Value>> {
    let c = store.conn();
    let mut query = c.prepare(OVERRIDES)?;
    let mut rows = query.query([project])?;
    let mut policies = Vec::new();
    while let Some(row) = rows.next()? {
        let body: String = row.get(3)?;
        let policy: Value = serde_json::from_str(&body)?;
        if policy != json!({}) {
            policies.push(json!({
                "scope": row.get::<_, String>(0)?,
                "id": row.get::<_, String>(1)?,
                "provider": row.get::<_, String>(2)?,
                "policy": policy
            }));
        }
    }
    Ok(policies)
}

/// Worker preferences keep their order. With no preference, show each
/// inherited candidate without choosing an account based on live health.
/// `origin` describes routing selectors. Subscription coverage and account
/// assignment are independent of whether a selector was inherited.
pub fn preview(store: &Store, settings: &Settings, project_id: &str) -> Result<Value> {
    let exists: bool = store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
        [project_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(json!({
            "project_id": project_id, "status": "unknown", "reason": "Project not found",
            "routes": [], "overrides": []
        }));
    }

    let project = store.project(project_id)?;
    let accounts = store.accounts()?;
    let view = View {
        store,
        settings,
        project: &project,
        accounts: &accounts,
    };
    let mut routes = Vec::new();
    for (role, account) in [
        ("coordinator", project.coordinator_account_id.as_deref()),
        ("reviewer", project.reviewer_account_id.as_deref()),
    ] {
        let seat = store.seat_thread(project_id, role)?;
        routes.push(view.route(role, account, seat.as_ref(), None));
    }
    let defaults = &project.default_worker_accounts;
    for id in defaults {
        routes.push(view.route("worker", Some(id), None, None));
    }
    // Preferences are per backend. Show other providers' inherited candidates
    // separately, without replacing a disconnected preference.
    for account in &accounts {
        if !accounts.iter().any(|a| a.kind == account.kind && defaults.contains(&a.id)) {
            routes.push(view.route("worker", Some(&account.id), None, None));
        }
    }
    if accounts.is_empty() && defaults.is_empty() {
        routes.push(view.route("worker", None, None, None));
    }
    for t in store.threads(Some(project_id))? {
        if t.kind == "worker" {
            routes.push(view.route("worker", t.account_id.as_deref(), Some(&t), None));
        }
    }
    for chat in store.project_group_chats(project_id)? {
        for seat in store.seats(&chat.id)? {
            routes.push(view.route("group", Some(&seat.account_id), None, Some(&seat)));
        }
    }
    Ok(json!({
        "project_id": project_id, "status": "preview",
        "legacy": {
            "claude_model": settings.claude_model, "codex_model": settings.codex_model,
            "max_workers": settings.max_workers,
            "coordinator_backend": project.coordinator_backend,
            "coordinator_account_id": project.coordinator_account_id,
            "reviewer_account_id": project.reviewer_account_id, "both_reply": project.both_reply,
            "default_worker_accounts": project.default_worker_accounts,
            "worker_tools": {
                "cloud_default": project.worker_tools.cloud_default,
                "claude_cloud_default": project.worker_tools.claude_cloud_default,
                "codex_cloud_env": project.worker_tools.codex_cloud_env
            }
        },
        "overrides": overrides(store, project_id)?, "routes": routes
    }))
}

struct View<'a> {
    store: &'a Store,
    settings: &'a Settings,
    project: &'a Project,
    accounts: &'a [Account],
}

fn unresolved(mut row: Value, status: &str, reason: impl ToString) -> Value {
    row["status"] = json!(status);
    row["reason"] = json!(reason.to_string());
    row
}

// Mirror select's role for provenance, including group seats and review jobs.
fn policy_role<'a>(store: &Store, role: &'a str, thread: Option<&Thread>) -> Result<&'a str> {
    if let Some(t) = thread {
        let facts = dispatch::facts(store, &t.id)?;
        if facts["review_of"].is_string()
            || matches!(facts["task_kind"].as_str(), Some("review" | "code_review"))
        {
            return Ok("reviewer");
        }
    }
    Ok(if role == "group" { "worker" } else { role })
}

fn overrides_route(policy: &Value, role: &str) -> bool {
    let defaults = &policy["role_defaults"][role];
    defaults["model"].is_string()
        || defaults["effort"].is_string()
        || (role == "reviewer" && policy["cross_provider_review"].is_string())
        || [
            "model", "effort", "speed", "profile", "provider", "account_id",
            "preferred", "fallbacks", "allowed", "denied",
        ]
        .iter()
        .any(|k| policy.get(*k).is_some())
}

impl View<'_> {
    fn route(
        &self,
        role: &str,
        account_id: Option<&str>,
        thread: Option<&Thread>,
        seat: Option<&Seat>,
    ) -> Value {
        let id = thread
            .map(|t| t.id.as_str())
            .or_else(|| seat.map(|s| s.id.as_str()));
        let backend = thread
            .map(|t| t.backend.as_str())
            .or_else(|| seat.map(|s| s.backend.as_str()));
        let explicit = thread.and_then(|t| t.model.as_deref());
        let p = self.project;
        let account_source = if role != "worker" {
            "seat"
        } else if thread.is_some() {
            "thread"
        } else if p.default_worker_accounts.iter().any(|a| Some(a.as_str()) == account_id) {
            "default_worker_accounts"
        } else {
            "inherited"
        };
        let mut row = json!({
            "role": role, "account_id": account_id, "thread_id": id,
            "account_source": account_source,
            "stored_account_id": thread.and_then(|t| t.account_id.as_deref()),
            "stored_provider": backend, "stored_model": explicit,
            "transport": thread.map(|t| if t.cloud { "cloud" } else { "local" }),
            "connectivity": thread.and_then(|t| t.cloud_status.as_ref()).map(|s| s.connectivity),
            "coverage": "unknown", "model": null, "effort": null
        });
        let Some(account_id) = account_id else {
            return unresolved(row, "unknown", "No account configured");
        };
        let Some(account) = self.accounts.iter().find(|a| a.id == account_id) else {
            return unresolved(row, "unknown", "Saved account is disconnected");
        };
        let provider = account.kind.as_str();
        let (legacy, default_cloud) = match account.kind {
            BackendKind::Claude => (&self.settings.claude_model, p.worker_tools.claude_cloud_default),
            BackendKind::Codex => (&self.settings.codex_model, p.worker_tools.cloud_default),
        };
        let cloud = thread.map_or(role == "worker" && default_cloud, |t| t.cloud);
        row["provider"] = json!(provider);
        row["transport"] = json!(if cloud { "cloud" } else { "local" });
        row["legacy_model"] = json!(legacy);
        if backend.is_some_and(|b| b != provider)
            || thread.is_some_and(|t| t.account_id.as_deref() != Some(account_id))
        {
            return unresolved(row, "incompatible", "Saved runner and account disagree");
        }
        if cloud && thread.is_some_and(|t| t.profile == "read_only" || t.visual) {
            return unresolved(row, "incompatible", "Read-only and visual work require local execution");
        }
        if cloud && thread.is_none() && p.github_repo.as_deref().is_none_or(|r| r.trim().is_empty()) {
            return unresolved(row, "incompatible", "The cloud default requires a GitHub repository");
        }
        if cloud && account.kind == BackendKind::Claude && !self.settings.github_enabled {
            return unresolved(row, "blocked", "Claude cloud requires GitHub features");
        }

        let project = Some(p.id.as_str());
        let layers = match routing::layers(self.store, provider, project, id, None) {
            Ok(layers) => layers,
            Err(e) => return unresolved(row, "incompatible", e),
        };
        if let Err(e) = routing::constraints(&layers, Some(account_id)) {
            return unresolved(row, "incompatible", e);
        }
        // The first two layers (global and provider) are inherited. A queue
        // limit or another role's settings alone do not override this route.
        let policy_role = match policy_role(self.store, role, thread) {
            Ok(role) => role,
            Err(e) => return unresolved(row, "unknown", e),
        };
        row["policy_role"] = json!(policy_role);
        let local_override = layers.iter().skip(2).any(|v| overrides_route(v, policy_role));
        let origin = if explicit.is_some() || local_override {
            "explicit"
        } else {
            "inherited"
        };
        row["origin"] = json!(origin);
        // Without a thread select assumes a worker. Never apply worker
        // role defaults to a coordinator or reviewer before first use.
        if id.is_none() && role != "worker" {
            return unresolved(row, "unknown", "No saved seat thread to evaluate role policy");
        }

        // Only the stored thread model is an explicit request. Leave aliases
        // on the legacy path. select enforces pins, task facts, usage, session
        // provenance and account/transport subscription proof.
        let choice = match routing::select(
            self.store,
            self.settings,
            account.kind,
            Some(account_id),
            project,
            id,
            explicit,
            Some(&json!({"cloud": cloud})),
        ) {
            Ok(choice) => choice,
            Err(e) => return unresolved(row, "blocked", e),
        };
        let scoped = choice.scoped_model;
        let reason = choice.reason.clone();
        let effort = choice.effort.clone();
        let model = if let Some(t) = thread.filter(|t| t.cloud && t.backend == "codex") {
            match events::cloud_model(self.store, t, choice) {
                Ok(model) => model,
                Err(e) => return unresolved(row, "blocked", e),
            }
        } else {
            choice.model
        };
        row["status"] = json!(origin);
        row["model"] = json!(model);
        row["effort"] = json!(effort);
        row["reason"] = if scoped {
            row["coverage"] = json!("subscription");
            json!(reason)
        } else if model.is_some() {
            json!("Preserve the existing CLI selection. It does not establish coverage")
        } else {
            json!("Inherit the CLI default. The actual model is unknown")
        };
        row
    }
}
