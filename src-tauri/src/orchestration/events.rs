//! Store only runner identity, provider metadata and bounded numeric observations.
use super::*;
use crate::backends::Account;
use crate::store::now_ms;

pub fn begin_spec(
    store: &Store,
    id: &str,
    project: Option<&str>,
    generation: Option<i64>,
    spec: &crate::backends::LaunchSpec,
) -> Result<i64> {
    let g = begin(
        store,
        id,
        project,
        &spec.account,
        generation,
        spec.model.as_deref(),
        spec.effort.as_deref(),
    )?;
    if let Some(reason) = &spec.route_reason {
        store.conn().execute("UPDATE orchestration_runs SET body=json_set(body,'$.reason',?) WHERE id=? AND generation=?",params![reason,id,g])?;
    }
    // A device checked to be signed in as this account reports the account's own balance.
    if spec.remote.as_ref().is_some_and(|r| r.verified) {
        store.conn().execute("UPDATE orchestration_runs SET body=json_set(body,'$.device_verified',json('true')) WHERE id=? AND generation=?",params![id,g])?;
    }
    Ok(g)
}

pub fn begin(
    store: &Store,
    id: &str,
    project: Option<&str>,
    account: &Account,
    generation: Option<i64>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<i64> {
    begin_in(&store.conn(), id, project, account, generation, model, effort)
}

pub(crate) fn begin_in(
    c: &rusqlite::Connection,
    id: &str,
    project: Option<&str>,
    account: &Account,
    generation: Option<i64>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<i64> {
    let g = if let Some(g) = generation {
        ensure!(
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=? AND generation=? AND account_id=?)",
                params![id, g, account.id],
                |r| r.get::<_, bool>(0)
            )?,
            "Stale launch"
        );
        g
    } else {
        c.query_row(
            "SELECT COALESCE(MAX(generation),0)+1 FROM orchestration_runs WHERE id=?",
            [id],
            |r| r.get(0),
        )?
    };
    let mut body = json!({"thread_id":id,"project_id":project,"provider":account.kind.as_str(),"account_id":account.id,"generation":g,"requested_model":model,"confirmed_model":null,"effort":effort,"speed":"standard","reason":if model.is_some(){"Explicit request"}else{"CLI default"}});
    // This row replaces the previous run's. Remember a change of provider, model
    // or effort so the thread's outcome is never credited to the last one alone.
    let previous: Option<String> = c
        .query_row("SELECT body FROM orchestration_runs WHERE id=?", [id], |r| r.get(0))
        .optional()?;
    if let Some(previous) = previous {
        let p: Value = serde_json::from_str(&previous).unwrap_or_default();
        if p["mixed"] == true
            || ["provider", "requested_model", "effort"]
                .iter()
                .any(|k| p[*k] != body[*k])
        {
            body["mixed"] = json!(true);
        }
    }
    c.execute(
        "INSERT OR REPLACE INTO orchestration_runs VALUES(?,?,?,?,?,?)",
        params![
            id,
            g,
            project,
            account.id,
            account.kind.as_str(),
            body.to_string()
        ],
    )?;
    Ok(g)
}

/// A provider session retains its original request across monitor generations.
/// Missing history is possible for pre-routing tasks. A mismatched run is not
/// evidence of a legacy task.
pub(crate) fn cloud_request(
    store: &Store,
    thread: &crate::store::Thread,
) -> Result<Option<String>> {
    let c = store.conn();
    let previous: Option<(String, bool)> = c
        .query_row(
            "SELECT body, generation=?2 AND project=?3 AND account=?4 AND provider='codex'
                 AND json_extract(body,'$.generation')=?2 AND json_extract(body,'$.thread_id')=?1
                 AND json_extract(body,'$.project_id')=?3 AND json_extract(body,'$.account_id')=?4
                 AND json_extract(body,'$.provider')='codex'
             FROM orchestration_runs WHERE id=?1",
            params![thread.id, thread.generation, thread.project_id, thread.account_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((raw, matches)) = previous else {
        let managed = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM orchestration_managed WHERE id=?)",
            [&thread.id], |r| r.get::<_, bool>(0),
        )?;
        ensure!(!managed, "Missing Codex cloud run evidence");
        return Ok(thread.model.clone());
    };
    ensure!(matches, "Codex cloud run identity changed");
    let body: Value = serde_json::from_str(&raw)?;
    let model = match body.get("requested_model") {
        Some(Value::Null) => None,
        Some(Value::String(m)) if !m.trim().is_empty() => Some(m.clone()),
        _ => bail!("Invalid Codex cloud model evidence"),
    };
    Ok(model)
}

