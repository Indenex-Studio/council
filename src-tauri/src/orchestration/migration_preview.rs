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
    ORDER BY CASE o.scope WHEN 'global' THEN 0 WHEN 'provider' THEN 1
                          WHEN 'project' THEN 2 ELSE 3 END, o.id, q.provider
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
        if !accounts
            .iter()
            .any(|a| a.kind == account.kind && defaults.contains(&a.id))
        {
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
        } else if p
            .default_worker_accounts
            .iter()
            .any(|a| Some(a.as_str()) == account_id)
        {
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
        let (setting, legacy, default_cloud) = match account.kind {
            BackendKind::Claude => (
                "claude_model",
                &self.settings.claude_model,
                p.worker_tools.claude_cloud_default,
            ),
            BackendKind::Codex => (
                "codex_model",
                &self.settings.codex_model,
                p.worker_tools.cloud_default,
            ),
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
            return unresolved(row, "incompatible", "Read-only and visual work must run locally");
        }
        if cloud
            && thread.is_none()
            && p.github_repo.as_deref().is_none_or(|r| r.trim().is_empty())
        {
            return unresolved(row, "incompatible", "Cloud workers need a GitHub repository");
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
        let local_override = layers
            .iter()
            .skip(2)
            .any(|v| overrides_route(v, policy_role));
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
        let (source, explanation) = if model.is_none() {
            ("cli_default", "Inherit the CLI default. The actual model is unknown")
        } else if scoped {
            row["coverage"] = json!("subscription");
            let source = if explicit.is_some() { "thread.model" } else { "routing" };
            (source, reason.as_str())
        } else if explicit.is_some() {
            ("thread.model", "Keep the existing session selection. Coverage is unknown")
        } else {
            (setting, "Inherit the CLI setting verbatim. Coverage is unknown")
        };
        row["model_source"] = json!(source);
        row["reason"] = json!(explanation);
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        orchestration::{save, subscription},
        store::ProjectInput,
    };

    fn project(short: &str) -> ProjectInput {
        ProjectInput {
            name: short.into(),
            short: short.into(),
            ..Default::default()
        }
    }

    fn inspect(store: &Store, settings: &Settings, project: &str) -> Result<Value> {
        store.conn().execute_batch("PRAGMA query_only = ON")?;
        let before = store.change_count();
        let report = preview(store, settings, project)?;
        assert_eq!(report, preview(store, settings, project)?);
        assert_eq!(before, store.change_count());
        Ok(report)
    }

    #[test]
    fn customized_project_keeps_aliases_and_explicit_session_choices() -> Result<()> {
        let store = Store::in_memory()?;
        let settings: Settings = toml::from_str(
            "claude_model = 'Opus[1m]'\ncodex_model = 'old-default'\nmax_workers = 7",
        )?;
        let cl = store.add_account(BackendKind::Claude, "A", None)?;
        let cx = store.add_account(BackendKind::Codex, "B", None)?;
        let mut input = project("custom");
        input.coordinator_account_id = Some(cx.id.clone());
        input.default_worker_accounts = vec![cx.id.clone(), cl.id.clone()];
        let p = store.create_project(&input)?;
        let worker = |name| {
            store.create_thread(
                &p.id, name, "private task", "claude", &cl.id, Some("sonnet"), "read_only", "user",
            )
        };
        let old = worker("existing")?;
        store.set_thread_session(&old.id, Some("private-session"))?;
        let new = worker("new")?;
        save(&store, &json!({
            "scope": "project", "project_id": p.id,
            "policy": {"max_parallel": 2, "role_defaults": {"reviewer": {"effort": "high"}}}
        }))?;

        let report = inspect(&store, &settings, &p.id)?;
        let routes = &report["routes"];
        assert_eq!(report["legacy"]["max_workers"], 7);
        assert_eq!(report["overrides"][0]["policy"]["max_parallel"], 2);
        assert_eq!(routes[0]["provider"], "codex");
        assert_eq!(routes[0]["status"], "unknown"); // no seat created
        assert_eq!(routes[2]["account_id"], cx.id);
        assert_eq!(routes[2]["model"], "old-default");
        assert_eq!(routes[3]["status"], "inherited");
        assert_eq!(routes[3]["model_source"], "claude_model");
        assert_eq!(routes[3]["model"], "Opus[1m]");
        assert_eq!(routes[3]["coverage"], "unknown");
        assert_eq!(routes[4]["thread_id"], old.id);
        assert_eq!(routes[4]["status"], "explicit");
        assert_eq!(routes[4]["model_source"], "thread.model");
        assert_eq!(routes[4]["model"], "sonnet");
        assert_eq!(routes[4]["coverage"], "unknown");
        assert_eq!(routes[5]["thread_id"], new.id);
        assert_eq!(routes[5]["stored_model"], "sonnet");
        assert_eq!(routes[5]["status"], "blocked");
        assert!(routes[5]["model"].is_null());
        assert!(!report.to_string().contains("private-"));
        assert!(!report.to_string().contains("private task"));
        Ok(())
    }

    #[test]
    fn missing_project_does_not_recover_orphaned_policy() -> Result<()> {
        let store = Store::in_memory()?;
        save(&store, &json!({
            "scope": "project", "project_id": "gone", "policy": {"model": "orphan"}
        }))?;
        let report = inspect(&store, &Settings::default(), "gone")?;
        assert_eq!(report["status"], "unknown");
        assert_eq!(report["routes"], json!([]));
        assert_eq!(report["overrides"], json!([]));
        Ok(())
    }

    #[test]
    fn disconnected_references_never_rebind_to_another_account() -> Result<()> {
        let store = Store::in_memory()?;
        let cx = store.add_account(BackendKind::Codex, "Remaining", None)?;
        let mut input = project("offline");
        input.coordinator_account_id = Some("missing".into());
        input.default_worker_accounts = vec!["gone".into(), cx.id.clone()];
        input.worker_tools.cloud_default = true;
        let p = store.create_project(&input)?;
        let report = inspect(&store, &Settings::default(), &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[0]["account_id"], "missing");
        assert_eq!(routes[0]["status"], "unknown");
        assert_eq!(routes[2]["account_id"], "gone");
        assert_eq!(routes[2]["status"], "unknown");
        assert_eq!(routes[3]["account_id"], cx.id);
        assert_eq!(routes[3]["status"], "incompatible");
        assert!(routes[3]["reason"].as_str().unwrap().contains("GitHub"));
        Ok(())
    }

    #[test]
    fn local_confirmation_does_not_cover_cloud_or_override_a_conflicting_pin() -> Result<()> {
        let store = Store::in_memory()?;
        let cx = store.add_account(BackendKind::Codex, "Fixture", None)?;
        let mut input = project("mixed");
        input.github_repo = Some("fixture/repo".into());
        input.worker_tools.cloud_default = true;
        let p = store.create_project(&input)?;
        let worker = |name| {
            store.create_thread(
                &p.id, name, "task", "codex", &cx.id, None, "read_only", "user",
            )
        };
        let local = worker("local")?;
        let conflict = worker("conflict")?;
        events::catalog(&store, &cx.id, &json!({
            "data": [{"model": "fixture", "hidden": false,
                      "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]}]
        }))?;
        subscription::set(&store, &json!({
            "action": "confirm", "provider": "codex", "account_id": cx.id,
            "model": "fixture", "transport": "local", "subscription_only": true,
            "expires_at_ms": crate::store::now_ms() + 60_000
        }))?;
        save(&store, &json!({
            "scope": "project", "project_id": p.id, "provider": "codex",
            "policy": {"model": "fixture", "pinned": true}
        }))?;
        save(&store, &json!({
            "scope": "agent", "thread_id": conflict.id,
            "policy": {"model": "different", "pinned": true}
        }))?;

        let report = inspect(&store, &Settings::default(), &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[2]["transport"], "cloud");
        assert_eq!(routes[2]["status"], "blocked");
        assert_eq!(routes[3]["thread_id"], local.id);
        assert_eq!(routes[3]["transport"], "local");
        assert_eq!(routes[3]["status"], "explicit");
        assert_eq!(routes[3]["model"], "fixture");
        assert_eq!(routes[3]["coverage"], "subscription");
        assert_eq!(routes[4]["status"], "incompatible");
        assert_eq!(report["overrides"].as_array().unwrap().len(), 2);
        Ok(())
    }

    #[test]
    fn legacy_settings_cannot_bypass_disabled_or_paid_model_guards() -> Result<()> {
        let store = Store::in_memory()?;
        store.add_account(BackendKind::Claude, "Claude fixture", None)?;
        let cx = store.add_account(BackendKind::Codex, "Codex fixture", None)?;
        let p = store.create_project(&project("guard"))?;
        let settings: Settings = toml::from_str("claude_model='Fable'\ncodex_model='extra'")?;
        events::catalog(&store, &cx.id, &json!({
            "data": [{"model": "extra", "requiresCredits": true}]
        }))?;
        let report = inspect(&store, &settings, &p.id)?;
        for index in [2, 3] {
            let route = &report["routes"][index];
            assert_eq!(route["status"], "blocked");
            assert!(route["model"].is_null());
            assert_eq!(route["coverage"], "unknown");
        }
        Ok(())
    }

    #[test]
    fn linked_group_inherits_worker_role_but_never_another_projects_policy() -> Result<()> {
        let store = Store::in_memory()?;
        let cl = store.add_account(BackendKind::Claude, "Offline", None)?;
        let p = store.create_project(&project("one"))?;
        let other = store.create_project(&project("two"))?;
        let chat = store.create_chat("group", "group")?;
        store.set_chat_project(&chat.id, &p.id)?;
        let seat = store.add_seat(&chat.id, &cl.id, "claude", "group", "group")?;
        save(&store, &json!({
            "scope": "agent", "thread_id": seat.id, "provider": "claude",
            "policy": {"role_defaults": {"worker": {"model": "unconfirmed"}}}
        }))?;
        save(&store, &json!({
            "scope": "project", "project_id": other.id, "policy": {"model": "unrelated"}
        }))?;
        let report = inspect(&store, &Settings::default(), &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[2]["status"], "inherited");
        assert!(routes[2]["model"].is_null());
        assert_eq!(routes[3]["origin"], "explicit");
        assert_eq!(routes[3]["status"], "blocked");
        assert_eq!(report["overrides"][0]["id"], seat.id);
        assert!(!report.to_string().contains("unrelated"));
        Ok(())
    }
}
