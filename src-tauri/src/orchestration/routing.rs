//! Build decisions from local evidence only. Requests may never supply a registry.
use super::*;

pub(super) fn layers(
    store: &Store,
    provider: &str,
    project: Option<&str>,
    agent: Option<&str>,
    replacement: Option<&Value>,
) -> Result<Vec<Value>> {
    let replacement = replacement.filter(|x| x.get("policy").is_some());
    let replace_key = replacement.map(key).transpose()?;
    let c = store.conn();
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
        let value = if replace_key.as_deref() == Some(&k) {
            replacement.unwrap()["policy"].clone()
        } else {
            read(&c, &k)?
        };
        if value["provider"].as_str().is_some_and(|p| p != provider) {
            ensure!(
                value["pinned"] != true,
                "Pinned provider conflicts with account"
            );
            continue;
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
) -> Result<(Vec<Value>, Vec<Value>)> {
    let c = store.conn();
    let mut query=c.prepare("SELECT body FROM orchestration_models WHERE account=?1 OR ?1 IS NULL ORDER BY account,model")?;
    let mut models = vec![];
    for s in query.query_map([account], |r| r.get::<_, String>(0))? {
        let mut m: Value = serde_json::from_str(&s?)?;
        if m["provider"] != provider {
            continue;
        }
        if m["billing"] != "subscription" {
            m["available"] = json!(false)
        }
        if m["current"] != true {
            m["auto"] = json!(false)
        }
        models.push(m);
    }
    let mut usage = vec![];
    if let Some(account) = account {
        let mut q = c.prepare(
            "SELECT body FROM orchestration_usage WHERE account=? ORDER BY rowid DESC LIMIT 128",
        )?;
        for s in q.query_map([account], |r| r.get::<_, String>(0))? {
            let u: Value = serde_json::from_str(&s?)?;
            if u["provider"] == provider
                && (u["remaining_pct"].is_number() || u["weekly_remaining_pct"].is_number())
            {
                usage.push(u);
                break;
            }
        }
    }
    Ok((models, usage))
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
    let facts = if let Some(t) = thread.as_ref() {
        dispatch::facts(store, &t.id)?
    } else {
        options.map(|o| o["task"].clone()).unwrap_or_default()
    };
    let review = facts["review_of"].is_string()
        || matches!(facts["task_kind"].as_str(), Some("review" | "code_review"));
    let role = if review {
        "reviewer"
    } else {
        thread.as_ref().map_or("worker", |t| t.kind.as_str())
    };
    let policies = layers(store, provider, project, id, options)?;
    let mut input = json!({"provider":provider,"role":role,"speed":"standard","now_ms":crate::store::now_ms(),"history":[]});
    let mut denied = Vec::new();
    let mut pin = json!({});
    let mut enabled = false;
    for p in &policies {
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
                        || (k == "cross_provider_review" && role == "reviewer")
                        || (k == "effort" && layer != p);
                }
            }
            if layer["pinned"] == true {
                for k in ["model", "effort", "speed"] {
                    if !layer[k].is_null() {
                        ensure!(pin[k].is_null() || pin[k] == layer[k], "Conflicting pins");
                        pin[k] = layer[k].clone();
                    }
                }
                pin["pinned"] = json!(true);
            }
        }
        denied.extend(p["denied"].as_array().into_iter().flatten().cloned());
    }
    let legacy = resolve(store, s, kind, project, id, explicit, options)?;
    if !enabled {
        return legacy.check(store, account, kind);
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
    input["denied"] = json!(denied);
    input["scopes"] = json!({"global":pin});
    if let Some(m) = explicit.filter(|m| !m.is_empty()) {
        input["scopes"]["task"] = json!({"model":m,"pinned":true});
    }
    if let Some(e) = facts["effort"].as_str() {
        input["scopes"]["stage"] = json!({"effort":e,"pinned":true});
    }
    let (models, usage) = evidence(store, provider, account)?;
    input["models"] = Value::Array(models);
    input["usage"] = Value::Array(usage);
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
    let model = out["model"].as_str().context("Missing model")?;
    model_id(model)?;
    validate(&json!({"effort":out["effort"]}), Some(provider))?;
    Ok(Choice {
        model: Some(model.to_string()),
        effort: out["effort"].as_str().map(String::from),
        scoped_model: true,
    })
}
