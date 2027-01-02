//! Build decisions from local evidence only. Requests may never supply a registry.
use super::*;

pub(super) fn layers(
    store: &Store,
    provider: &str,
    project: Option<&str>,
    agent: Option<&str>,
    replacement: Option<&Value>,
) -> Result<Vec<Value>> {
    layers_on(&store.conn(), provider, project, agent, replacement)
}

pub(super) fn layers_on(
    c: &rusqlite::Connection,
    provider: &str,
    project: Option<&str>,
    agent: Option<&str>,
    replacement: Option<&Value>,
) -> Result<Vec<Value>> {
    let replacement = replacement.filter(|x| x.get("policy").is_some());
    let replace_key = replacement.map(key).transpose()?;
    let mut layers = Vec::new();
    for (scope, id, p) in [
        ("global", Some(""), ""),
        ("provider", Some(""), provider),
        ("project", project, ""),
        ("project", project, provider),
        ("agent", agent, ""),
        ("agent", agent, provider),
    ] {
        let Some(id) = id else { continue };
        let k = json!([scope, id, p]).to_string();
        let mut value = if replace_key.as_deref() == Some(&k) {
            replacement.unwrap()["policy"].clone()
        } else {
            read(c, &k)?
        };
        // The account a request named for its worker is where the worker starts, not where it has to
        // stay: the worker records its own account, and may move when that one runs out. Only
        // `pinned` keeps it there. Global and project policies always hold.
        let stored = replace_key.as_deref() != Some(&k);
        if let (true, "agent", "", Some(o)) = (stored && value["pinned"] != true, scope, p, value.as_object_mut()) {
            o.remove("account_id");
            o.remove("provider");
        }
        standard_policy(Some(provider), &mut value);
        if value["provider"].as_str().is_some_and(|p| p != provider) {
            bail!("Provider restriction conflicts with account");
        }
        validate(&value, Some(provider))?;
        layers.push(value);
    }
    Ok(layers)
}

fn evidence(
    store: &Store,
    provider: &str,
    account: Option<&str>,
    cloud: bool,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let c = store.conn();
    let account = account.context("Select an account to verify model and allowance")?;
    let mut query =
        c.prepare("SELECT body FROM orchestration_models WHERE account=?1 ORDER BY model")?;
    let mut models = vec![];
    for s in query.query_map([account], |r| r.get::<_, String>(0))? {
        let mut m: Value = serde_json::from_str(&s?)?;
        if m["provider"] != provider || m["account_id"] != account {
            continue;
        }
        subscription::apply(&c, &mut m, cloud)?;
        models.push(m);
    }
    Ok((models, balances(&c, provider, account)?))
}

fn balances(c: &rusqlite::Connection, provider: &str, account: &str) -> Result<Vec<Value>> {
    windows(c, provider, account, false)
}

fn windows(
    c: &rusqlite::Connection,
    provider: &str,
    account: &str,
    recovery: bool,
) -> Result<Vec<Value>> {
    let mut usage = vec![];
    {
        // Token-only events and partial updates must not hide a fresh
        // exhausted window. Never extend an observation's freshness.
        let now = crate::store::now_ms();
        let mut balance = json!({"account_id":account,"provider":provider,"observed_at_ms":now});
        let mut q = c.prepare(
            "SELECT body FROM orchestration_usage WHERE account=? ORDER BY json_extract(body,'$.observed_at_ms') DESC,rowid DESC",
        )?;
        for s in q.query_map([account], |r| r.get::<_, String>(0))? {
            let u: Value = serde_json::from_str(&s?)?;
            let Some(at) = u["observed_at_ms"].as_i64() else {
                continue;
            };
            if u["account_id"] != account
                || u["provider"] != provider
                || at > now
                || (!recovery && at < now - 900_000)
            {
                continue;
            }
            for (pct, reset) in [
                ("remaining_pct", "reset_at_ms"),
                ("weekly_remaining_pct", "weekly_reset_at_ms"),
            ] {
                // A missing or expired reset on a positive reading cannot
                // release another window. Active dated holds can span days.
                if recovery
                    && u[pct].as_f64().is_some_and(|v| v > 0.)
                    && !u[reset].as_i64().is_some_and(|r| r > now)
                {
                    continue;
                }
                if balance[pct].is_null() && u[pct].is_number() {
                    balance[pct] = u[pct].clone();
                    balance[reset] = u[reset].clone();
                    balance["observed_at_ms"] = json!(at);
                }
            }
            if balance["remaining_pct"].is_number() && balance["weekly_remaining_pct"].is_number() {
                break;
            }
        }
        if balance["remaining_pct"].is_number() || balance["weekly_remaining_pct"].is_number() {
            usage.push(balance);
        }
    }
    Ok(usage)
}

/// [`exhausted_window`] for callers that must not go on without a readable balance. An independent
/// exhausted window still holds the account, even if the latest event omitted that window.
pub(crate) fn has_exhausted_window(store: &Store, account: &str) -> Result<bool> {
    window_left(store, account, 0.)
}

