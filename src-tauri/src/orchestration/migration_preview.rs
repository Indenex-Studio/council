//! Read-only migration inventory for one project. It uses the already loaded
//! Settings. Nothing here discovers accounts, creates seats or saves policy.
//! A route describes configuration, never permission to launch or spend.
use super::{delegation_provider, dispatch, events, has_exhausted_window, routing};
use crate::{
    backends::{Account, BackendKind},
    settings::Settings,
    state::AppState,
    store::{Project, Seat, Store, Thread},
};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashSet;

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

/// In-memory launch state. Saved thread status cannot replace the registry:
/// an idle seat can still have a live process.
#[derive(Default)]
struct Live {
    /// None when the registry is busy or was not observed.
    running: Option<HashSet<String>>,
    limited: HashSet<String>,
}

impl Live {
    fn observe(st: &AppState) -> Self {
        Self {
            running: st
                .workers
                .try_lock()
                .ok()
                .map(|workers| workers.keys().cloned().collect()),
            limited: crate::chats::limits(st)
                .into_iter()
                .filter(|l| l.limited)
                .map(|l| l.account_id)
                .collect(),
        }
    }
}

/// `routes` lists saved assignments and every account a new worker could use.
/// `delegation` asks the real picker which account a plain request gets now.
pub fn preview(st: &AppState, project_id: &str) -> Result<Value> {
    let live = Live::observe(st);
    let mut report = inventory(&st.store, &st.settings(), project_id, &live)?;
    if report["status"] == "preview" {
        report["delegation"] = delegation(st, &st.store.project(project_id)?, &live)?;
    }
    Ok(report)
}

// routing::delegate only reads. Match spawn_worker without optional fields.
// Task facts, a named account or cloud=true can produce a different choice.
fn delegation(st: &AppState, project: &Project, live: &Live) -> Result<Value> {
    let accounts = st.store.accounts()?;
    let default = delegation_provider(&st.store, &project.id)?;
    let pick = |args: Value| {
        let e = match routing::delegate(st, project, &args, &json!({"task": {}})) {
            Ok(a) => {
                return json!({
                    "status": "selected", "account_id": a.id, "provider": a.kind.as_str(),
                    "reason": "Current choice for a plain worker. Launch checks still apply"
                })
            }
            Err(e) => e,
        };
        // The picker keeps only its last error, so another account's pin
        // conflict can hide why the pinned account itself was refused.
        if let Some(a) = pinned_account(&st.store, project, &accounts, args["backend"].as_str(), &default) {
            if live.limited.contains(&a.id) {
                return json!({
                    "status": "exhausted", "account_id": null, "provider": null,
                    "reason": "Pinned account is at its usage limit"
                });
            }
            let mut named = args.clone();
            named["account"] = json!(a.id);
            let e = routing::delegate(st, project, &named, &json!({"task": {}}))
                .err()
                .unwrap_or(e);
            return json!({
                "status": refusal(&e), "account_id": null, "provider": null,
                "reason": e.to_string()
            });
        }
        // The picker skips held accounts without keeping a reason.
        let provider = args["backend"].as_str().unwrap_or(&default);
        let held =e.to_string() == "No eligible delegation account"
            && accounts
                .iter()
                .any(|a| a.kind.as_str() == provider && live.limited.contains(&a.id));
        json!({
            "status": if held { "exhausted" } else { refusal(&e) },
            "account_id": null, "provider": null, "reason": e.to_string()
        })
    };
    Ok(json!({
        "default": pick(json!({})),
        "claude": pick(json!({"backend": "claude"})),
        "codex": pick(json!({"backend": "codex"}))
    }))
}

/// The one account a delegation request is pinned to, if that pin applies.
/// Without a backend, a global or project pin also chooses the provider, while
/// a provider-scoped pin only counts for the default provider.
fn pinned_account<'a>(
    store: &Store,
    project: &Project,
    accounts: &'a [Account],
    backend: Option<&str>,
    default: &str,
) -> Option<&'a Account> {
    accounts.iter().find(|a| {
        let kind = a.kind.as_str();
        // Without an agent: global, provider, project, project + provider.
        let Ok(layers) = routing::layers(store, kind, Some(&project.id), None, None) else {
            return false;
        };
        let pins = |l: &Value| l["account_id"].as_str() == Some(a.id.as_str());
        let common = layers.iter().step_by(2).any(pins);
        routing::constraints(&layers, Some(&a.id)).is_ok()
            && match backend {
                Some(b) => b == kind && layers.iter().any(pins),
                None => common || (default == kind && layers.iter().any(pins)),
            }
    })
}