/// Resume has no model override. Never fill in an unchecked model after routing.
pub fn cloud_model(
    store: &Store,
    thread: &crate::store::Thread,
    choice: Choice,
) -> Result<Option<String>> {
    ensure!(
        choice.effort.is_none(),
        "Cloud launches do not support effort overrides"
    );
    if thread.session_id.is_none() {
        return Ok(choice.model);
    }
    let original = cloud_request(store, thread)?;
    // A later, unscoped CLI default cannot override a provider-default
    // session, including after its first monitored follow-up.
    ensure!(
        choice.model == original || (!choice.scoped_model && original.is_none()),
        "Cannot change a cloud task's model on resume"
    );
    Ok(original)
}

fn row(account: &str, provider: &str, id: &str) -> Value {
    json!({"source":if provider=="claude" {"claude:init"} else {"codex:thread"},"observed_at_ms":now_ms(),"account_id":account,"provider":provider,"id":id,"verified":true,"account_available":true,"billing":"unknown","auto":false,"available":false,"efforts":[],"speeds":["standard"],"context_window":null,"capabilities":[]})
}

pub fn catalog(store: &Store, account: &str, result: &Value) -> Result<()> {
    let entries = result["data"].as_array().context("No model list")?;
    let mut c = store.conn();
    let tx = c.transaction()?;
    // A refresh re-lists IDs and efforts, but cannot enlarge or erase a
    // measured context limit for the same account and retained model.
    let mut contexts = std::collections::HashMap::new();
    {
        let mut q=tx.prepare("SELECT model,json_extract(body,'$.context_window') FROM orchestration_models WHERE account=? AND json_extract(body,'$.context_source')='codex:tokenUsage'")?;
        for r in q.query_map([account], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?))
        })? {
            let (model, size) = r?;
            contexts.insert(model, size);
        }
    }
    // Only replace the cache after receiving a complete list.
    if result["nextCursor"].is_null() {
        tx.execute(
            "DELETE FROM orchestration_models WHERE account=?",
            [account],
        )?;
    }
    for entry in entries {
        let Some(id) = entry["model"].as_str().filter(|m| model_id(m).is_ok()) else {
            continue;
        };
        let mut v = row(account, "codex", id);
        v["source"] = json!("codex:model/list");
        if let Some(size) = contexts.get(id) {
            v["context_window"] = json!(size);
            v["context_source"] = json!("codex:tokenUsage");
        }
        v["superseded"] = json!(!entry["upgrade"].is_null());
        v["account_available"] = json!(entry["hidden"] != true && entry["available"] != false);
        // Visibility alone (including successful init) is not a billing attestation.
        if entry["billing"]
            .as_str()
            .is_some_and(|b| !matches!(b, "unknown" | "subscription"))
        {
            v["billing"] = entry["billing"].clone();
        }
        for (src, dst) in [
            ("paid", "paid"),
            ("requiresCredits", "requires_credits"),
            ("extraUsage", "extra_usage"),
            ("requiresExtraUsage", "requires_extra_usage"),
            ("subscriptionIncluded", "subscription_included"),
            ("legacy", "legacy"),
            ("fable", "fable"),
        ] {
            if let Some(flag) = entry.get(src) {
                v[dst] = flag.clone();
            }
        }
        v["efforts"] = json!(entry["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["reasoningEffort"].as_str())
            .collect::<Vec<_>>());
        // model/list does not attest billing, context size or task specialties.
        v["capabilities"] = json!(entry["inputModalities"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| match v.as_str() {
                Some("image") => Some("vision"),
                Some("text") => Some("text"),
                _ => None,
            })
            .collect::<Vec<_>>());
        if v["account_available"] != true
            || v["billing"] != "unknown"
            || v["subscription_included"] == false
            || [
                "paid",
                "requires_credits",
                "extra_usage",
                "requires_extra_usage",
                "fable",
            ]
            .iter()
            .any(|k| v[*k] == true)
        {
            tx.execute(
                "DELETE FROM orchestration_subscription WHERE account=? AND model=?",
                params![account, id],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO orchestration_models VALUES(?,?,?)",
            params![account, id, v.to_string()],
        )?;
    }
    if result["nextCursor"].is_null() {
        tx.execute("DELETE FROM orchestration_subscription WHERE account=?1 AND model NOT IN (SELECT model FROM orchestration_models WHERE account=?1)",[account])?;
    }
    tx.commit()?;
    Ok(())
}

fn usage(v: &Value) -> Option<Value> {
    let mut u = json!({"observed_at_ms":now_ms(),"remaining_pct":null,"weekly_remaining_pct":null,"reset_at_ms":null,"weekly_reset_at_ms":null,"input_tokens":null,"output_tokens":null});
    let mut window = |weekly: bool, used: Option<f64>, reset: Option<i64>| {
        let (pct, at) = if weekly {
            ("weekly_remaining_pct", "weekly_reset_at_ms")
        } else {
            ("remaining_pct", "reset_at_ms")
        };
        u[pct] = json!(used
            .filter(|x| (0.0..=100.0).contains(x))
            .map(|n| 100.0 - n));
        u[at] = json!(reset.and_then(|n| n.checked_mul(1000)));
    };
    match (v["type"].as_str(), v["method"].as_str()) {
        (Some("rate_limit_event"), _) => {
            let i = &v["rate_limit_info"];
            for (name, weekly) in [("five_hour", false), ("seven_day", true)] {
                let w = &i["unifiedWindows"][name];
                if w.is_object() {
                    window(
                        weekly,
                        w["utilization"].as_f64().map(|n| n * 100.0),
                        w["resetsAt"].as_i64().or_else(|| {
                            (i["rateLimitType"] == name)
                                .then(|| i["resetsAt"].as_i64())
                                .flatten()
                        }),
                    )
                } else if i["rateLimitType"] == name {
                    window(weekly, None, i["resetsAt"].as_i64())
                }
            }
        }
        (_, Some("account/rateLimits/updated")) => {
            for name in ["primary", "secondary"] {
                let w = &v["params"]["rateLimits"][name];
                if !w.is_object() {
                    continue;
                }
                let weekly = match w["windowDurationMins"].as_i64() {
                    Some(10080) => true,
                    Some(300) => false,
                    _ => continue,
                };
                window(weekly, w["usedPercent"].as_f64(), w["resetsAt"].as_i64());
            }
        }
        (_, Some("thread/tokenUsage/updated")) => {
            let t = &v["params"]["tokenUsage"]["total"];
            u["input_tokens"] = json!(t["inputTokens"].as_u64());
            u["output_tokens"] = json!(t["outputTokens"].as_u64());
            u["basis"] = json!("session_total");
        }
        (Some("result" | "turn.completed"), _) => {
            u["input_tokens"] = json!(v["usage"]["input_tokens"].as_u64());
            u["output_tokens"] = json!(v["usage"]["output_tokens"].as_u64());
            u["basis"] = json!("turn");
            if u["input_tokens"].is_null() && u["output_tokens"].is_null() {
                return None;
            }
        }
        _ => return None,
    }
    Some(u)
}

pub fn observe(store: &Store, id: &str, g: i64, v: &Value) -> Result<()> {
    let model = match (v["type"].as_str(), v["method"].as_str()) {
        (Some("system"), _) if v["subtype"] == "init" => v["model"].as_str(),
        (Some("thread.started"), _) => v["model"].as_str(),
        (_, Some("thread/started")) => v["params"]["thread"]["model"].as_str(),
        (_, None) if v["result"]["thread"]["id"].is_string() => v["result"]["model"]
            .as_str()
            .or(v["result"]["thread"]["model"].as_str()),
        _ => None,
    };
    let sample = usage(v);
    if model.is_none() && sample.is_none() && !v["modelUsage"].is_object() {
        return Ok(());
    }
    let c = store.conn();
    let run:Option<(String,String,String)>=c.query_row("SELECT account,provider,body FROM orchestration_runs WHERE id=?1 AND generation=?2 AND NOT EXISTS (SELECT 1 FROM threads WHERE id=?1 AND generation<>?2)",params![id,g],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let Some((account, provider, body)) = run else {
        return Ok(());
    };
    let mut body: Value = serde_json::from_str(&body)?;
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        ensure!(
            (provider == "claude") == (v["type"] == "system" && v["subtype"] == "init"),
            "Unexpected model evidence provider"
        );
        body["confirmed_model"] = json!(m);
        if provider == "codex" {
            body["provider_thread_id"] = v["result"]["thread"]["id"]
                .as_str()
                .or(v["params"]["thread"]["id"].as_str())
                .map_or(Value::Null, |s| json!(s));
        }
        let mismatch = body["requested_model"]
            .as_str()
            .is_some_and(|wanted| wanted != m);
        // The `[1m]` suffix asks for a context size. The CLI may report the same exact ID
        // with or without it, which is not another model, here or in the recorded reason.
        let without_context = |id: &'_ str| context_base(BackendKind::Claude, id).unwrap_or(id).to_owned();
        let same_id = provider == "claude"
            && body["requested_model"]
                .as_str()
                .is_some_and(|wanted| without_context(wanted) == without_context(m));
        // Legacy Claude aliases resolve to a full ID. Never treat another
        // family (or a different exact ID) as a successful pin.
        let alias = body["requested_model"].as_str().unwrap_or_default();
        let family = alias.trim_end_matches("[1m]");
        let resolved_alias = provider == "claude"
            && matches!(family, "opus" | "sonnet" | "haiku")
            && m.split('-').any(|part| part == family);
        // An equivalent ID is still another selection. Accept it only if this account's policy
        // would let it be chosen directly: the launch checked the requested ID, not this one.
        let refused = if mismatch && (same_id || resolved_alias) {
            guard_reported(
                &c,
                &account,
                BackendKind::parse(&provider)?,
                body["project_id"].as_str(),
                id,
                m,
            )
            .err()
        } else {
            None
        };
        if mismatch && (!same_id || refused.is_some()) {
            body["reason"] = json!("Provider returned a different ID")
        }
        if let Some(e) = v["result"]["reasoningEffort"].as_str() {
            body["confirmed_effort"] = json!(e);
        }
        c.execute(
            "UPDATE orchestration_runs SET body=? WHERE id=? AND generation=?",
            params![body.to_string(), id, g],
        )?;
        if model_id(m).is_ok() {
            c.execute(
                "INSERT OR IGNORE INTO orchestration_models VALUES(?,?,?)",
                params![account, m, row(&account, &provider, m).to_string()],
            )?;
        }
        if body["effort"].is_string()
            && body["confirmed_effort"].is_string()
            && body["effort"] != body["confirmed_effort"]
        {
            bail!("{provider} reported a different effort than requested")
        }
        if let Some(e) = refused {
            bail!("{provider} reported {m}, which this account's policy does not allow: {e}")
        }
        if mismatch && !resolved_alias && !same_id {
            bail!("{provider} reported a different model than requested")
        }
    }
    // Only attach a context size to a confirmed run of the exact model.
    if let Some(id) = body["confirmed_model"].as_str() {
        let observed = match provider.as_str() {
            "claude" if v["type"] == "result" => Some((
                "claude:modelUsage",
                v["modelUsage"][id]["contextWindow"].as_u64(),
            )),
            "codex"
                if v["method"] == "thread/tokenUsage/updated"
                    && body["provider_thread_id"].is_string()
                    && body["provider_thread_id"] == v["params"]["threadId"] =>
            {
                Some((
                    "codex:tokenUsage",
                    v["params"]["tokenUsage"]["modelContextWindow"].as_u64(),
                ))
            }
            _ => None,
        };
        if let Some((source, Some(n))) =
            observed.filter(|(_, n)| n.is_some_and(|v| v > 0 && v <= 9007199254740991))
        {
            c.execute("UPDATE orchestration_models SET body=json_set(body,'$.context_window',?1,'$.context_source',?2) WHERE account=?3 AND model=?4 AND json_extract(body,'$.provider')=?5",params![n,source,account,id,provider])?;
        }
    }
    // A worker on another device runs that device's own CLI login (devices.rs). Unless
    // devices::check_account confirmed it is this account, its balance says nothing about it.
    let verified = body["device_verified"] == true;
    if let Some(mut u) = sample.filter(|_| verified || !on_device(&c, id)) {
        if verified {
            u["device_verified"] = json!(true);
        }
        u["provider"] = json!(provider);
        u["account_id"] = json!(account);
        u["thread_id"] = json!(id);
        u["generation"] = json!(g);
        insert_usage(&c, &account, &u)?;
    }
    Ok(())
}

/// The thread runs on another computer (Settings → Devices). Seats and unknown ids don't.
pub(crate) fn on_device(c: &rusqlite::Connection, id: &str) -> bool {
    c.query_row("SELECT worktree_path FROM threads WHERE id=?1", [id], |r| r.get::<_, Option<String>>(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
        .is_some_and(|w| crate::devices::split(&w).is_some())
}

/// Forget balances that device workers recorded without a verified sign-in: they described the
/// device's own login, not the account (an exhausted one blocked launches for days).
pub(crate) fn forget_device_usage(c: &rusqlite::Connection) -> Result<usize> {
    Ok(c.execute(
        "DELETE FROM orchestration_usage WHERE IFNULL(json_extract(body,'$.device_verified'),0)=0
            AND json_extract(body,'$.thread_id') IN (SELECT id FROM threads WHERE worktree_path LIKE '@%:%')",
        [],
    )?)
}

pub fn limits(store: &Store, account: &str, r: &Value) -> Result<()> {
    if !r.is_object() {
        return Ok(());
    }
    if let Some(mut u) =
        usage(&json!({"method":"account/rateLimits/updated","params":{"rateLimits":r}}))
    {
        u["account_id"] = json!(account);
        u["provider"] = json!("codex");
        insert_usage(&store.conn(), account, &u)?;
    }
    Ok(())
}

fn insert_usage(c: &rusqlite::Connection, account: &str, u: &Value) -> Result<()> {
    c.execute(
        "INSERT INTO orchestration_usage VALUES(?,?)",
        params![account, u.to_string()],
    )?;
    c.execute("DELETE FROM orchestration_usage WHERE account=?1 AND rowid NOT IN (SELECT rowid FROM orchestration_usage WHERE account=?1 ORDER BY rowid DESC LIMIT 128)
        AND rowid NOT IN (SELECT max(rowid) FROM orchestration_usage WHERE account=?1 AND json_extract(body,'$.remaining_pct') IS NOT NULL GROUP BY json_extract(body,'$.provider'))
        AND rowid NOT IN (SELECT max(rowid) FROM orchestration_usage WHERE account=?1 AND json_extract(body,'$.weekly_remaining_pct') IS NOT NULL GROUP BY json_extract(body,'$.provider'))",[account])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_changed_model_or_effort_marks_the_run_mixed_for_good() {
        let st = Store::in_memory().unwrap();
        let a = st.add_account(BackendKind::Codex, "fake", None).unwrap();
        let mixed = |model: &str, effort: &str| {
            begin(&st, "w", None, &a, None, Some(model), Some(effort)).unwrap();
            st.conn().query_row("SELECT json_extract(body,'$.mixed') FROM orchestration_runs WHERE id='w'",
                [], |r| r.get::<_, Option<bool>>(0)).unwrap() == Some(true)
        };
        assert!(!mixed("m", "high"));
        assert!(!mixed("m", "high"), "a resume on the same route stays attributable");
        assert!(mixed("m", "medium"));
        assert!(mixed("m", "medium"), "once mixed, always mixed");
        st.conn().execute("DELETE FROM orchestration_runs", []).unwrap();
        assert!(!mixed("m", "high"));
        assert!(mixed("n", "high"));
    }

    #[test]
    fn fake_transport_keeps_confirmation_separate_and_rejects_old_events() {
        let st = Store::in_memory().unwrap();
        let a = st.add_account(BackendKind::Codex, "fake", None).unwrap();
        let chat = st.create_chat("ask", "test").unwrap();
        let seat = st
            .add_seat(&chat.id, &a.id, "codex", "fake", "ask")
            .unwrap();
        let start = || begin(&st, &seat.id, None, &a, None, Some("fake"), Some("high")).unwrap();
        let old = start();
        let g = start();
        let reply = json!({"result":{"model":"fake","thread":{"id":"session"}}});
        observe(&st, &seat.id, old, &reply).unwrap();
        let snapshot = || get(&st, &json!({"scope":"global"})).unwrap();
        assert!(snapshot()["agents"][0]["confirmed_model"].is_null());
        observe(&st, &seat.id, g, &reply).unwrap();
        assert_eq!(snapshot()["agents"][0]["confirmed_model"], "fake");
        assert!(observe(
            &st,
            &seat.id,
            g,
            &json!({"result":{"model":"other","thread":{"id":"session"}}})
        )
        .is_err());
        assert_eq!(snapshot()["agents"][0]["requested_model"], "fake");
        catalog(&st,&a.id,&json!({"data":[{"model":"fake","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]})).unwrap();
        assert_eq!(snapshot()["models"][0]["efforts"], json!(["high"]));
        observe(
            &st,
            &seat.id,
            g,
            &json!({"type":"turn.completed","usage":{"input_tokens":55}}),
        )
        .unwrap();
        let u = &snapshot()["usage"][0];
        assert_eq!(u["account_id"], a.id);
        assert_eq!(u["input_tokens"], 55);
        assert!(u["output_tokens"].is_null() && u["remaining_pct"].is_null());
    }
    #[test]
    fn claude_alias_and_exact_pin_are_distinct() {
        let st = Store::in_memory().unwrap();
        let a = st.add_account(BackendKind::Claude, "fake", None).unwrap();
        let init = json!({"type":"system","subtype":"init","model":"claude-sonnet-fixture"});
        let g = begin(&st, "seat", None, &a, None, Some("sonnet"), None).unwrap();
        observe(&st, "seat", g, &init).unwrap();
        let g = begin(
            &st,
            "seat",
            None,
            &a,
            None,
            Some("claude-sonnet-exact"),
            None,
        )
        .unwrap();
        assert!(observe(&st, "seat", g, &init).is_err());
    }

    #[test]
    fn actual_weekly_windows_are_not_short_windows() {
        for line in [
            include_str!("../../../docs/samples/codex-appserver.jsonl")
                .lines()
                .find(|l| l.contains("account/rateLimits/updated"))
                .unwrap(),
            include_str!("../../../docs/samples/claude-chat.jsonl")
                .lines()
                .find(|l| l.contains("rate_limit_event"))
                .unwrap(),
        ] {
            let u = usage(&serde_json::from_str(line).unwrap()).unwrap();
            assert!(u["weekly_remaining_pct"].is_number());
            assert!(u["weekly_reset_at_ms"].as_i64().unwrap() > 1_000_000_000_000);
        }
    }
}