/// How long an undated exhausted reading holds an account in the checks that also survive a
/// restart (`exhausted_window`). A dated one holds until its reset.
pub(crate) const UNDATED_HOLD_MS: i64 = 3_600_000;

/// The stored balance says the account is used up right now: a window at 0% that resets in the
/// future, or an undated one seen within the last hour (nothing launches on a held account, so a
/// newer reading might never come). An unreadable balance is logged and doesn't hold it.
pub(crate) fn exhausted_window(store: &Store, account: &str) -> bool {
    window_at_most(store, account, 0.)
}

/// A window with at most this much left runs out in the middle of most tasks.
pub(crate) const NEARLY_OUT_PCT: f64 = 5.;

/// [`exhausted_window`], or so little left that a task would likely be cut off.
pub(crate) fn nearly_exhausted(store: &Store, account: &str) -> bool {
    window_at_most(store, account, NEARLY_OUT_PCT)
}

fn window_at_most(store: &Store, account: &str, left: f64) -> bool {
    let out = window_left(store, account, left);
    crate::repeats::check("usage", account, &out, || format!("couldn't read the stored usage of account {account}"));
    out.unwrap_or(false)
}

fn window_left(store: &Store, account: &str, left: f64) -> Result<bool> {
    let kind = store.account(account)?.kind;
    let now = crate::store::now_ms();
    Ok(windows(&store.conn(), kind.as_str(), account, true)?.iter().any(|u| {
        let fresh = u["observed_at_ms"].as_i64().is_some_and(|at| at >= now - UNDATED_HOLD_MS);
        [("remaining_pct", "reset_at_ms"), ("weekly_remaining_pct", "weekly_reset_at_ms")]
            .iter()
            .any(|(pct, reset)| {
                u[*pct].as_f64().is_some_and(|p| p <= left)
                    && match u[*reset].as_i64().filter(|r| *r > 0) {
                        Some(r) => r > now,
                        None => fresh,
                    }
            })
    }))
}

/// When the last window with at most `left` percent starts over (unix ms), if it said so.
pub(crate) fn window_back(store: &Store, account: &str, left: f64) -> Option<i64> {
    let kind = store.account(account).ok()?.kind;
    let now = crate::store::now_ms();
    let open = windows(&store.conn(), kind.as_str(), account, true).ok()?;
    open.iter()
        .flat_map(|u| [("remaining_pct", "reset_at_ms"), ("weekly_remaining_pct", "weekly_reset_at_ms")].map(|(pct, reset)| (u[pct].as_f64(), u[reset].as_i64())))
        .filter(|(pct, _)| pct.is_some_and(|p| p <= left))
        .filter_map(|(_, reset)| reset.filter(|r| *r > now))
        .max()
}

