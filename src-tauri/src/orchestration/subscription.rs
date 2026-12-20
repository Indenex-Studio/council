//! Owner assertions are separate from observed identity and capability data.
//! Only the local desktop command can write them. Never accept these via policy or MCP.
use super::*;
use crate::store::now_ms;
use rusqlite::Connection;

fn eligible(m: &Value) -> bool {
    m["verified"] == true
        && m["account_available"] == true
        && m["subscription_included"] != false
        && m["billing"] == "unknown"
        && [
            "paid",
            "requires_credits",
            "extra_usage",
            "requires_extra_usage",
            "fable",
        ]
        .iter()
        .all(|k| m.get(*k).is_none_or(|v| v == false))
}

fn observed(m: &Value, transport: &str) -> bool {
    let Some(id) = m["id"].as_str() else {
        return false;
    };
    if model_id(id).is_err() || !eligible(m) {
        return false;
    }
    match m["provider"].as_str() {
        Some("codex") => m["source"] == "codex:model/list",
        Some("claude") => {
            transport == "local"
                && m["source"] == "claude:init"
                && !matches!(
                    id.to_ascii_lowercase().trim_end_matches("[1m]"),
                    "opus" | "sonnet" | "haiku" | "default" | "best" | "opusplan"
                )
        }
        _ => false,
    }
}

// Specialties are never inferred from tool names, model names or plan type.
// The owner must supply a separate, reviewable basis for any extra assertions.
fn assertions(input: &Value, m: &Value) -> Result<Value> {
    let mut out = json!({});
    for field in ["efforts", "capabilities"] {
        let Some(value) = input.get(field) else {
            continue;
        };
        let entries = value.as_array().context("Expected an evidence list")?;
        let mut unique = std::collections::HashSet::new();
        for entry in entries {
            let name = entry.as_str().context("Expected a string")?;
            ensure!(unique.insert(name), "Duplicate {field} entry");
            if field == "efforts" {
                ensure!(
                    m["provider"] == "claude" && matches!(name, "low" | "medium" | "high" | "max"),
                    "Cannot override provider efforts"
                );
            } else {
                ensure!(
                    matches!(
                        name,
                        "coding"
                            | "review"
                            | "complex_engineering"
                            | "testing"
                            | "architecture"
                            | "leadership"
                    ) || (m["provider"] == "claude" && name == "vision"),
                    "Unsupported capability assertion"
                );
            }
        }
        if !entries.is_empty() {
            out[field] = value.clone();
        }
    }
    if m["provider"] == "claude" {
        ensure!(
            out["efforts"].is_array(),
            "Confirm supported Claude efforts"
        );
    }
    if let Some(size) = input.get("context_window") {
        let size = size
            .as_u64()
            .filter(|n| *n > 0 && *n <= 9007199254740991)
            .context("Expected a positive context window")?;
        ensure!(
            m["context_window"]
                .as_u64()
                .is_none_or(|limit| size <= limit),
            "Context exceeds the observed window"
        );
        out["context_window"] = json!(size);
    }
    if out != json!({}) {
        let basis = input["evidence_ref"]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= 256 && !v.contains(char::is_control))
            .context("Provide a short non-secret evidence reference")?;
        out["evidence_ref"] = json!(basis);
    }
    Ok(out)
}

pub fn set(store: &Store, input: &Value) -> Result<Value> {
    let account = input["account_id"].as_str().context("Expected account")?;
    let provider = input["provider"].as_str().context("Expected provider")?;
    let id = input["model"].as_str().context("Expected exact model")?;
    let transport = input["transport"].as_str().context("Expected transport")?;
    ensure!(matches!(transport, "local" | "cloud"), "Unknown transport");
    let mut c = store.conn();
    let tx = c.transaction()?;
    let key = params![account, provider, id, transport];
    match input["action"].as_str() {
        Some("revoke") => {
            tx.execute("DELETE FROM orchestration_subscription WHERE account=? AND provider=? AND model=? AND transport=?",key)?;
        }
        Some("confirm") => {
            model_id(id)?;
            for key in input.as_object().context("Expected confirmation")?.keys() {
                ensure!(
                    matches!(
                        key.as_str(),
                        "account_id"
                            | "provider"
                            | "model"
                            | "transport"
                            | "action"
                            | "subscription_only"
                            | "current_generation"
                            | "expires_at_ms"
                            | "efforts"
                            | "capabilities"
                            | "context_window"
                            | "evidence_ref"
                    ),
                    "Unexpected confirmation field {key}"
                );
            }
            ensure!(
                input["subscription_only"] == true,
                "Explicit subscription-only confirmation required"
            );
            let now = now_ms();
            let expires = input["expires_at_ms"].as_i64().context("Expiry required")?;
            ensure!(expires > now, "Confirmation has expired");
            let body:String=tx.query_row("SELECT m.body FROM orchestration_models m JOIN accounts a ON a.id=m.account WHERE a.id=? AND a.kind=? AND m.model=?",params![account,provider,id],|r|r.get(0)).context("Refresh this account’s model catalog first")?;
            let m: Value = serde_json::from_str(&body)?;
            ensure!(
                observed(&m, transport)
                    && m["provider"] == provider
                    && m["id"] == id
                    && m["account_id"] == account,
                "Missing discovery or conflicting billing evidence"
            );
            let extra = assertions(input, &m)?;
            let current = input["current_generation"] == true;
            ensure!(
                !current || (m["legacy"] != true && m["superseded"] != true),
                "Superseded model cannot be enabled for automatic routing"
            );
            tx.execute("INSERT OR REPLACE INTO orchestration_subscription(account,provider,model,transport,confirmed,expires,current_generation) VALUES(?,?,?,?,?,?,?)",params![account,provider,id,transport,now,expires,current])?;
            if extra != json!({}) {
                tx.execute(
                    "INSERT INTO orchestration_capabilities VALUES(?,?,?,?,?)",
                    params![account, provider, id, transport, extra.to_string()],
                )?;
            }
        }
        _ => bail!("Use confirm or revoke"),
    }
    tx.commit()?;
    Ok(
        json!({"account_id":account,"provider":provider,"transport":transport,"model":id,"action":input["action"]}),
    )
}

