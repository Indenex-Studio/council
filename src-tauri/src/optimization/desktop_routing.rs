//! Read-only projection of T191/T208 store rows. No policy evaluation,
//! subscription checks, credential folders, session probes or provider calls.
use super::super::{
    bridge::{public_model, MAX_ATTEMPTS, MAX_BATCH_BYTES, MAX_RESOURCES},
    routing::{self, Account, CurrentRun},
    Provider,
};
use super::{alias, Connection, Host, OptimizationSnapshot, Value, MAX_KEY};
use rusqlite::{params, Row};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

// The usage table has no account index. Bound the whole scan as well as the
// projection. Excess history disables quota alone, never a partial balance.
const MAX_HISTORY: usize = 8192;
const MAX_BODY: usize = 8192;

struct Worker {
    project: String,
    thread: String,
    generation: i64,
}

struct Scope {
    provider: Provider,
    workers: Vec<Worker>,
    listed: BTreeMap<String, u64>,
}

#[derive(Default)]
pub(super) struct Routes {
    accounts: BTreeMap<String, Scope>,
    agents: Vec<Value>,
    usage: Vec<Value>,
}

fn key(row: &Row<'_>, index: usize) -> rusqlite::Result<String> {
    row.get_ref(index)?
        .as_str()
        .ok()
        .filter(|s| s.len() <= MAX_KEY && !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or(rusqlite::Error::InvalidQuery)
}

fn body(row: &Row<'_>, index: usize) -> Option<Value> {
    let text = row.get_ref(index).ok()?.as_str().ok()?;
    if text.len() > MAX_BODY {
        return None;
    }
    serde_json::from_str(text).ok()
}

// events::observe writes verified rows for both providers from the very
// session being inspected. Only Codex also has independent model/list IDs.
// A listed ID says nothing about entitlement, capacity or actual execution.
fn listed(db: &Connection, account: &str, id: &str) -> Option<u64> {
    if !public_model(id) || !id.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let m = db
        .query_row(
            "SELECT body FROM orchestration_models WHERE account=?1 AND model=?2",
            params![account, id],
            |row| Ok(body(row, 0)),
        )
        .ok()??;
    if m["account_id"] != account
        || m["provider"] != "codex"
        || m["id"] != id
        || m["source"] != "codex:model/list"
        || m["verified"] != true
        || m["account_available"] != true
    {
        return None;
    }
    m["observed_at_ms"].as_u64()
}

// Called only after the bounded project and thread inventories succeeded.
// Preserve active workers with no current matching run in the agreement set.
pub(super) fn read(db: &Connection, running: &[&str]) -> rusqlite::Result<Routes> {
    let mut query = db.prepare(
        "SELECT p.id, t.id, t.generation, a.id, a.kind, r.body
         FROM threads t JOIN projects p ON p.id=t.project_id
         JOIN accounts a ON a.id=t.account_id AND a.kind=t.backend
         LEFT JOIN orchestration_runs r ON r.id=t.id AND r.project=p.id
           AND t.generation>0 AND r.generation=t.generation
           AND r.account=a.id AND r.provider=a.kind
         WHERE t.kind='worker' AND t.status IN (SELECT value FROM json_each(?1))
         LIMIT ?2",
    )?;
    let mut rows = query.query(params![json!(running).to_string(), MAX_ATTEMPTS + 1])?;
    let mut routes = Routes::default();
    let mut workers = 0;
    while let Some(row) = rows.next()? {
        workers += 1;
        if workers > MAX_ATTEMPTS {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let worker = Worker {
            project: key(row, 0)?,
            thread: key(row, 1)?,
            generation: row.get(2)?,
        };
        let account = key(row, 3)?;
        let kind = key(row, 4)?;
        let provider = match kind.as_str() {
            "codex" => Provider::Codex,
            "claude" => Provider::Claude,
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        let scope = routes
            .accounts
            .entry(account.clone())
            .or_insert_with(|| Scope {
                provider,
                workers: Vec::new(),
                listed: BTreeMap::new(),
            });
        if let Some(run) = body(row, 5).filter(|r| {
            r["project_id"] == worker.project
                && r["thread_id"] == worker.thread
                && r["generation"].as_i64() == Some(worker.generation)
                && r["account_id"] == account
                && r["provider"] == kind
        }) {
            let model = run["confirmed_model"]
                .as_str()
                .filter(|id| public_model(id));
            if let (Provider::Codex, Some(id)) = (provider, model) {
                if let Some(at) = listed(db, &account, id) {
                    scope.listed.insert(id.to_owned(), at);
                }
            }
            routes.agents.push(json!({
                "project_id":worker.project,"thread_id":worker.thread,"generation":worker.generation,
                "account_id":account,"provider":kind,"confirmed_model":model
            }));
        }
        scope.workers.push(worker);
        if routes.accounts.len() > MAX_RESOURCES {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    if !routes.agents.is_empty() {
        routes.usage = usage(db, &routes.accounts).unwrap_or_default();
    }
    Ok(routes)
}

fn usage(db: &Connection, accounts: &BTreeMap<String, Scope>) -> rusqlite::Result<Vec<Value>> {
    let overflow: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestration_usage LIMIT 1 OFFSET ?1)",
        [MAX_HISTORY],
        |r| r.get(0),
    )?;
    if overflow {
        return Ok(Vec::new());
    }
    let mut query = db.prepare(
        "SELECT account, body FROM orchestration_usage
         WHERE account IN (SELECT value FROM json_each(?1)) ORDER BY rowid DESC",
    )?;
    let ids: Vec<_> = accounts.keys().collect();
    let mut rows = query.query([json!(ids).to_string()])?;
    let mut readings = Vec::new();
    while let Some(row) = rows.next()? {
        let account = key(row, 0)?;
        let Some(u) = body(row, 1) else {
            return Ok(Vec::new());
        };
        if u["account_id"] != account
            || (u["remaining_pct"].is_null() && u["reset_at_ms"].is_null())
        {
            continue;
        }
        let Some(scope) = accounts.get(&account) else {
            continue;
        };
        let provider = match scope.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        };
        if u["provider"] != provider
            || !scope.workers.iter().any(|w| {
                u["thread_id"] == w.thread && u["generation"].as_i64() == Some(w.generation)
            })
        {
            continue;
        }
        if readings.len() >= MAX_ATTEMPTS {
            return Ok(Vec::new());
        }
        readings.push(json!({
            "account_id":account,"provider":provider,"thread_id":u["thread_id"],"generation":u["generation"],
            "observed_at_ms":u["observed_at_ms"].as_u64(),"remaining_pct":u["remaining_pct"].as_f64(),
            "reset_at_ms":u["reset_at_ms"].as_u64()
        }));
    }
    Ok(readings)
}

impl Routes {
    pub(super) fn snapshot(
        mut self,
        host: Host<'_>,
        start: u64,
        read_at: u64,
    ) -> Option<OptimizationSnapshot> {
        let inputs: Vec<_> = self
            .accounts
            .iter()
            .map(|(id, scope)| {
                let projects: BTreeSet<_> = scope.workers.iter().map(|w| &w.project).collect();
                // Keep the same alias across refreshes in this project set.
                // Removing a project also retires the old shared alias.
                let number = alias(&json!(["account", scope.provider, id, projects]).to_string());
                let runs: Vec<_> = scope
                    .workers
                    .iter()
                    .map(|w| CurrentRun {
                        project: &w.project,
                        thread: &w.thread,
                        generation: w.generation,
                    })
                    .collect();
                let models: Vec<_> = scope
                    .listed
                    .iter()
                    .filter_map(|(id, &at)| (at > 0 && at <= read_at).then_some(id.as_str()))
                    .collect();
                (id, scope.provider, number, runs, models)
            })
            .collect();
        let accounts: Vec<_> = inputs
            .iter()
            .map(|(id, provider, number, runs, models)| Account {
                id,
                provider: *provider,
                alias: *number,
                runs,
                public_models: models,
            })
            .collect();
        self.usage
            .retain(|u| u["observed_at_ms"].as_u64().is_some_and(|t| t <= read_at));
        let mut projection = json!({"agents":self.agents,"usage":self.usage});
        let mut input = projection.to_string();
        if input.len() > MAX_BATCH_BYTES {
            projection["usage"] = json!([]);
            input = projection.to_string();
        }
        routing::snapshot(host, Some(start), &accounts, Some(&input))
    }
}