/// The newest balance of each usage window, for showing to the user, unless that window has started
/// over since. One without a reset time counts for an hour. None when nothing usable was recorded,
/// for example on an account whose work all runs in the cloud, where no command-line tool reports a
/// balance to Council. Scheduling has stricter rules (`windows`), which would hide some of these.
pub(crate) fn open_windows(store: &Store, account: &crate::backends::Account) -> Result<Option<Value>> {
    let now = crate::store::now_ms();
    let c = store.conn();
    let mut q = c.prepare(
        "SELECT body FROM orchestration_usage WHERE account=? AND json_valid(body) ORDER BY json_extract(body,'$.observed_at_ms') DESC,rowid DESC",
    )?;
    let rows = q.query_map([&account.id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let readings: Vec<(i64, Value)> = rows.iter()
        .filter_map(|b| serde_json::from_str::<Value>(b).ok())
        .filter(|u| u["account_id"] == account.id && u["provider"] == account.kind.as_str())
        .filter_map(|u| Some((u["observed_at_ms"].as_i64().filter(|at| *at <= now)?, u)))
        .collect();
    let mut out = json!({});
    let mut read_at = None;
    for (pct, reset) in [("remaining_pct", "reset_at_ms"), ("weekly_remaining_pct", "weekly_reset_at_ms")] {
        let Some((at, u)) = readings.iter().find(|(_, u)| u[pct].is_number()) else { continue };
        let open = match u[reset].as_i64().filter(|r| *r > 0) {
            Some(r) => r > now,
            None => *at >= now - UNDATED_HOLD_MS,
        };
        if open {
            out[pct] = u[pct].clone();
            out[reset] = u[reset].clone();
            // The older of the two, so the page never makes a reading look newer than it is.
            read_at = Some(read_at.map_or(*at, |r: i64| r.min(*at)));
        }
    }
    let Some(at) = read_at else { return Ok(None) };
    out["observed_at_ms"] = json!(at);
    Ok(Some(out))
}

// Ask the planner to apply its task-kind and visual risk floors before
// translating its vocabulary. Never reinterpret unknown levels as routine.
fn risk(facts: &Value, visual: bool) -> Result<Value> {
    let p = planner::plan(
        &json!({"tasks":[{"id":"candidate","task_kind":facts["task_kind"],"risk":facts["risk"],"visual":visual}]}),
    );
    Ok(json!(match p["briefs"]["candidate"]["risk"].as_str() {
        Some("routine") => "low",
        Some("standard") => "medium",
        Some("high") => "high",
        Some("critical") => "critical",
        _ => bail!("Invalid planner risk: {}", p["reason"]),
    }))
}

// Shared by launch and destination pickers. Keep soft preferences out of
// the constraint set so a suggested model never disables another choice.
pub(super) fn constraints(policies: &[Value], account: Option<&str>) -> Result<Value> {
    let mut pin = json!({});
    let mut denied = Vec::new();
    let mut allowed: Option<Vec<Value>> = None;
    for p in policies {
        if let Some(want) = p["account_id"].as_str() {
            ensure!(Some(want) == account, "Account conflicts with pin");
        }
        if let Some(ids) = p["allowed"].as_array() {
            allowed
                .get_or_insert_with(|| ids.clone())
                .retain(|v| ids.contains(v));
        }
        denied.extend(p["denied"].as_array().into_iter().flatten().cloned());
        if p["pinned"] == true {
            for k in ["model", "effort", "speed"] {
                if !p[k].is_null() {
                    ensure!(pin[k].is_null() || pin[k] == p[k], "Conflicting pins");
                    pin[k] = p[k].clone();
                    pin["pinned"] = json!(true);
                }
            }
        }
    }
    if let Some(ids) = allowed {
        pin["allowed"] = json!(ids);
    }
    pin["denied"] = json!(denied);
    Ok(pin)
}

pub(super) fn select(
    store: &Store,
    s: &Settings,
    kind: BackendKind,
    account: Option<&str>,
    project: Option<&str>,
    id: Option<&str>,
    explicit: Option<&str>,
    options: Option<&Value>,
) -> Result<Choice> {
    let provider = kind.as_str();
    let thread = id.and_then(|i| store.thread(i).ok());
    let cloud = thread
        .as_ref()
        .map_or_else(|| options.is_some_and(|o| o["cloud"] == true), |t| t.cloud);

    // A new web session, not a message to an open one.
    let opens = thread.as_ref().is_none_or(|t| t.session_id.is_none() || t.account_id.as_deref() != account);
    if let (true, true, BackendKind::Claude, Some(a)) = (cloud, opens, kind, account) {
        web_refusal::check(store, a)?;
    }

    // Codex resume cannot change models. Feed the retained request into
    // the same exact-model checks as a new explicit selection, before the
    // legacy fast path. A provider-reported model alone is not a request.
    let retained = if let Some(t) = thread.as_ref().filter(|t| {
        t.cloud && t.backend == "codex" && t.session_id.is_some() && provider == "codex"
    }) {
        ensure!(
            t.account_id.as_deref() == account && Some(t.project_id.as_str()) == project,
            "Codex cloud destination changed"
        );
        events::cloud_request(store, t)?
    } else {
        None
    };
    if let (Some(request), Some(original)) = (explicit, retained.as_deref()) {
        ensure!(request == original, "Cannot change a cloud task's model on resume");
    }
    let explicit = retained.as_deref().or(explicit);

    let mut facts = if let Some(t) = thread.as_ref() {
        dispatch::facts(store, &t.id)?
    } else {
        options.map(|o| o["task"].clone()).unwrap_or_default()
    };
    // The fallback of a blocked correction (dispatch::set_routing_fallback) or a blocked new worker
    // or review (delegate_or_default): route on the account's defaults, as a reviewer launch
    // without task facts does. Policies and pins still apply.
    // What makes it a review stays: the reviewer's own defaults and rules are the user's.
    let fallback = facts["routing_fallback"] == true;
    let review = facts["review_of"].is_string()
        || matches!(facts["task_kind"].as_str(), Some("review" | "code_review"));
    if fallback {
        if let Some(f) = facts.as_object_mut() {
            for k in ["task_kind", "risk", "complexity", "context_tokens"] {
                f.remove(k);
            }
        }
    }
    let role = if review {
        "reviewer"
    } else {
        thread.as_ref().map_or("worker", |t| t.kind.as_str())
    };
    let mut policies = layers(store, provider, project, id, options)?;
    let request = options.and_then(|o| o.get("request")).map(|r| {
        let mut r = r.clone();
        standard_policy(Some(provider), &mut r);
        r
    });
    if let Some(request) = &request {
        validate(request, Some(provider))?;
        policies.push(request.clone());
    }
    let mut input = json!({"provider":provider,"role":role,"speed":"standard","now_ms":crate::store::now_ms(),"history":[]});
    let pin = constraints(&policies, account)?;
    let denied_ids: Vec<Value> = pin["denied"].as_array().cloned().unwrap_or_default();
    // A pre-routing local thread can name an alias absent from model/list.
    // Never extend this exception to a new selection or a different runner.
    let existing = thread.as_ref().is_some_and(|t| {
        t.backend == provider
            && t.account_id.as_deref() == account
            && t.model.as_deref() == explicit
            && !t.cloud
            && t.session_id.as_deref().is_some_and(|s| !s.is_empty())
    });
    let previously_routed = existing && explicit.is_some() && store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestration_managed WHERE id=?1)
         OR EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?1 AND
           (account IS NOT ?2 OR json_extract(body,'$.requested_model') IS NOT ?3 OR json_extract(body,'$.effort') IS NOT NULL))",
        params![id,account,explicit],|r|r.get::<_,bool>(0))?;
    // Only a started agent still on its recorded pre-routing request keeps a generic `opus`
    // as stored. Every other selection is routed as the standard Opus ID, whoever passed it.
    let standard = (!existing || previously_routed)
        .then(|| standard_for(kind, explicit.map(String::from)))
        .flatten();
    let explicit = standard.as_deref().or(explicit);
    let mut enabled = facts.get("complexity").is_some()
        || facts.get("context_tokens").is_some()
        || facts["task_kind"].is_string()
        || facts["risk"].is_string()
        || (review && !fallback)
        || explicit.is_some() && (!existing || previously_routed);
    for p in &policies {
        enabled |=
            p.get("allowed").is_some() || p.get("denied").is_some() || p["effort"].is_string();
        for layer in [p, &p["role_defaults"][role]] {
            for k in [
                "profile",
                "model",
                "effort",
                "speed",
                "preferred",
                "fallbacks",
                "cross_provider_review",
            ] {
                if !layer[k].is_null() {
                    if k == "cross_provider_review" && input[k] == "require" {
                        continue;
                    }
                    input[k] = layer[k].clone();
                    enabled |= matches!(k, "profile" | "model" | "preferred" | "fallbacks")
                        || (k == "cross_provider_review" && role == "reviewer" && !fallback)
                        || (k == "effort" && layer != p);
                }
            }
        }
    }
    if cloud {
        ensure!(
            input["effort"].is_null() && pin["effort"].is_null() && facts["effort"].is_null(),
            "Cloud cannot enforce requested or inherited effort: Codex cloud and Claude on the web choose their own. Start it again without effort only if the user accepts that"
        );
    }
    if cloud && provider == "claude" {
        ensure!(facts["visual"] != true, crate::projects::placement::NO_WEB_GRAPHICS);
        // Layers and constraints already checked the destination. Only model,
        // effort and speed pins need enforcement by the web session itself.
        ensure!(
            !enabled
                && (!review || fallback)
                && explicit.is_none()
                && s.claude_model.is_empty()
                && input["speed"] == "standard"
                && pin["pinned"] != true,
            "Claude web sessions cannot enforce model, effort, speed or routing policy"
        );
    }
    if fallback && review && input["cross_provider_review"] == "require" {
        let author = facts["review_of"].as_str().map(|id| store.thread(id)).transpose()?;
        ensure!(
            author.is_some_and(|t| t.backend != provider),
            "Routing blocked: the review policy requires another provider than the author's"
        );
    }
    if !enabled {
        return legacy_choice(s, kind, explicit, options, &policies)?.check(store, account, kind);
    }
    if let Some(author) = facts["review_of"].as_str() {
        let target = store.thread(author)?;
        ensure!(
            Some(target.project_id.as_str()) == project && target.kind == "worker",
            "Invalid review target"
        );
        input["author_provider"] = json!(target.backend);
    } else if role == "reviewer" {
        if let Some(p) = project {
            if let Some(a) = store.project(p)?.coordinator_account_id {
                input["author_provider"] = json!(store.account(&a)?.kind.as_str())
            }
        }
    }
    for k in [
        "task_kind",
        "risk",
        "complexity",
        "blocking",
        "context_tokens",
        "visual",
    ] {
        if !facts[k].is_null() {
            input[k] = facts[k].clone()
        }
    }
    if let Some(t) = thread.as_ref() {
        input["visual"] = json!(t.visual);
        if t.session_id.is_some() && t.account_id.as_deref() == account {
            let model:Option<String>=store.conn().query_row("SELECT json_extract(body,'$.confirmed_model') FROM orchestration_runs WHERE id=? AND account=?",params![t.id,account],|r|r.get(0)).optional()?.flatten();
            input["session_model"] = json!(model);
        }
    }
    input["risk"] = risk(&facts, input["visual"] == true)?;
    input["scopes"] = json!({"global":pin});
    let mut hard = json!({"provider":provider,"pinned":true});
    if let Some(m) = explicit.filter(|m| !m.is_empty()) {
        model_id(m)?;
        hard["model"] = json!(m);
    }
    for field in ["effort", "speed"] {
        if let Some(v) = options
            .and_then(|o| o["request"].get(field))
            .or_else(|| facts.get(field))
        {
            hard[field] = v.clone();
        }
    }
    input["scopes"]["task"] = hard.clone();
    let (mut models, usage) = evidence(store, provider, account, cloud)?;
    // An explicit `[1m]` request whose base ID is denied, paid or unavailable is refused by name.
    if let Some(m) = hard["model"].as_str() {
        guard_base(store, account, kind, m, &denied_ids)
            .map_err(|e| anyhow::anyhow!("Routing blocked: {e} (base model of {m})"))?;
    }
    // Automatic routing never ranks such a variant: the next eligible model takes its place.
    models.retain(|m| {
        m["id"].as_str().is_none_or(|id| guard_base(store, account, kind, id, &denied_ids).is_ok())
    });
    input["models"] = Value::Array(models);
    input["usage"] = Value::Array(usage);
    input["now_ms"] = json!(crate::store::now_ms());
    if let (true, Some(p)) = (s.adaptive_routing, project) {
        input["history"] =
            track_record::history(&store.conn(), p, &input, crate::store::now_ms())?;
    }
    let out = policy::route(&input);
    ensure!(
        out["status"] == "selected",
        "Routing blocked: {}",
        out["reason"].as_str().unwrap_or("no route")
    );
    ensure!(
        out["provider"] == provider && out["speed"] == "standard",
        "Unsupported route"
    );
    for field in ["provider", "model", "effort", "speed"] {
        ensure!(
            hard[field].is_null() || hard[field] == out[field],
            "Route changed explicit {field}"
        );
    }
    let model = out["model"].as_str().context("Missing model")?;
    model_id(model)?;
    // A `[1m]` route never outruns a denial, paid flag or unavailability of its base ID.
    guard_base(store, account, kind, model, &denied_ids)
        .map_err(|e| anyhow::anyhow!("Routing blocked: {e} (base model of {model})"))?;
    validate(&json!({"effort":out["effort"]}), Some(provider))?;
    Ok(Choice {
        model: Some(model.to_string()),
        effort: if cloud {
            None
        } else {
            out["effort"].as_str().map(String::from)
        },
        scoped_model: true,
        reason: if cloud {
            "Codex cloud, provider-managed effort".into()
        } else {
            out["reason"]
                .as_str()
                .unwrap_or("Selected by policy")
                .to_owned()
        },
    })
}