pub(super) fn apply(c: &Connection, m: &mut Value, cloud: bool) -> Result<()> {
    let transport = if cloud { "cloud" } else { "local" };
    let now = now_ms();
    m["transport"] = json!(transport);
    if cloud && m["context_source"] == "codex:tokenUsage" {
        m["context_window"] = Value::Null;
        m["context_source"] = Value::Null;
    }
    m["can_confirm"] = json!(observed(m, transport));
    let mut sources = json!({});
    for cap in m["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        sources[cap] = m["source"].clone();
    }
    m["capability_sources"] = sources;
    m["effort_source"] = if m["efforts"].as_array().is_some_and(|v| !v.is_empty()) {
        m["source"].clone()
    } else {
        json!("unknown")
    };
    if m["context_source"].is_null() {
        m["context_source"] = json!("unknown");
    }
    m["available"] = json!(false);
    m["auto"] = json!(false);
    m["current"] = Value::Null;
    m["billing_source"] = json!("unknown");
    m["generation_source"] = json!("unknown");
    // Older caches used unsupported model/list fields. Require rediscovery.
    if m["source"].is_null() {
        m["source"] = json!("legacy:unverified");
        m["billing"] = json!("unknown");
        return Ok(());
    }
    if !eligible(m) {
        return Ok(());
    }
    let proof=c.query_row("SELECT confirmed,expires,current_generation FROM orchestration_subscription WHERE account=?1 AND provider=?2 AND model=?3 AND transport=?4 AND confirmed<=?5 AND expires>?5",params![m["account_id"].as_str(),m["provider"].as_str(),m["id"].as_str(),transport,now],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,bool>(2)?))).optional()?;
    if let Some((at, expires, current)) = proof {
        let extension:Option<String>=c.query_row("SELECT body FROM orchestration_capabilities WHERE account=? AND provider=? AND model=? AND transport=?",params![m["account_id"].as_str(),m["provider"].as_str(),m["id"].as_str(),transport],|r|r.get(0)).optional()?;
        if let Some(body) = extension {
            let extra: Value = serde_json::from_str(&body)?;
            m["evidence_ref"] = extra["evidence_ref"].clone();
            if m["provider"] == "claude" && extra["efforts"].is_array() {
                m["efforts"] = extra["efforts"].clone();
                m["effort_source"] = json!("owner");
            }
            for cap in extra["capabilities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if m["capability_sources"][cap].is_null() {
                    m["capabilities"]
                        .as_array_mut()
                        .context("Invalid capability evidence")?
                        .push(json!(cap));
                    m["capability_sources"][cap] = json!("owner");
                }
            }
            if let Some(n) = extra["context_window"].as_u64() {
                if m["context_window"].as_u64().is_none_or(|v| v > n) {
                    m["context_window"] = json!(n);
                    m["context_source"] = json!("owner");
                }
            }
        }
        m["billing"] = json!("subscription");
        m["billing_source"] = json!("owner");
        m["confirmed_at_ms"] = json!(at);
        m["expires_at_ms"] = json!(expires);
        m["available"] = json!(true);
        if current && m["legacy"] != true && m["superseded"] != true {
            m["current"] = json!(true);
            m["generation_source"] = json!("owner");
            m["auto"] = json!(true);
        }
    }
    Ok(())
}
