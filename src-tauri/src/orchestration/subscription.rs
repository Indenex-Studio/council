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
                provider == "codex"
                    && m["source"] == "codex:model/list"
                    && m["provider"] == provider
                    && m["id"] == id
                    && m["account_id"] == account
                    && eligible(&m),
                "Missing discovery or conflicting billing evidence"
            );
            let current = input["current_generation"] == true;
            ensure!(
                !current || (m["legacy"] != true && m["superseded"] != true),
                "Superseded model cannot be enabled for automatic routing"
            );
            tx.execute("INSERT OR REPLACE INTO orchestration_subscription(account,provider,model,transport,confirmed,expires,current_generation) VALUES(?,?,?,?,?,?,?)",params![account,provider,id,transport,now,expires,current])?;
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
    m["can_confirm"] = json!(
        m["provider"] == "codex"
            && m["source"] == "codex:model/list"
            && m["id"].as_str().is_some_and(|id| model_id(id).is_ok())
            && eligible(m)
    );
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