/// An explicit backend or account is a hard boundary while it has usage left.
/// When every account it allows (or the Claude default) is at a usage limit,
/// the work goes to the other provider instead of failing; see `rerouted`.
pub fn delegate(
    st: &crate::state::AppState,
    project: &crate::store::Project,
    args: &Value,
    options: &Value,
) -> Result<crate::backends::Account> {
    let mut fixed = None;
    let e = match delegate_once(st, project, args, options, &mut fixed) {
        Ok(a) => return Ok(a),
        Err(e) => e,
    };
    // Claude refuses the named account a web session. Another Claude account does the same work.
    if e.is::<web_refusal::Held>() && args["account"].is_string() {
        let mut alt = args.clone();
        if let Some(o) = alt.as_object_mut() {
            o.remove("account");
            o.insert("backend".into(), json!("claude"));
        }
        if let Ok(a) = delegate_once(st, project, &alt, options, &mut None) {
            return Ok(a);
        }
    }
    // Only a request held to one provider by its own words (backend, account) or by the legacy
    // Claude default reroutes. Ranked requests already skip held accounts; a policy's provider or
    // account pin is the user's rule and stays.
    let Some(provider) = fixed else {
        return Err(e);
    };
    let Some(other) = exhausted_choice(st, args, provider)? else {
        return Err(e);
    };
    let mut alt = args.clone();
    if let Some(o) = alt.as_object_mut() {
        for k in ["account", "backend", "provider"] {
            o.remove(k);
        }
        o.insert("backend".into(), json!(other));
    }
    // A choice the other provider can't honor (a Claude model, say) keeps the original error.
    delegate_once(st, project, &alt, options, &mut None).map_err(|_| e)
}