// policy::route reports allowance as text. It is temporary, unlike a pin,
// capability or billing conflict. A regression test covers this wording.
fn refusal(e: &anyhow::Error) -> &'static str {
    if e.to_string().contains("allowance exhausted or reserved") {
        "exhausted"
    } else {
        "blocked"
    }
}

/// Worker preferences keep their order, followed by every other connected
/// account. Candidates are not a choice; only `delegation` reports one.
/// `origin` describes routing selectors. Subscription coverage and account
/// assignment are independent of whether a selector was inherited.
fn inventory(store: &Store, settings: &Settings, project_id: &str, live: &Live) -> Result<Value> {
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
        live,
    };
    let mut routes = Vec::new();
    for (role, account) in [
        ("coordinator", project.coordinator_account_id.as_deref()),
        ("reviewer", project.reviewer_account_id.as_deref()),
    ] {
        let seat = store.seat_thread(project_id, role)?;
        // Never fall back to the saved seat's account. With none selected,
        // outgoing::authorize and the store's claim_run refuse the launch.
        routes.push(view.route(role, account, seat.as_ref(), None));
    }
    let defaults = &project.default_worker_accounts;
    for id in defaults {
        routes.push(view.route("worker", Some(id), None, None));
    }
    // Delegation can use any other connected account when a preference is
    // limited or blocked. Never replace a disconnected preference.
    for account in &accounts {
        if !defaults.contains(&account.id) {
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
    live: &'a Live,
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
    fn allowance(&self, account: &str) -> &'static str {
        if self.live.limited.contains(account) {
            "limited"
        } else if matches!(has_exhausted_window(self.store, account), Ok(true)) {
            "exhausted"
        } else {
            "unknown"
        }
    }

    // A connected default makes the provider's other accounts fallbacks.
    fn has_default(&self, kind: BackendKind) -> bool {
        self.accounts
            .iter()
            .any(|a| a.kind == kind && self.project.default_worker_accounts.contains(&a.id))
    }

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
        let stored_model = thread.and_then(|t| t.model.as_deref());
        // Sending to a stopped seat moves it to the selected account and
        // clears its model and session. Never preview the old model there.
        let switching = matches!(role, "coordinator" | "reviewer")
            && thread.is_some_and(|t| t.account_id.as_deref() != account_id);
        let explicit = if switching { None } else { stored_model };
        // A Codex cloud session keeps its original request on resume. It
        // never adopts the current setting or policy default.
        let retained = thread.is_some_and(|t| {
            t.cloud && t.backend == "codex" && t.session_id.is_some()
        });
        let candidate = role == "worker" && thread.is_none();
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
        } else if self
            .accounts
            .iter()
            .any(|a| Some(a.id.as_str()) == account_id && self.has_default(a.kind))
        {
            "fallback"
        } else {
            "inherited"
        };
        let mut row = json!({
            "role": role, "account_id": account_id, "thread_id": id,
            "account_source": account_source,
            "assignment": if candidate { "candidate" } else { "saved" },
            "account_switch": null, "allowance": "unknown",
            "stored_account_id": thread.and_then(|t| t.account_id.as_deref()),
            "stored_provider": backend, "stored_model": stored_model,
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
        row["allowance"] = json!(self.allowance(account_id));
        if let Some(t) = thread.filter(|_| switching) {
            match self.live.running.as_ref().map(|ids| ids.contains(&t.id)) {
                Some(false) => row["account_switch"] = json!("clears_model"),
                Some(true) => {
                    row["account_switch"] = json!("running");
                    return unresolved(
                        row,
                        "blocked",
                        "Stop the previous session before using the new account",
                    );
                }
                None => {
                    row["account_switch"] = json!("unknown");
                    return unresolved(row, "unknown", "Cannot tell if the seat is running");
                }
            }
        } else if backend.is_some_and(|b| b != provider) {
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
        let origin = if explicit.is_some() {
            "explicit"
        } else if retained {
            "retained"
        } else if local_override {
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
        // provenance and account/transport subscription proof. During a seat
        // switch it ignores the old session because the account differs.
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
            Err(e) => return unresolved(row, refusal(&e), e),
        };
        // Delegation skips held accounts. Saved assignments are not moved.
        if candidate && self.live.limited.contains(account_id) {
            return unresolved(row, "exhausted", "Delegation skips this account at its usage limit");
        }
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
        let (source, explanation) = if origin == "retained" {
            if scoped {
                row["coverage"] = json!("subscription");
            }
            let note = if model.is_some() {
                "Keep the cloud session's original model"
            } else {
                "Keep the cloud session's provider default. The actual model is unknown"
            };
            ("session", note)
        } else if model.is_none() {
            ("cli_default", "Inherit the CLI default. The actual model is unknown")
        } else if scoped {
            row["coverage"] = json!("subscription");
            let source = if explicit.is_some() { "thread.model" } else { "routing" };
            (source, reason.as_str())
        } else if explicit.is_some() {
            ("thread.model", "Keep the existing session selection. Coverage is unknown")
        } else {
            // A generic Claude `opus` setting launches as the standard Opus ID (standard_model).
            let note = if model.as_deref() == Some(legacy.as_str()) {
                "Inherit the CLI setting verbatim. Coverage is unknown"
            } else {
                "Launch the setting's generic Opus as this exact ID. Coverage is unknown"
            };
            (setting, note)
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
        paths::Paths,
        projects::{coordinator, worker::Registration},
        store::ProjectInput,
    };
    use std::path::Path;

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
        let live = Live::default();
        let report = inventory(store, settings, project, &live)?;
        assert_eq!(report, inventory(store, settings, project, &live)?);
        assert_eq!(before, store.change_count());
        Ok(report)
    }

    // No fixture starts a process or creates these folders.
    fn state(store: Store, settings: Settings) -> AppState {
        let root = Path::new("/run/media/system/NVME2TB/WAR/council-test");
        AppState::new(Paths::under(root), store, settings)
    }

    // Reject every write, including any made by the real delegation picker.
    fn live_preview(st: &AppState, project: &str) -> Result<Value> {
        st.store.conn().execute_batch("PRAGMA query_only = ON")?;
        let before = st.store.change_count();
        let report = preview(st, project);
        assert_eq!(before, st.store.change_count());
        st.store.conn().execute_batch("PRAGMA query_only = OFF")?;
        report
    }

    fn hold(st: &AppState, account: &str) {
        st.limits.lock().unwrap().insert(
            account.into(),
            crate::chats::AccountLimit {
                account_id: account.into(),
                limited: true,
                resets_at: None,
                used_pct: None,
                usage_resets_at: None,
                checked_at: None,
                limited_at: None,
            },
        );
    }

    fn fixture_model(store: &Store, account: &str, transport: &str) -> Result<()> {
        events::catalog(store, account, &json!({
            "data": [{"model": "fixture", "hidden": false,
                      "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]}]
        }))?;
        subscription::set(store, &json!({
            "action": "confirm", "provider": "codex", "account_id": account,
            "model": "fixture", "transport": transport, "subscription_only": true,
            "current_generation": true, "expires_at_ms": crate::store::now_ms() + 60_000
        }))?;
        Ok(())
    }

    #[test]
    fn seat_account_switch_matches_stopped_and_running_launches() -> Result<()> {
        let store = Store::in_memory()?;
        let settings: Settings = toml::from_str("claude_model = 'sonnet'")?;
        let cx = store.add_account(BackendKind::Codex, "Old", None)?;
        let cl = store.add_account(BackendKind::Claude, "New", None)?;
        let mut input = project("switch");
        input.coordinator_account_id = Some(cl.id.clone());
        let p = store.create_project(&input)?;
        let seat = store.create_thread_kind(
            &p.id, "Coordinator", "Project chat", "codex", &cx.id, Some("old-model"),
            "read_only", "user", "coordinator",
        )?;
        store.set_thread_session(&seat.id, Some("old-session"))?;
        // Idle does not mean stopped. Only the registry decides.
        store.set_thread_status(&seat.id, "idle", None)?;
        let st = state(store, settings);

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        st.workers
            .try_lock()
            .unwrap()
            .insert(seat.id.clone(), Registration::fixture(seat.generation, tx));
        let running = live_preview(&st, &p.id)?["routes"][0].clone();
        assert_eq!(running["status"], "blocked");
        assert_eq!(running["account_switch"], "running");
        assert!(running["model"].is_null());
        assert!(coordinator::seat(&st, &p, "coordinator").is_err());

        {
            let _changing = st.workers.try_lock().unwrap();
            let busy = live_preview(&st, &p.id)?["routes"][0].clone();
            assert_eq!(busy["status"], "unknown");
            assert_eq!(busy["account_switch"], "unknown");
        }

        st.workers.try_lock().unwrap().clear();
        let stopped = live_preview(&st, &p.id)?["routes"][0].clone();
        assert_eq!(stopped["status"], "inherited");
        assert_eq!(stopped["account_switch"], "clears_model");
        assert_eq!(stopped["account_id"], cl.id);
        assert_eq!(stopped["stored_account_id"], cx.id);
        assert_eq!(stopped["stored_model"], "old-model");
        assert_eq!(stopped["model"], "sonnet");
        assert_eq!(stopped["model_source"], "claude_model");

        // The real switch reaches the same route.
        let moved = coordinator::seat(&st, &p, "coordinator")?;
        assert_eq!(moved.account_id.as_deref(), Some(cl.id.as_str()));
        assert!(moved.model.is_none() && moved.session_id.is_none());
        let after = live_preview(&st, &p.id)?["routes"][0].clone();
        assert!(after["account_switch"].is_null());
        for field in ["status", "provider", "model", "effort", "model_source", "coverage"] {
            assert_eq!(after[field], stopped[field], "{field}");
        }
        Ok(())
    }

    #[test]
    fn retained_seat_without_a_selected_account_is_not_a_route() -> Result<()> {
        let store = Store::in_memory()?;
        let cl = store.add_account(BackendKind::Claude, "Saved", None)?;
        let p = store.create_project(&project("unselected"))?;
        assert!(p.coordinator_account_id.is_none());
        let seat = store.create_thread_kind(
            &p.id, "Coordinator", "Project chat", "claude", &cl.id, Some("sonnet"),
            "read_only", "user", "coordinator",
        )?;
        store.set_thread_session(&seat.id, Some("saved-session"))?;
        let st = state(store, Settings::default());

        let route = live_preview(&st, &p.id)?["routes"][0].clone();
        assert_eq!(route["role"], "coordinator");
        assert_eq!(route["status"], "unknown");
        assert_eq!(route["reason"], "No account configured");
        assert!(route["account_id"].is_null() && route["model"].is_null());
        // The saved seat stays visible as history.
        assert_eq!(route["thread_id"], seat.id);
        assert_eq!(route["stored_account_id"], cl.id);
        assert_eq!(route["stored_model"], "sonnet");

        // seat still returns the thread, but both launch guards refuse it.
        let kept = coordinator::seat(&st, &p, "coordinator")?;
        assert_eq!(kept.account_id.as_deref(), Some(cl.id.as_str()));
        assert!(crate::outgoing::authorize(&st.store, &seat.id, &cl.id).is_err());
        assert!(st.store.begin_local_run(&seat.id, &cl.id, kept.generation).is_err());
        Ok(())
    }

    #[test]
    fn limited_default_lists_and_delegates_to_the_secondary_account() -> Result<()> {
        let store = Store::in_memory()?;
        let first = store.add_account(BackendKind::Claude, "First", None)?;
        let second = store.add_account(
            BackendKind::Claude, "Second", Some(Path::new("/fixture/second")),
        )?;
        let mut input = project("fallback");
        input.default_worker_accounts = vec![first.id.clone()];
        let p = store.create_project(&input)?;
        let st = state(store, Settings::default());

        let report = live_preview(&st, &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[2]["account_source"], "default_worker_accounts");
        assert_eq!(routes[2]["status"], "inherited");
        assert_eq!(routes[3]["account_id"], second.id);
        assert_eq!(routes[3]["account_source"], "fallback");
        assert_eq!(routes[3]["assignment"], "candidate");
        assert_eq!(report["delegation"]["default"]["account_id"], first.id);

        hold(&st, &first.id);
        let report = live_preview(&st, &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[2]["account_id"], first.id);
        assert_eq!(routes[2]["status"], "exhausted");
        assert_eq!(routes[2]["allowance"], "limited");
        assert_eq!(routes[3]["status"], "inherited");
        for request in ["default", "claude"] {
            assert_eq!(report["delegation"][request]["status"], "selected");
            assert_eq!(report["delegation"][request]["account_id"], second.id);
        }
        assert_eq!(report["delegation"]["codex"]["status"], "blocked");
        let picked = coordinator::pick_account(&st, &p, "claude", None)?;
        assert_eq!(report["delegation"]["claude"]["account_id"], picked.id);

        hold(&st, &second.id);
        let report = live_preview(&st, &p.id)?;
        assert_eq!(report["delegation"]["claude"]["status"], "exhausted");
        assert!(report["delegation"]["claude"]["account_id"].is_null());
        assert_eq!(st.store.project(&p.id)?.default_worker_accounts, [first.id]);
        Ok(())
    }

    #[test]
    fn exhausted_allowance_is_not_a_conflict_and_never_escapes_an_account_pin() -> Result<()> {
        let store = Store::in_memory()?;
        let pinned = store.add_account(BackendKind::Codex, "Pinned", None)?;
        let other = store.add_account(
            BackendKind::Codex, "Other", Some(Path::new("/fixture/other")),
        )?;
        let p = store.create_project(&project("quota"))?;
        for account in [&pinned, &other] {
            fixture_model(&store, &account.id, "local")?;
        }
        save(&store, &json!({
            "scope": "project", "project_id": p.id,
            "policy": {"account_id": pinned.id, "pinned": true, "profile": "balanced"}
        }))?;
        let st = state(store, Settings::default());
        let report = live_preview(&st, &p.id)?;
        assert_eq!(report["routes"][2]["model"], "fixture");
        assert_eq!(report["delegation"]["codex"]["account_id"], pinned.id);

        events::limits(&st.store, &pinned.id, &json!({"primary": {
            "usedPercent": 100, "windowDurationMins": 300,
            "resetsAt": crate::store::now_ms() / 1000 + 3600
        }}))?;
        let report = live_preview(&st, &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[2]["account_id"], pinned.id);
        assert_eq!(routes[2]["status"], "exhausted");
        assert_eq!(routes[2]["allowance"], "exhausted");
        assert_eq!(routes[3]["account_id"], other.id);
        assert_eq!(routes[3]["status"], "incompatible");
        assert_eq!(routes[3]["allowance"], "unknown");
        for request in ["default", "codex"] {
            let choice = &report["delegation"][request];
            assert!(choice["account_id"].is_null());
            // Report the pinned account's reason, not the other one's conflict.
            assert_eq!(choice["status"], "exhausted", "{choice}");
            assert!(choice["reason"].as_str().unwrap().contains("allowance exhausted"));
        }

        hold(&st, &pinned.id);
        let report = live_preview(&st, &p.id)?;
        for request in ["default", "codex"] {
            let choice = &report["delegation"][request];
            assert_eq!(choice["status"], "exhausted");
            assert_eq!(choice["reason"], "Pinned account is at its usage limit");
        }
        assert_eq!(report["delegation"]["claude"]["status"], "blocked");
        Ok(())
    }

    #[test]
    fn retained_cloud_model_is_not_an_inherited_default() -> Result<()> {
        let store = Store::in_memory()?;
        let settings: Settings = toml::from_str("codex_model = 'new-default'")?;
        let cx = store.add_account(BackendKind::Codex, "Cloud", None)?;
        let mut input = project("retained");
        input.github_repo = Some("fixture/repo".into());
        let p = store.create_project(&input)?;
        fixture_model(&store, &cx.id, "cloud")?;
        let worker = |name| {
            store.insert_thread(
                &p.id, name, "task", "codex", &cx.id, None, "edit_in_worktree", "user", "worker",
                true,
            )
        };
        let known = worker("known")?;
        let unknown = worker("unknown")?;
        for t in [&known, &unknown] {
            store.conn().execute(
                "UPDATE threads SET session_id='saved-session' WHERE id=?1", [&t.id],
            )?;
        }
        events::begin(
            &store, &known.id, Some(&p.id), &cx, Some(known.generation), Some("fixture"), None,
        )?;

        let report = inspect(&store, &settings, &p.id)?;
        let routes = &report["routes"];
        assert_eq!(routes[2]["status"], "inherited");
        assert_eq!(routes[2]["model"], "new-default");
        for (index, model) in [(3, json!("fixture")), (4, Value::Null)] {
            let route = &routes[index];
            assert_eq!(route["status"], "retained", "{route}");
            assert_eq!(route["origin"], "retained");
            assert_eq!(route["model_source"], "session");
            assert_eq!(route["model"], model);
        }
        assert_eq!(routes[3]["coverage"], "subscription");
        assert_eq!(routes[4]["coverage"], "unknown");
        Ok(())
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
        assert_eq!(routes[3]["model"], "claude-opus-5-6[1m]");
        assert!(routes[3]["reason"].as_str().is_some_and(|e| e.contains("generic Opus")), "{}", routes[3]);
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
