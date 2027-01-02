//! Local routing and dispatch. CLI defaults remain authoritative without opt-in.
pub mod archive;
pub mod dashboard;
pub mod dispatch;
pub mod events;
#[cfg(test)]
mod integration;
pub mod ipc;
mod review_handoff;
pub(crate) mod review_outbox;
pub(crate) mod review_host;
pub mod migration_preview;
mod routing;
pub mod subscription;
use crate::{backends::BackendKind, settings::Settings, store::Store};
use anyhow::{bail, ensure, Context, Result};
pub use routing::{delegate, delegate_blocked, delegate_or_default, rerouted_from};
pub(crate) use routing::open_windows;
pub(crate) use routing::{exhausted_window, has_exhausted_window, nearly_exhausted, window_back, NEARLY_OUT_PCT, UNDATED_HOLD_MS};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

pub mod bench;
mod history_inputs;
pub mod overview;
pub mod planner;
pub mod policy;
pub mod shadow;
pub(crate) mod track_record;
pub(crate) mod web_refusal;

pub fn init(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS orchestration_policy (scope TEXT PRIMARY KEY, body TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS review_choices(scope TEXT PRIMARY KEY, providers TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS orchestration_subscription(account TEXT REFERENCES accounts(id) ON DELETE CASCADE,provider TEXT,model TEXT,transport TEXT,confirmed INTEGER,expires INTEGER,current_generation INTEGER,PRIMARY KEY(account,provider,model,transport));
 CREATE TABLE IF NOT EXISTS orchestration_capabilities(
 account TEXT,provider TEXT,model TEXT,transport TEXT,body TEXT NOT NULL,
 PRIMARY KEY(account,provider,model,transport),
 FOREIGN KEY(account,provider,model,transport) REFERENCES orchestration_subscription(account,provider,model,transport) ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS orchestration_managed(id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS orchestration_runs (id TEXT PRIMARY KEY, generation INTEGER, project TEXT, account TEXT, provider TEXT, body TEXT);
 CREATE TABLE IF NOT EXISTS orchestration_models (account TEXT, model TEXT, body TEXT, PRIMARY KEY(account,model));
 CREATE TABLE IF NOT EXISTS orchestration_tasks (id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE, body TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0);
 CREATE TRIGGER IF NOT EXISTS orchestration_failed AFTER UPDATE OF status ON threads
 WHEN NEW.status='failed' AND OLD.status<>'failed' AND NEW.kind='worker'
 BEGIN
 UPDATE orchestration_tasks SET attempts=attempts+1 WHERE id=NEW.id;
 END;
 CREATE TRIGGER IF NOT EXISTS orchestration_forget_agent AFTER DELETE ON threads
 BEGIN DELETE FROM orchestration_policy WHERE json_extract(scope,'$[0]')='agent' AND json_extract(scope,'$[1]')=OLD.id; END;
 CREATE TABLE IF NOT EXISTS orchestration_usage (account TEXT, body TEXT);")?;
    track_record::init(c)?;
    archive::init(c)
}

fn key(input: &Value) -> Result<String> {
    let p = input["provider"].as_str().unwrap_or("");
    if !input["provider"].is_null() {
        BackendKind::parse(p)?;
    }
    let (scope, id, provider) = match input["scope"].as_str() {
        Some("global") => ("global", "", ""),
        Some("provider") => {
            ensure!(!p.is_empty(), "Missing provider");
            ("provider", "", p)
        }
        Some("project") => (
            "project",
            input["project_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("Missing project_id")?,
            p,
        ),
        Some("agent") => (
            "agent",
            input["thread_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("Missing thread_id")?,
            p,
        ),
        _ => bail!("Invalid scope"),
    };
    Ok(json!([scope, id, provider]).to_string())
}

fn read(c: &rusqlite::Connection, k: &str) -> Result<Value> {
    let body: Option<String> = c
        .query_row(
            "SELECT body FROM orchestration_policy WHERE scope=?",
            [k],
            |r| r.get(0),
        )
        .optional()?;
    let mut v: Value = serde_json::from_str(body.as_deref().unwrap_or("{}"))?;
    let reviewers: Option<String> = c.query_row("SELECT providers FROM review_choices WHERE scope=?", [k], |r| r.get(0)).optional()?;
    if let (Some(list), Some(v)) = (reviewers, v.as_object_mut()) {
        v.insert(REVIEWERS.into(), serde_json::from_str(&list)?);
    }
    Ok(v)
}

/// Kept in a table of its own (`review_choices`). An older Council refuses every launch over a policy
/// field it doesn't know, and going back to one has to stay possible.
const REVIEWERS: &str = "review_providers";

/// Who may review is chosen for everything or for one project, whatever the author's provider is.
fn chooses_reviewers(input: &Value) -> bool {
    input["provider"].is_null() && matches!(input["scope"].as_str(), Some("global" | "project"))
}

pub fn model_id(m: &str) -> Result<()> {
    ensure!(
        m.len() <= 160
            && m.starts_with(|c: char| c.is_ascii_alphanumeric())
            && m.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._[]:".contains(c)),
        "Model name {m:?} has unexpected characters"
    );
    ensure!(
        !m.to_ascii_lowercase().contains("fable") && !m.eq_ignore_ascii_case("auto"),
        "Model is disabled"
    );
    Ok(())
}

/// The exact model Council launches for Claude's generic `opus` choice.
pub const STANDARD_OPUS: &str = "claude-opus-5-6";

/// The exact ID for a generic Claude `opus` choice (any letter case, keeping a `[1m]` suffix),
/// or None for everything else: exact IDs, older Opus pins and other families stay as given.
/// This names the request only. It never establishes that an account can use the model.
pub fn standard_model(model: &str) -> Option<String> {
    let lower = model.trim().to_ascii_lowercase();
    match lower.as_str() {
        "opus" => Some(STANDARD_OPUS.into()),
        "opus[1m]" => Some(format!("{STANDARD_OPUS}[1m]")),
        _ => None,
    }
}

/// A Claude ID without its `[1m]` context suffix, when it has one. The suffix asks for a context
/// size on the same model, so whatever restricts the base ID restricts the suffixed one too.
pub fn context_base(kind: BackendKind, model: &str) -> Option<&str> {
    let at = model.len().checked_sub(4)?;
    (kind == BackendKind::Claude && at > 0 && model.is_char_boundary(at) && model[at..].eq_ignore_ascii_case("[1m]"))
        .then(|| &model[..at])
}

/// Refuse a `[1m]` selection whose base ID is denied, paid or unavailable. The suffixed ID's own
/// restrictions are checked where it is selected. Any restricting row wins over a permissive one.
pub(crate) fn guard_base(
    store: &Store,
    account: Option<&str>,
    kind: BackendKind,
    model: &str,
    denied: &[Value],
) -> Result<()> {
    let Some(base) = context_base(kind, model) else {
        return Ok(());
    };
    ensure!(!denied.iter().any(|id| id.as_str() == Some(base)), "Model denied");
    open_rows(&store.conn(), account, kind, base)
}

/// Every catalog row for this exact ID must be free of paid flags and available. No row is no
/// restriction. Any restricting row wins.
fn open_rows(c: &rusqlite::Connection, account: Option<&str>, kind: BackendKind, id: &str) -> Result<()> {
    let mut q = c.prepare(
        "SELECT body FROM orchestration_models WHERE model=?1 COLLATE NOCASE AND (account=?2 OR ?2 IS NULL)",
    )?;
    for body in q.query_map(params![id, account], |r| r.get::<_, String>(0))? {
        let v: Value = serde_json::from_str(&body?)?;
        if v["provider"].as_str().is_some_and(|p| p != kind.as_str()) {
            continue;
        }
        let open = v["account_available"] == true
            && v["subscription_included"] != false
            && v.get("billing").is_none_or(|b| b == "unknown" || b == "subscription")
            && ["paid", "requires_credits", "extra_usage", "requires_extra_usage", "fable"]
                .iter()
                .all(|k| v.get(*k).is_none_or(|flag| flag == false));
        ensure!(open, "Model unavailable on this account");
    }
    Ok(())
}

/// The account's policy for a model the provider reports in place of the one requested (the same
/// ID with or without `[1m]`, or the ID behind a stored alias). The reported ID must pass what a
/// direct selection of it would: the allow-lists and denials that apply to this agent, and the restrictions on
/// its own catalog row and on its base ID. The launch only checked the requested ID.
pub(crate) fn guard_reported(
    c: &rusqlite::Connection,
    account: &str,
    kind: BackendKind,
    project: Option<&str>,
    agent: &str,
    model: &str,
) -> Result<()> {
    let base = context_base(kind, model);
    for layer in routing::layers_on(c, kind.as_str(), project, Some(agent), None)? {
        // Every allow-list that applies must name the reported ID exactly, as routing requires
        // (policy::qualify). The layer already reads a generic `opus` entry as the exact ID too.
        // An entry in another letter case admits nothing here, as it admits nothing there.
        if let Some(allowed) = layer.get("allowed") {
            let allowed = allowed.as_array().context("Expected model list")?;
            ensure!(allowed.iter().any(|id| id.as_str() == Some(model)), "Model not allowed");
        }
        for id in layer["denied"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            ensure!(
                !id.eq_ignore_ascii_case(model) && !base.is_some_and(|b| id.eq_ignore_ascii_case(b)),
                "Model denied"
            );
        }
    }
    open_rows(c, Some(account), kind, model)?;
    base.map_or(Ok(()), |b| open_rows(c, Some(account), kind, b))
}

/// `standard_model` for a model chosen for `kind`. Only Claude has a generic Opus.
pub fn standard_for(kind: BackendKind, model: Option<String>) -> Option<String> {
    match (kind, model) {
        (BackendKind::Claude, Some(m)) => Some(standard_model(&m).unwrap_or(m)),
        (_, m) => m,
    }
}

/// A policy, role default or request as routing reads it for `provider`: every generic Claude
/// `opus` it names becomes the standard Opus ID, so a policy, a preview and a launch agree. A
/// generic entry in `allowed` or `denied` keeps its spelling and also covers the exact ID, and a
/// denial covers its ID in any letter case. The stored policy is not rewritten, and Codex
/// policies are left alone.
pub(crate) fn standard_policy(provider: Option<&str>, v: &mut Value) {
    if provider == Some("codex") || v["provider"] == "codex" {
        return;
    }
    let Some(fields) = v.as_object_mut() else {
        return;
    };
    for (k, x) in fields.iter_mut() {
        match k.as_str() {
            "model" => {
                if let Some(id) = x.as_str().and_then(standard_model) {
                    *x = json!(id);
                }
            }
            "preferred" | "fallbacks" => {
                for entry in x.as_array_mut().into_iter().flatten() {
                    if let Some(id) = entry.as_str().and_then(standard_model) {
                        *entry = json!(id);
                    }
                }
            }
            "allowed" | "denied" => {
                // Claude IDs are lowercase. A denial typed in another letter case still denies the
                // model everywhere, while an allow-list entry must name it exactly.
                let denial = k == "denied";
                if let Some(list) = x.as_array_mut() {
                    let named = |e: &str| standard_model(e).or_else(|| denial.then(|| e.to_ascii_lowercase()));
                    let exact: Vec<Value> = list.iter().filter_map(|e| e.as_str().and_then(named)).map(Value::from).collect();
                    for id in exact {
                        if !list.contains(&id) {
                            list.push(id);
                        }
                    }
                }
            }
            "role_defaults" => {
                for route in x.as_object_mut().into_iter().flat_map(|roles| roles.values_mut()) {
                    standard_policy(provider, route);
                }
            }
            _ => {}
        }
    }
}

/// A `spawn_worker` request with a generic `opus` model named exactly, unless it asks for Codex.
pub fn standard_request(args: &Value) -> Value {
    let mut out = args.clone();
    let codex = [&args["backend"], &args["provider"]].iter().any(|v| *v == "codex");
    if let (false, Some(id)) = (codex, args["model"].as_str().and_then(standard_model)) {
        out["model"] = json!(id);
    }
    out
}

fn validate(v: &Value, provider: Option<&str>) -> Result<()> {
    for (k, x) in v.as_object().context("Expected a policy object")? {
        match k.as_str() {
            "account_id" => ensure!(
                x.as_str().is_some_and(|id| !id.trim().is_empty()),
                "Missing account ID"
            ),
            "provider_caps" => {
                for (p, n) in x.as_object().context("Expected provider caps")? {
                    BackendKind::parse(p)?;
                    ensure!(n.as_u64().is_some_and(|v| v <= 64), "Invalid provider cap");
                }
            }
            "model" => model_id(x.as_str().context("Expected a model ID")?)?,
            "provider" => {
                BackendKind::parse(x.as_str().context("Expected provider")?)?;
                ensure!(
                    provider.is_none() || provider == x.as_str(),
                    "Provider conflicts with account"
                )
            }
            "max_parallel" => ensure!(
                x.as_u64().is_some_and(|n| n <= 64),
                "Parallel limit must be 0–64"
            ),
            "max_retries" => ensure!(x.is_u64(), "Expected nonnegative retry limit"),
            // Who may review at all. Unlike the account preferences, nothing falls back past it.
            "review_providers" => {
                let list = x.as_array().context("Expected a list of review providers")?;
                ensure!(!list.is_empty(), "Name at least one review provider");
                for p in list {
                    BackendKind::parse(p.as_str().context("Expected a provider")?)?;
                }
            }
            "cross_provider_review" => ensure!(
                matches!(x.as_str(), Some("off" | "prefer" | "require")),
                "Invalid review policy"
            ),
            "role_defaults" => {
                for (role, route) in x.as_object().context("Expected roles")? {
                    ensure!(
                        matches!(role.as_str(), "coordinator" | "reviewer" | "worker"),
                        "Unknown role"
                    );
                    ensure!(
                        route.as_object().is_some_and(|o| o
                            .keys()
                            .all(|k| matches!(k.as_str(), "model" | "effort"))),
                        "Invalid role default"
                    );
                    validate(route, provider)?;
                }
            }
            "profile" => ensure!(
                matches!(
                    x.as_str(),
                    Some("balanced" | "quality" | "performance" | "conservation" | "custom")
                ),
                "Unknown profile"
            ),
            "speed" => ensure!(x == "standard", "Only standard speed is supported"),
            "effort" => ensure!(
                matches!(x.as_str(), Some("low" | "medium" | "high"))
                    || (provider != Some("claude") && x == "xhigh")
                    || (provider != Some("codex") && x == "max"),
                "Unsupported effort"
            ),
            "pinned" => ensure!(
                x.is_boolean()
                    && (x == false
                        || ["account_id", "provider", "model", "effort", "speed"]
                            .iter()
                            .any(|k| v[*k].is_string())),
                "A pin requires an explicit field"
            ),
            "preferred" | "fallbacks" | "allowed" | "denied" => {
                for id in x.as_array().context("Expected model list")? {
                    ensure!(id.is_string(), "Expected model ID")
                }
            }
            _ => bail!("Unknown policy field {k}"),
        }
    }
    Ok(())
}

pub fn save(store: &Store, input: &Value) -> Result<Value> {
    let k = key(input)?;
    let v = &input["policy"];
    validate(v, input["provider"].as_str().or(v["provider"].as_str()))?;
    ensure!(v[REVIEWERS].is_null() || chooses_reviewers(input), "Review providers are chosen for all projects or for one project");
    // Validate the proposed snapshot before writing. Even a rolled-back
    // SQLite write increments total_changes(), used by the sync watcher.
    let mut connection = store.conn();
    let tx = connection.transaction()?;
    let response = snapshot(&tx, input, Some(input))?;
    let mut body = v.clone();
    let reviewers = body.as_object_mut().and_then(|b| b.remove(REVIEWERS)).filter(|l| !l.is_null());
    tx.execute(
        "INSERT OR REPLACE INTO orchestration_policy VALUES (?,?)",
        params![k, body.to_string()],
    )?;
    match reviewers {
        Some(list) => tx.execute("INSERT OR REPLACE INTO review_choices VALUES (?,?)", params![k, list.to_string()])?,
        None => tx.execute("DELETE FROM review_choices WHERE scope=?", [&k])?,
    };
    tx.commit()?;
    Ok(response)
}

#[derive(Debug)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub reason: String,
    scoped_model: bool,
}

pub fn resolve(
    store: &Store,
    s: &Settings,
    kind: BackendKind,
    project: Option<&str>,
    agent: Option<&str>,
    explicit: Option<&str>,
    preview: Option<&Value>,
) -> Result<Choice> {
    let policies = routing::layers(store, kind.as_str(), project, agent, preview)?;
    legacy_choice(s, kind, explicit, preview, &policies)
}

fn legacy_choice(
    s: &Settings,
    kind: BackendKind,
    explicit: Option<&str>,
    preview: Option<&Value>,
    policies: &[Value],
) -> Result<Choice> {
    let legacy = match kind {
        BackendKind::Claude => &s.claude_model,
        BackendKind::Codex => &s.codex_model,
    };
    // The settings default is a generic choice, not a stored pin: `opus` names the standard Opus
    // at every launch. An explicit thread model below is kept exactly as stored.
    let mut model = standard_for(kind, (!legacy.is_empty()).then(|| legacy.clone()));
    let mut scoped_model = false;
    let mut effort = None;
    let mut pin = None;
    let mut denied = vec![];
    for v in policies {
        if let Some(m) = v["model"].as_str() {
            scoped_model = true;
            model = Some(m.into());
            if v["pinned"] == true {
                ensure!(pin.is_none() || pin == model, "Conflicting model pins");
                pin = model.clone()
            }
        }
        if let Some(e) = v["effort"].as_str() {
            effort = Some(e.to_owned())
        }
        if let Some(ids) = v["denied"].as_array() {
            denied.extend(ids.iter().cloned())
        }
    }
    if let Some(m) = explicit.filter(|m| !m.is_empty()) {
        scoped_model = pin.is_some()
            || preview.is_some_and(|x| {
                x["policy"]["model"].as_str().is_some_and(|p| standard_for(kind, Some(p.into())).as_deref() == Some(m))
            });
        model = Some(m.to_owned())
    }
    if let Some(m) = &model {
        model_id(m)?;
        let base = context_base(kind, m);
        ensure!(
            !denied.iter().any(|id| id.as_str() == Some(m.as_str()) || (base.is_some() && id.as_str() == base)),
            "Model denied"
        );
        ensure!(
            pin.as_ref().map_or(true, |wanted| wanted == m),
            "Explicit model conflicts with a pin"
        );
    }
    Ok(Choice {
        model,
        effort,
        reason: "Existing CLI selection".into(),
        scoped_model,
    })
}

impl Choice {
    // Existing model text fields can contain CLI aliases. New policies and delegated
    // model choices must instead refer to an ID reported for this account.
    fn check(self, store: &Store, account: Option<&str>, kind: BackendKind) -> Result<Self> {
        let Some(model) = &self.model else {
            return Ok(self);
        };
        guard_base(store, account, kind, model, &[])?;
        let c = store.conn();
        let body:Option<String>=c.query_row("SELECT body FROM orchestration_models WHERE model=?1 AND (account=?2 OR ?2 IS NULL) AND json_extract(body,'$.provider')=?3 ORDER BY json_extract(body,'$.available') DESC LIMIT 1",params![model,account,kind.as_str()],|r|r.get(0)).optional()?;
        if let Some(data) = body {
            let v: Value = serde_json::from_str(&data)?;
            let existing =
                !self.scoped_model && v["billing"] == "unknown" && v["account_available"] == true;
            let safe = v["subscription_included"] != false
                && [
                    "paid",
                    "requires_credits",
                    "extra_usage",
                    "requires_extra_usage",
                    "fable",
                ]
                .iter()
                .all(|k| v.get(*k).is_none_or(|flag| flag == false));
            ensure!(
                safe && ((v["available"] == true && v["billing"] == "subscription") || existing),
                "Model unavailable on this account"
            );
            if let (Some(e), Some(es)) = (&self.effort, v["efforts"].as_array()) {
                ensure!(
                    es.is_empty() || es.iter().any(|x| x.as_str() == Some(e.as_str())),
                    "Effort unsupported by selected model"
                );
            }
        } else {
            ensure!(
                !self.scoped_model,
                "Model has not been confirmed for this account"
            );
        }
        Ok(self)
    }
}

pub fn launch(
    store: &Store,
    s: &Settings,
    account: &crate::backends::Account,
    project: Option<&str>,
    agent: Option<&str>,
    explicit: Option<&str>,
    options: Option<&Value>,
) -> Result<Choice> {
    // Every start, restart, retry and message asks here, so an excluded provider can't review by
    // any route, also not a review that was already queued when the user excluded it.
    let reviews = match options.map(|o| &o["task"]["review_of"]).filter(|r| r.is_string()) {
        Some(_) => true,
        None => agent.map(|id| dispatch::reviews(store, id)).transpose()?.unwrap_or(false),
    };
    if reviews {
        dispatch::may_review(store, project, account.kind.as_str())?;
    }
    routing::select(
        store,
        s,
        account.kind,
        Some(&account.id),
        project,
        agent,
        explicit,
        options,
    )
}

pub fn delegation_provider(store: &Store, project: &str) -> Result<String> {
    let c = store.conn();
    for k in [json!(["project", project, ""]), json!(["global", "", ""])] {
        if let Some(p) = read(&c, &k.to_string())?["provider"].as_str() {
            return Ok(p.to_owned());
        }
    }
    Ok("claude".into())
}

pub fn preview(store: &Store, s: &Settings, input: &Value) -> Result<Value> {
    key(input)?;
    let kind = BackendKind::parse(
        input["provider"]
            .as_str()
            .context("Preview requires provider")?,
    )?;
    let id = input["thread_id"].as_str();
    let t = id.and_then(|id| store.thread(id).ok());
    let project = t
        .as_ref()
        .map(|t| t.project_id.as_str())
        .or(input["project_id"].as_str());
    let destination = input.get("account_id").is_some();
    let launch_preview = destination
        && input["preview_kind"] != "policy"
        && matches!(input["scope"].as_str(), Some("agent" | "project"));
    // A picker or coordinator proposal for generic `opus` previews the model a launch would use.
    let proposed = standard_for(kind, input["policy"]["model"].as_str().map(String::from));
    let explicit = if launch_preview {
        proposed.as_deref()
    } else {
        t.as_ref()
            .filter(|t| t.backend == kind.as_str())
            .and_then(|t| t.model.as_deref())
    };
    let seat = id.and_then(|id| store.seat(id).ok());
    let chat = seat
        .as_ref()
        .and_then(|seat| store.chat(&seat.chat_id).ok());
    let project = project.or_else(|| chat.as_ref()?.project_id.as_deref());
    let account = input["account_id"].as_str().or_else(|| {
        t.as_ref()
            .filter(|t| t.backend == kind.as_str())
            .and_then(|t| t.account_id.as_deref())
            .or_else(|| seat.as_ref().map(|s| s.account_id.as_str()))
    });
    // WorkerModel sends a proposal, never permission to replace a stored pin.
    let mut proposal = input.clone();
    if launch_preview {
        proposal.as_object_mut().unwrap().remove("policy");
        if let Some(policy) = input.get("policy") {
            let mut request = policy.clone();
            // Older switch pickers echo the whole agent override alongside the
            // proposed model. An unchanged default is still a preference.
            if id.is_some() {
                let saved = read(&store.conn(), &key(input)?)?;
                if let Some(fields) = request.as_object_mut() {
                    fields.retain(|k, v| k == "model" || saved.get(k) != Some(v));
                }
            }
            proposal["request"] = request;
        }
    }
    let decision = (|| -> Result<Choice> {
        if destination {
            let a = store.account(
                input["account_id"]
                    .as_str()
                    .context("Expected destination account")?,
            )?;
            ensure!(
                a.kind == kind,
                "Destination account does not match provider"
            );
        }
        routing::select(
            store,
            s,
            kind,
            account,
            project,
            id,
            explicit,
            Some(&proposal),
        )
    })();
    match decision.and_then(|mut c| {
        if let Some(thread) = t.as_ref().filter(|t| t.cloud && t.backend=="codex") {
            let model = events::cloud_model(store, thread, c)?;
            c = Choice {
                model,
                effort: None,
                scoped_model: false,
                reason: "Codex cloud, provider-managed effort".into(),
            };
        }
        Ok(c)
    }) {
        Ok(c) if c.model.is_some() => Ok(
            json!({"status":"selected","account_id":account,"provider":kind.as_str(),"model":c.model,"effort":c.effort,"speed":"standard","effort_source":if input["cloud"]==true || t.as_ref().is_some_and(|v|v.cloud) {"provider_managed"} else {"requested"},"reason":c.reason}),
        ),
        Ok(c)
            if launch_preview
                && input["scope"] == "project"
                && id.is_none()
                && explicit.is_none()
                && c.effort.is_none()
                && !c.scoped_model =>
        {
            Ok(
                json!({"status":"unverified","account_id":account,"provider":kind.as_str(),"model":null,"effort":null,"speed":"standard","reason":"CLI default, model unverified"}),
            )
        }
        Ok(_) => Ok(
            json!({"status":"blocked","provider":null,"model":null,"effort":null,"speed":null,"reason":"CLI default, no verified selection"}),
        ),
        Err(e) => Ok(
            json!({"status":"blocked","provider":kind.as_str(),"model":null,"effort":null,"speed":"standard","reason":e.to_string()}),
        ),
    }
}

fn baseline() -> &'static Value {
    static REPORT: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    REPORT.get_or_init(|| {
        bench::report(
            &serde_json::from_str(include_str!(
                "../../../scripts/orchestration-bench/baseline.json"
            ))
            .expect("checked benchmark fixture"),
        )
    })
}

pub fn get(store: &Store, input: &Value) -> Result<Value> {
    snapshot(&store.conn(), input, None)
}

fn snapshot(c: &rusqlite::Connection, input: &Value, replacement: Option<&Value>) -> Result<Value> {
    let scope = key(input)?;
    let mut inherited_effort = false;
    let constraints = if let Some(account) = input["account_id"].as_str() {
        let provider = input["provider"]
            .as_str()
            .context("Expected destination provider")?;
        ensure!(
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=? AND kind=?)",
                params![account, provider],
                |r| r.get::<_, bool>(0)
            )?,
            "Destination provider mismatch"
        );
        let layers = routing::layers_on(
            c,
            provider,
            input["project_id"].as_str(),
            input["thread_id"].as_str(),
            replacement,
        )?;
        inherited_effort = layers
            .iter()
            .any(|p| p["effort"].is_string() || p["role_defaults"]["worker"]["effort"].is_string());
        Some(routing::constraints(&layers, Some(account))?)
    } else {
        None
    };
    let policy = match replacement {
        Some(v) => v["policy"].clone(),
        None => read(c, &scope)?,
    };
    let rows = |sql: &str| -> Result<Vec<Value>> {
        let mut q = c.prepare(sql)?;
        let mut out = Vec::new();
        for r in q.query_map([], |r| r.get::<_, String>(0))? {
            let v: Value = serde_json::from_str(&r?)?;
            if input["provider"].is_string() && input["provider"] != v["provider"] {
                continue;
            }
            out.push(v);
        }
        Ok(out)
    };
    let mut models = rows("SELECT body FROM orchestration_models ORDER BY account,model")?;
    for m in &mut models {
        let cloud = input["cloud"] == true;
        subscription::apply(c, m, cloud)?;
    }
    let mut agents = rows("SELECT r.body FROM orchestration_runs r WHERE EXISTS(SELECT 1 FROM threads t WHERE t.id=r.id AND t.generation=r.generation) OR EXISTS(SELECT 1 FROM seats s WHERE s.id=r.id)")?;
    agents.retain(|v| {
        (!input["thread_id"].is_string() || input["thread_id"] == v["thread_id"])
            && (!input["project_id"].is_string() || input["project_id"] == v["project_id"])
    });
    let track_record = match input["project_id"].as_str() {
        Some(p) => track_record::summary(c, p, crate::store::now_ms())?,
        None => json!([]),
    };
    let mut fields = vec!["profile","provider","model","effort","speed","pinned","preferred","fallbacks","allowed","denied","account_id","provider_caps","role_defaults","cross_provider_review","max_parallel","max_retries"];
    if chooses_reviewers(input) {
        fields.push(REVIEWERS);
    }
    Ok(
        json!({"track_record":track_record,"cloud":input["cloud"]==true,"inherited_effort":inherited_effort,"supported_policy_fields":fields,"benchmark":baseline(),"constraints":constraints,"policy":policy,"agents":agents,"models":models,"usage":rows("SELECT body FROM orchestration_usage ORDER BY rowid DESC")?}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_settings_and_explicit_precedence() {
        let st = Store::in_memory().unwrap();
        let s: Settings = toml::from_str("codex_model='old'").unwrap();
        let pick = |m| resolve(&st, &s, BackendKind::Codex, Some("p"), Some("t"), m, None);
        assert_eq!(pick(None).unwrap().model.as_deref(), Some("old"));
        save(&st,&json!({"scope":"provider","provider":"codex","policy":{"model":"base","effort":"medium"}})).unwrap();
        save(&st,&json!({"scope":"project","project_id":"p","provider":"codex","policy":{"model":"project"}})).unwrap();
        assert_eq!(pick(None).unwrap().model.as_deref(), Some("project"));
        assert_eq!(
            pick(Some("worker")).unwrap().model.as_deref(),
            Some("worker")
        );
        save(&st,&json!({"scope":"agent","thread_id":"t","provider":"codex","policy":{"model":"pin","pinned":true}})).unwrap();
        assert!(pick(Some("worker")).is_err());
        assert_eq!(pick(None).unwrap().effort.as_deref(), Some("medium"));
        assert!(resolve(
            &st,
            &s,
            BackendKind::Claude,
            Some("p"),
            Some("t"),
            None,
            None
        )
        .unwrap()
        .model
        .is_none());
    }
    #[test]
    fn delegation_and_conflicting_pins() {
        let st = Store::in_memory().unwrap();
        assert_eq!(delegation_provider(&st, "p").unwrap(), "claude");
        save(&st,&json!({"scope":"project","project_id":"p","policy":{"provider":"codex","model":"one","pinned":true}})).unwrap();
        assert_eq!(delegation_provider(&st, "p").unwrap(), "codex");
        assert_eq!(delegation_provider(&st, "other").unwrap(), "claude");
        save(&st,&json!({"scope":"agent","thread_id":"t","provider":"codex","policy":{"model":"two","pinned":true}})).unwrap();
        assert!(resolve(
            &st,
            &Settings::default(),
            BackendKind::Codex,
            Some("p"),
            Some("t"),
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn reject_unsupported_and_never_invent_auto() {
        let st = Store::in_memory().unwrap();
        for policy in [
            json!({"speed":"fast"}),
            json!({"model":"--bad"}),
            json!({"pinned":true}),
            json!({"effort":"xhigh"}),
            json!({"model":"Fable"}),
        ] {
            assert!(save(
                &st,
                &json!({"scope":"provider","provider":"claude","policy":policy})
            )
            .is_err());
        }
        assert_eq!(
            preview(
                &st,
                &Settings::default(),
                &json!({"scope":"global","provider":"codex"})
            )
            .unwrap()["status"],
            "blocked"
        );
    }
}