/// `delegate`, and when the router has no confirmed model for the task, the account's defaults.
/// The hints a coordinator gives (`review_of`, `task_kind`, `risk`, `complexity`,
/// `context_tokens`) ask the router for models whose subscription coverage the owner confirmed.
/// Nobody has confirmed any on a new installation, and then no such worker or review could ever
/// start. As for a correction, the work keeps its assignment and is marked `routing_fallback` in
/// `options`. An explicit model or effort, a policy and critical work are never dropped.
///
/// An account that is out of usage, or nearly, then gives way to one that isn't: another account
/// of the same provider first, else the other provider, whatever the request named.
pub fn delegate_or_default(
    st: &crate::state::AppState,
    project: &crate::store::Project,
    args: &Value,
    options: &mut Value,
) -> Result<crate::backends::Account> {
    let picked = delegate_blocked(st, project, args, options)?;
    if !crate::chats::nearly_out(st, &picked.id) {
        return Ok(picked);
    }
    let target = args["review_of"].as_str().map(|id| st.store.thread(id)).transpose()?;
    let critical = target.as_ref().map(|t| dispatch::critical(&st.store, t)).transpose()?.unwrap_or(false);
    let author = target.as_ref().and_then(|t| t.account_id.clone());
    let mut others: Vec<_> = st
        .store
        .accounts()?
        .into_iter()
        .filter(|a| a.id != picked.id && !crate::chats::nearly_out(st, &a.id))
        // Claude on the web can't do read-only work, except a review that isn't critical.
        .filter(|a| a.kind != BackendKind::Claude || args["cloud"] != true || args["permission_profile"] != "read_only" || (target.is_some() && !critical))
        // The author's own account only when the picked one has nothing left at all.
        .filter(|a| author.as_deref() != Some(a.id.as_str()) || (!critical && crate::chats::exhausted(st, &picked.id)))
        .collect();
    let all = st.store.accounts()?;
    others.sort_by_key(|a| (author.as_deref() == Some(a.id.as_str()), a.kind != picked.kind, crate::projects::coordinator::set_aside(project, &all, a)));
    for other in others {
        let mut alt = args.clone();
        let mut opts = options.clone();
        for v in [&mut alt, &mut opts] {
            if let Some(o) = v.as_object_mut() {
                for k in ["backend", "provider", "account", "account_id"] {
                    o.remove(k);
                }
            }
        }
        alt["account"] = json!(other.id);
        // A web session can't enforce a routed model, so its review runs on the defaults.
        if target.is_some() && args["cloud"] == true && other.kind == BackendKind::Claude {
            opts["task"]["routing_fallback"] = json!(true);
        }
        // A choice it can't honor (a model of the other provider, a policy) keeps the first pick.
        if let Ok(a) = delegate_blocked(st, project, &alt, &mut opts) {
            if a.id == other.id {
                *options = opts;
                return Ok(a);
            }
        }
    }
    Ok(picked)
}

/// [`delegate`], else the account's defaults (see [`delegate_or_default`]).
pub fn delegate_blocked(
    st: &crate::state::AppState,
    project: &crate::store::Project,
    args: &Value,
    options: &mut Value,
) -> Result<crate::backends::Account> {
    let blocked = match delegate(st, project, args, options) {
        Err(e) if e.to_string().contains("Routing blocked") => e,
        other => return other,
    };
    let mut plain = args.clone();
    let hints = plain.as_object_mut().context("Expected worker arguments")?;
    let hinted = ["task_kind", "risk", "complexity", "context_tokens", "review_of"]
        .iter()
        .filter(|k| hints.remove(**k).is_some())
        .count();
    let target = args["review_of"].as_str().map(|id| st.store.thread(id)).transpose()?;
    let critical = dispatch::critical_facts(&options["task"], args["visual"] == true)?
        || target.as_ref().map(|t| dispatch::critical(&st.store, t)).transpose()?.unwrap_or(false);
    if critical {
        return Err(blocked.context(
            "Critical work and its reviews run only on a model with confirmed coverage. The user can confirm one in Settings → Model routing → Model subscription coverage",
        ));
    }
    if hinted == 0 || ["model", "effort"].iter().any(|k| args.get(*k).is_some()) {
        return Err(blocked);
    }
    let named = ["backend", "provider", "account"].iter().any(|k| args.get(*k).is_some());
    let mut defaults = options.clone();
    defaults["task"]["routing_fallback"] = json!(true);
    let account = match &target {
        Some(t) if !named => {
            // The best reviewer first. One that a policy rules out gives way to the next.
            let (mut tried, mut refused) = (vec![], None);
            loop {
                let next = match crate::projects::autopilot::reviewer_accounts(st, project, t, 1, &tried) {
                    Ok(mut picked) => picked.remove(0),
                    Err(none) => return Err(refused.unwrap_or(none)),
                };
                plain["account"] = json!(next.id);
                match delegate(st, project, &plain, &defaults) {
                    Ok(a) => break a,
                    Err(e) => refused = refused.or(Some(e)),
                }
                tried.push(next.id);
            }
        }
        _ => delegate(st, project, &plain, &defaults)?,
    };
    *options = defaults;
    Ok(account)
}

/// The provider to use instead when everything the request was held to is at a usage limit:
/// the named account, else every account of `provider`. None when one of them still has usage,
/// or the other provider has no account with usage left.
fn exhausted_choice(st: &crate::state::AppState, args: &Value, provider: &str) -> Result<Option<&'static str>> {
    let all = st.store.accounts()?;
    let named = args["account"].as_str().filter(|n| !n.trim().is_empty());
    let asked: Vec<_> = all
        .iter()
        .filter(|a| a.kind.as_str() == provider && named.is_none_or(|n| a.id == n || a.name.eq_ignore_ascii_case(n)))
        .collect();
    if asked.is_empty() || !asked.iter().all(|a| crate::chats::exhausted(st, &a.id)) {
        return Ok(None);
    }
    let other = match BackendKind::parse(provider)? {
        BackendKind::Claude => "codex",
        BackendKind::Codex => "claude",
    };
    let usable = all
        .iter()
        .any(|a| a.kind.as_str() == other && !crate::chats::exhausted(st, &a.id));
    Ok(usable.then_some(other))
}

/// Whether `delegate` moved the work off what the request named, and from what.
pub fn rerouted_from(args: &Value, account: &crate::backends::Account) -> Option<String> {
    if let Some(n) = args["account"].as_str().filter(|n| !n.trim().is_empty()) {
        if account.id != n && !account.name.eq_ignore_ascii_case(n) {
            return Some(n.to_string());
        }
    }
    let backend = args.get("backend").or_else(|| args.get("provider")).and_then(Value::as_str)?;
    (backend != account.kind.as_str()).then(|| backend.to_string())
}

/// `reroutable` receives the provider when the request itself (or the legacy default) fixed it.
fn delegate_once(
    st: &crate::state::AppState,
    project: &crate::store::Project,
    args: &Value,
    options: &Value,
    reroutable: &mut Option<&'static str>,
) -> Result<crate::backends::Account> {
    use crate::projects::coordinator::pick_account;
    let named = args
        .get("account")
        .map(|v| v.as_str().context("Expected account"))
        .transpose()?;
    if let (Some(backend), Some(provider)) = (args.get("backend"), args.get("provider")) {
        ensure!(backend == provider, "Conflicting backend and provider");
    }
    let backend = args
        .get("backend")
        .or_else(|| args.get("provider"))
        .map(|v| v.as_str().context("Expected backend or provider"))
        .transpose()?;
    if let Some(p) = backend {
        BackendKind::parse(p)?;
    }
    let all = st.store.accounts()?;
    let named = if let Some(n) = named {
        ensure!(!n.trim().is_empty(), "Expected account");
        let mut matches = all.iter().filter(|a| {
            backend.is_none_or(|p| p == a.kind.as_str())
                && (a.id == n || a.name.eq_ignore_ascii_case(n))
        });
        let a = matches.next().context("No matching account")?;
        ensure!(matches.next().is_none(), "Ambiguous account name");
        Some(a)
    } else {
        None
    };
    let mut common = json!({});
    for k in [
        json!(["global", "", ""]),
        json!(["project", project.id, ""]),
    ] {
        let p = read(&st.store.conn(), &k.to_string())?;
        common
            .as_object_mut()
            .unwrap()
            .extend(p.as_object().context("Invalid policy")?.clone());
    }
    standard_policy(None, &mut common);
    let restricted = common["account_id"]
        .as_str()
        .map(|id| st.store.account(id))
        .transpose()?;
    let fixed = backend
        .or_else(|| named.map(|a| a.kind.as_str()))
        .or(common["provider"].as_str())
        .or_else(|| restricted.as_ref().map(|a| a.kind.as_str()));
    let review = args["review_of"].is_string() || args["task_kind"] == "review";
    let legacy = !review
        && args.get("complexity").is_none()
        && args.get("context_tokens").is_none()
        && !args["task_kind"].is_string()
        && !args["model"].is_string()
        && !args["risk"].is_string()
        && !args["effort"].is_string()
        && ![
            "profile",
            "preferred",
            "fallbacks",
            "model",
            "role_defaults",
            "allowed",
            "denied",
            "account_id",
            "effort",
        ]
        .iter()
        .any(|k| common.get(*k).is_some());
    let own = backend
        .or_else(|| named.map(|a| a.kind.as_str()))
        .or((fixed.is_none() && args["cloud"] != true && legacy).then_some("claude"));
    *reroutable = own.and_then(|p| BackendKind::parse(p).ok()).map(|k| k.as_str());
    let fixed = fixed
        .or((args["cloud"] == true).then_some("codex"))
        .or(legacy.then_some("claude"));
    let mut request = json!({"role":if review{"reviewer"}else{"worker"},"speed":"standard","now_ms":crate::store::now_ms()});
    for k in [
        "profile",
        "preferred",
        "fallbacks",
        "model",
        "cross_provider_review",
    ] {
        if let Some(value) = common.get(k) {
            request[k] = value.clone()
        }
    }
    for k in [
        "risk",
        "task_kind",
        "complexity",
        "context_tokens",
        "blocking",
        "visual",
        "model",
    ] {
        if let Some(value) = args.get(k) {
            request[k] = value.clone()
        }
    }
    request["risk"] = risk(args, args["visual"] == true)?;
    if args["model"].is_string() {
        request["scopes"] = json!({"task":{"model":args["model"],"pinned":true}});
    }
    if let Some(id) = args["review_of"].as_str() {
        let t = st.store.thread(id)?;
        ensure!(
            t.project_id == project.id && t.kind == "worker",
            "Invalid review target"
        );
        request["author_provider"] = json!(t.backend);
    }
    // Claude on the web can't review (its turns have no end to read a verdict from), so the
    // project's web setting doesn't apply to an assigned review, nor to other read-only work
    // that is here for lack of Codex usage.
    let off_web = args["review_of"].is_string()
        || options["task"]["review_of"].is_string()
        || crate::projects::placement::read_only_here(st, args);
    let mut accounts = vec![];
    let mut models = vec![];
    let mut usage = vec![];
    let mut last_error = None;
    let limits = crate::chats::limits(st);
    // Claude's part of this may end up on the web, also when that is decided only later
    // (`projects::placement`). An account it refuses there comes last.
    let web = args["cloud"] == true || st.settings().cloud_first || project.worker_tools.claude_cloud_default;
    for provider in ["claude", "codex"] {
        if fixed.is_some_and(|p| p != provider) {
            continue;
        }

        let first = pick_account(st, project, provider, named.map(|a| a.id.as_str())).ok();
        let mut candidates: Vec<_> = all
            .iter()
            .filter(|a| a.kind.as_str() == provider && named.is_none_or(|n| a.id == n.id))
            .collect();
        candidates.sort_by_key(|a| (
            web && web_refusal::held(&st.store, &a.id),
            first.as_ref().is_none_or(|f| f.id != a.id),
            crate::projects::coordinator::set_aside(project, &all, a),
        ));
        for account in candidates {
            if limits
                .iter()
                .any(|l| l.account_id == account.id && l.limited)
            {
                continue;
            }
            // Ranked routes weigh the stored balance below; a fixed one returns early, so check
            // it here, where an in-memory hold may be gone after a restart.
            if fixed.is_some() && exhausted_window(&st.store, &account.id) {
                last_error = Some(anyhow::anyhow!("{}: allowance exhausted or reserved", account.name));
                continue;
            }
            // Claude on the web can't do graphical work, so the project's setting doesn't apply to
            // it: cloud first places it (spawn_worker), on Codex cloud unless it needs this computer,
            // and checks that route.
            if provider == "claude" && fixed.is_some() && crate::projects::placement::web_graphics(st, project, args) {
                let here = crate::projects::placement::local_only(args).is_some();
                for k in ["model", "effort", "speed"] {
                    ensure!(here || args.get(k).is_none() || (k == "speed" && args[k] == "standard"), "{} It would run on Codex cloud, which can't honor the {k} chosen here. Start it again without {k} only if the user accepts that", crate::projects::placement::NO_WEB_GRAPHICS);
                }
                return Ok(account.clone());
            }
            let mut opt = options.clone();
            let mut task = opt
                .as_object_mut()
                .context("Invalid launch")?
                .remove("task")
                .unwrap_or_else(|| json!({}));
            // Validate exactly the supplied constraints during candidate
            // selection, including provider-only and account-only pins.
            if backend.is_some() {
                opt["provider"] = json!(provider);
            }
            if named.is_some() {
                opt["account_id"] = json!(account.id);
            }
            task["visual"] = json!(args["visual"] == true);
            for k in ["effort", "speed"] {
                if let Some(v) = args.get(k) {
                    task[k] = v.clone();
                }
            }
            let cloud = args["cloud"].as_bool().unwrap_or(if provider=="claude" { project.worker_tools.claude_cloud_default && !off_web } else { project.worker_tools.cloud_default });
            for k in ["complexity", "context_tokens"] {
                if let Some(v) = args.get(k) {
                    task[k] = v.clone();
                }
            }
            let input = json!({"cloud":cloud,"scope":"agent","thread_id":"candidate","provider":provider,"policy":opt,"task":task});
            let c = match select(
                &st.store,
                &st.settings(),
                account.kind,
                Some(&account.id),
                Some(&project.id),
                Some("candidate"),
                args["model"].as_str(),
                Some(&input),
            ) {
                Ok(c) => c,
                Err(e) => {
                    last_error = Some(e);
                    continue;
                }
            };
            if fixed.is_some() {
                return Ok(account.clone());
            }
            let (catalog, obs) = evidence(&st.store, provider, Some(&account.id), cloud)?;
            if let Some(mut model) = catalog
                .into_iter()
                .find(|m| m["id"].as_str() == c.model.as_deref())
            {
                if c.effort.is_some() {
                    model["efforts"] = json!([c.effort]);
                }
                models.push(model);
                usage.extend(obs);
                accounts.push(account.clone());
                break;
            }
        }
    }
    if accounts.is_empty() {
        return Err(last_error.unwrap_or_else(|| anyhow::anyhow!("No eligible delegation account")));
    }
    request["models"] = Value::Array(models);
    request["usage"] = Value::Array(usage);
    request["now_ms"] = json!(crate::store::now_ms());
    let out = policy::route(&request);
    ensure!(
        out["status"] == "selected",
        "No verified delegation route: {}",
        out["reason"]
    );
    accounts
        .into_iter()
        .find(|a| out["provider"] == a.kind.as_str())
        .context("Selected provider unavailable")
}
