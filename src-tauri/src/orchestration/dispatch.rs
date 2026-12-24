use super::*;
pub fn facts(store: &Store, id: &str) -> Result<Value> {
    let body: Option<String> = store
        .conn()
        .query_row(
            "SELECT body FROM orchestration_tasks WHERE id=?",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(serde_json::from_str(body.as_deref().unwrap_or("{}"))?)
}

use crate::{projects::status::RUNNING, state::AppState, store::Thread};

pub fn validate_task(
    store: &Store,
    project: &str,
    profile: &str,
    _cloud: bool,
    v: &Value,
) -> Result<()> {
    for k in v.as_object().context("Expected task metadata")?.keys() {
        ensure!(
            matches!(
                k.as_str(),
                "dependencies"
                    | "files"
                    | "acceptance"
                    | "priority"
                    | "task_kind"
                    | "risk"
                    | "complexity"
                    | "review_of"
                    | "context_tokens"
                    | "blocking"
                    | "max_retries"
            ),
            "Unsupported task field {k}"
        );
    }
    if v == &json!({}) {
        return Ok(());
    }
    if profile != "read_only" && v["files"].as_array().is_some_and(Vec::is_empty) {
        bail!("Writable workers need a nonempty file scope or an omitted files field")
    }
    if let Some(deps) = v.get("dependencies") {
        for d in deps.as_array().context("Expected dependency IDs")? {
            let dep = store.thread(d.as_str().context("Expected thread ID")?)?;
            ensure!(
                dep.project_id == project && dep.kind == "worker",
                "Expected a worker in this project"
            );
        }
    }
    if let Some(target) = v.get("review_of") {
        let target = store.thread(target.as_str().context("Expected review target")?)?;
        ensure!(
            target.project_id == project && target.kind == "worker",
            "Invalid review target"
        );
    }
    if v.get("review_of").is_some()
        || matches!(
            v["task_kind"].as_str(),
            Some("review" | "code_review" | "design_review")
        )
    {
        // Codex cloud reviews are read-only by what Council does with them (projects::cloud).
        ensure!(profile == "read_only", "Review needs a read-only worker");
    }
    let mut probe = v.clone();
    probe["id"] = json!("candidate");
    let plan = planner::plan(&json!({"tasks":[probe]}));
    ensure!(
        plan["blocked"][0]["reason"] != "invalid_input",
        "{}",
        plan["reason"]
    );
    Ok(())
}

#[cfg(test)]
pub fn attach(store: &Store, t: &Thread, task: &Value) -> Result<()> {
    if task != &json!({}) {
        store.conn().execute(
            "INSERT INTO orchestration_tasks(id,body) VALUES(?,?)",
            params![t.id, task.to_string()],
        )?;
    }
    Ok(())
}

pub fn review_mode(store: &Store, t: &Thread) -> Result<String> {
    let mut mode = "prefer".to_owned();
    for p in routing::layers(store, &t.backend, Some(&t.project_id), Some(&t.id), None)? {
        if let Some(m) = p["cross_provider_review"].as_str() {
            mode = m.into();
            if m == "require" {
                break;
            }
        }
    }
    Ok(mode)
}

/// What a peer's saved state says about the slot and files it may be using.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reservation {
    /// Council runs or watches this turn.
    Confirmed,
    /// It may still be working, but Council can't see the turn. It keeps its reservation.
    Uncertain,
    /// A web session that marked its latest turn finished (see [`turn_ended`]).
    Finished,
    /// No turn of its own.
    Free,
}

impl Reservation {
    fn holds(self) -> bool {
        matches!(self, Self::Confirmed | Self::Uncertain)
    }
}

/// Something recorded about a web session. At the same time they sort in this order, so a message
/// is never taken to be answered by a push or marker of that same moment.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    /// A message was sent, or its send was cut off, and nothing says whether it arrived.
    Unresolved,
    Message,
    /// The last delivery reached the session. A retry keeps its first receipt's time.
    Delivered,
    /// The first branch read that found this head.
    Seen(String),
    /// That head's commit carries the session's finish trailer.
    Marked(String),
}

/// Whether the records prove that a web session launched at `started` ended its latest turn.
///
/// Only its own finish trailer proves an end. Silence, a push, a quiet branch, a verdict and an
/// escalation don't. The trailer names the session, not the turn, and a push is known only from
/// when Council first read it. So a marked head ends a turn only if it is the newest head and was
/// first seen after that turn's message. If the turn before hadn't ended when the message went
/// out, the head may still belong to that one, and nothing later can tell them apart. Nor can a
/// marked head show that an unresolved message arrived: the session may have yet to act on it.
fn turn_ended(started: i64, mut events: Vec<(i64, Event)>) -> bool {
    events.sort();
    // When the open turn began. A head must be seen after it.
    let mut open = Some(started);
    let mut newest: Option<(i64, String)> = None;
    for (at, event) in events {
        match event {
            Event::Unresolved => return false,
            Event::Message if open.is_some() => return false,
            Event::Message => open = Some(at),
            Event::Delivered => open = Some(at),
            Event::Seen(sha) => {
                // Two heads first read at one moment: which is newer is unknown.
                if newest.as_ref().is_some_and(|(t, _)| *t == at) {
                    return false;
                }
                // A push after the finish: it works again, unasked.
                open = open.or(Some(at - 1));
                newest = Some((at, sha));
            }
            Event::Marked(sha) => {
                if open.is_some_and(|began| newest.as_ref().is_some_and(|(t, n)| *n == sha && *t > began)) {
                    open = None;
                }
            }
        }
    }
    open.is_none()
}

// A Claude web session stays "cloud_pending" from launch until it is marked
// done, so its status alone can't say whether it still works. Autopilot also
// counts quiet and silent sessions as over, which is right for asking for a
// review but proves no end, so here it can only keep a session reserved.
fn web_session(store: &Store, t: &Thread) -> Result<Reservation> {
    let Some(started) = t.started_at else { return Ok(Reservation::Uncertain) };
    if crate::projects::autopilot::web_session_active(store, t)? {
        return Ok(Reservation::Uncertain);
    }
    // The launch prompt is saved before the launch, so only later messages count. A failed one
    // never arrived. Only "sent" confirms delivery: "sending" may be in flight, cut off or
    // unconfirmed, and a message without a status has no receipt.
    let events = store.conn().prepare(
        "SELECT created_at,action,sha FROM autopilot_actions
            WHERE thread_id=?1 AND completed=1 AND action IN ('seen','marked','messaged')
         UNION ALL SELECT created_at,CASE status WHEN 'sent' THEN 'message' ELSE 'unresolved' END,'' FROM thread_items
            WHERE thread_id=?1 AND kind='user' AND coalesce(status,'')<>'failed' AND created_at>?2",
    )?.query_map(params![t.id, started], |r| {
        let sha = r.get(2)?;
        Ok((r.get(0)?, match r.get::<_, String>(1)?.as_str() {
            "seen" => Event::Seen(sha),
            "marked" => Event::Marked(sha),
            "messaged" => Event::Delivered,
            "message" => Event::Message,
            _ => Event::Unresolved,
        }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(if turn_ended(started, events) { Reservation::Finished } else { Reservation::Uncertain })
}

// A detached observer still uses "working" for silence warnings. Keep
// counting actual launches, including live turns with a dropped stream.
// An unconfirmed remote turn may still be writing, so it blocks new work.
// An existing session already holds its branch. If recovery alone blocked
// its follow-up too, interrupted peers would wait on each other forever.
fn reservation(store: &Store, peer: &Thread, candidate: &Thread) -> Result<Reservation> {
    if peer.codex_history_only() { return Ok(Reservation::Free); }
    if candidate.session_id.is_none() && peer.codex_recovery_held() {
        return Ok(Reservation::Uncertain);
    }
    let monitor = peer.cloud_monitor.as_ref().filter(|_| peer.cloud && peer.backend == "codex");
    if peer.status == "working" && monitor.is_some_and(|m| m.passive) {
        return Ok(Reservation::Free);
    }
    if peer.status == "cloud_pending" {
        return web_session(store, peer);
    }
    Ok(if !RUNNING.contains(&peer.status.as_str()) {
        Reservation::Free
    } else if monitor.is_some_and(|m| m.disconnected || m.recovery.is_some()) {
        Reservation::Uncertain
    } else {
        Reservation::Confirmed
    })
}

/// Where the project's slots went, for [`snapshot`]. Counts and thread numbers only: it reaches
/// notes and errors, so no titles, paths, accounts or session links.
#[derive(Default)]
struct Capacity {
    /// The project's limit, before a full computer pauses local work.
    max_parallel: u64,
    /// Local turns in every project, against `max_workers`. None for a cloud candidate.
    local: Option<(usize, usize)>,
    /// The candidate's provider and its limit, when the project limits providers.
    provider: String,
    provider_cap: Option<u64>,
    peers: Vec<Peer>,
}

struct Peer {
    id: String,
    number: i64,
    provider: String,
    state: Reservation,
}

/// Thread numbers listed in a diagnosis. The counts are always complete.
const LISTED: usize = 10;

impl Capacity {
    /// Reservations of every provider, or of one.
    fn summary(&self, provider: Option<&str>) -> Value {
        let numbers = |state| {
            let mut n: Vec<_> = self.peers.iter()
                .filter(|p| p.state == state && provider.is_none_or(|v| v == p.provider))
                .map(|p| p.number).collect();
            n.sort_unstable();
            n
        };
        let mut uncertain = numbers(Reservation::Uncertain);
        let mut v = json!({
            "max_parallel": self.max_parallel,
            "confirmed": numbers(Reservation::Confirmed).len(),
            "uncertain": uncertain.len(),
            "released_finished": numbers(Reservation::Finished).len(),
        });
        uncertain.truncate(LISTED);
        v["uncertain_workers"] = json!(uncertain);
        if let Some((running, max)) = self.local {
            v["local_running"] = json!(running);
            v["max_workers"] = json!(max);
        }
        if let Some(cap) = self.provider_cap {
            v["provider"] = json!(self.provider);
            v["provider_cap"] = json!(cap);
        }
        v
    }

    /// Say which limit this block met and what would clear it. The reason code stays as it is:
    /// the queue and handoffs match on it. A provider's limit counts only that provider's work.
    fn explain(&self, block: &mut Value) {
        let reason = block["reason"].as_str().unwrap_or_default().to_owned();
        let mut v = self.summary((reason == "provider_limit").then_some(self.provider.as_str()));
        let uncertain = v["uncertain"].as_u64().unwrap_or(0);
        let held = v["confirmed"].as_u64().unwrap_or(0) + uncertain;
        let limit = match reason.as_str() {
            "parallel_limit" if self.max_parallel == 0 => "paused",
            "parallel_limit" if held >= self.max_parallel => "project_cap",
            "parallel_limit" => "local_workers",
            "provider_limit" if self.provider_cap == Some(0) => "provider_paused",
            "provider_limit" => "provider_cap",
            "file_conflict" => "files",
            _ => return,
        };
        let owner = self.peers.iter().find(|p| limit == "files" && block["owner"] == p.id);
        let unsure = owner.map_or(uncertain > 0, |p| p.state == Reservation::Uncertain);
        let action = match limit {
            "paused" => "max_parallel is 0, which pauses new work. Raise it to start work.",
            "provider_paused" => "provider_caps gives this provider no slots, so waiting won't start it. Raise its cap, or use a provider that has slots.",
            "local_workers" => "Every local worker slot on this computer is in use. Wait for one to finish.",
            _ if unsure => "Council can't see whether the uncertain workers finished. Check their own sessions and mark the finished ones done. The rest keep their reservations.",
            _ => "Wait for a running worker to finish.",
        };
        v["limit"] = json!(limit);
        v["action"] = json!(action);
        if let Some(p) = owner {
            v["owner_number"] = json!(p.number);
            v["owner_state"] = json!(if p.state == Reservation::Uncertain { "uncertain" } else { "confirmed" });
        }
        block["capacity"] = v;
    }
}

/// Use Council's persisted thread state as the authority. Only the candidate
/// competes in this snapshot; the queue re-evaluates after each reservation.
pub(crate) fn planner_input(st: &AppState, t: &Thread) -> Result<Option<Value>> {
    Ok(planner_state(st, t)?.map(|(config, _)| config))
}

fn planner_state(st: &AppState, t: &Thread) -> Result<Option<(Value, Capacity)>> {
    if t.kind != "worker" {
        return Ok(None);
    }
    let store = &st.store;
    let task = facts(store, &t.id)?;
    let mut config = json!({});
    for p in routing::layers(store, &t.backend, Some(&t.project_id), Some(&t.id), None)? {
        for k in ["profile", "max_parallel", "max_retries", "provider_caps"] {
            if !p[k].is_null() {
                config[k] = p[k].clone()
            }
        }
    }
    let all = store.threads(None)?;
    if config == json!({}) && task == json!({}) {
        // A legacy writer still competes with an active planned reservation.
        // Registration repeats this check under the worker lock in either order.
        let mut reserved = false;
        if t.profile != "read_only" {
            for peer in all.iter().filter(|r| {
                r.id != t.id
                    && r.project_id == t.project_id
                    && r.kind == "worker"
            }) {
                if !reservation(store, peer, t)?.holds() {
                    continue;
                }
                // A stopped monitor cannot certify that a remote writer
                // released its files, even on a pre-planner project.
                let held = t.session_id.is_none() && peer.codex_recovery_held();
                if held || store.conn().query_row(
                    "SELECT EXISTS(SELECT 1 FROM orchestration_tasks WHERE id=?)",
                    [&peer.id],
                    |r| r.get::<_, bool>(0),
                )? {
                    reserved = true;
                    break;
                }
            }
        }
        if !reserved {
            return Ok(None);
        }
    }
    let mut tasks = vec![];
    let mut other_local = 0usize;
    let mut capacity = Capacity::default();
    let mut dependencies = std::collections::HashSet::new();
    for dep in task["dependencies"].as_array().into_iter().flatten() {
        dependencies.insert(dep.as_str().context("Invalid dependency")?.to_string());
    }
    // Include transitive dependencies. Never trust status, provider or attempts from MCP.
    loop {
        let n = dependencies.len();
        for dep in &all {
            if dep.project_id == t.project_id && dependencies.contains(&dep.id) {
                for child in facts(store, &dep.id)?["dependencies"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    dependencies.insert(child.as_str().context("Invalid dependency")?.to_string());
                }
            }
        }
        if dependencies.len() == n {
            break;
        }
    }
    for peer in all.iter().filter(|r| r.kind == "worker" && r.id != t.id) {
        let state = reservation(store, peer, t)?;
        let active = state.holds();
        if active && !peer.cloud {
            other_local += 1
        }
        if peer.project_id == t.project_id && state != Reservation::Free {
            capacity.peers.push(Peer { id: peer.id.clone(), number: peer.number, provider: peer.backend.clone(), state });
        }
        if peer.project_id != t.project_id || (!active && !dependencies.contains(&peer.id)) {
            continue;
        }
        let mut row = facts(store, &peer.id)?;
        row["id"] = json!(peer.id);
        row["provider"] = json!(peer.backend);
        row["status"] = json!(if active {
            "active"
        } else if peer.status == "done" && crate::optimization::completion::satisfied(store, peer)? {
            "done"
        } else {
            "hold"
        });
        if active
            && peer.profile != "read_only"
            && row["files"].as_array().is_none_or(Vec::is_empty)
        {
            row["files"] = json!(["."])
        }
        tasks.push(row);
    }
    let mut candidate = task;
    candidate["id"] = json!(t.id);
    candidate["provider"] = json!(t.backend);
    candidate["visual"] = json!(t.visual);
    candidate["objective"] = json!(t.task.trim());
    candidate["status"] = json!(if t.status == "failed" {
        "failed"
    } else {
        "pending"
    });
    if t.profile != "read_only" && candidate["files"].as_array().is_none_or(Vec::is_empty) {
        candidate["files"] = json!(["."])
    }
    let attempts: i64 = store
        .conn()
        .query_row(
            "SELECT attempts FROM orchestration_tasks WHERE id=?",
            [&t.id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    candidate["attempts"] = json!(attempts);
    tasks.push(candidate);
    config["tasks"] = Value::Array(tasks);
    // With a map present, a provider it leaves out has no slots.
    capacity.provider = t.backend.clone();
    capacity.provider_cap = config.get("provider_caps").map(|caps| caps[&t.backend].as_u64().unwrap_or(0));
    // The planner applies the profile's default limit.
    capacity.max_parallel = planner::plan(&json!({
        "profile": config["profile"], "max_parallel": config["max_parallel"], "tasks": []
    }))["max_parallel"].as_u64().unwrap_or(0);
    if !t.cloud {
        let max = st.settings().max_workers as usize;
        capacity.local = Some((other_local, max));
        if other_local >= max {
            config["max_parallel"] = json!(0)
        }
    }
    Ok(Some((config, capacity)))
}

pub fn snapshot(st: &AppState, t: &Thread) -> Result<Option<Value>> {
    let Some((config, capacity)) = planner_state(st, t)? else { return Ok(None) };
    let mut p = planner::plan(&config);
    ensure!(
        p["blocked"][0]["reason"] != "invalid_input",
        "Planner: {}",
        p["reason"]
    );
    for block in p["blocked"].as_array_mut().into_iter().flatten().filter(|b| b["id"] == t.id) {
        capacity.explain(block);
    }
    p["capacity"] = capacity.summary(None);
    Ok(Some(p))
}

pub fn hold(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let Some(plan) = snapshot(st, t)? else {
        return Ok(None);
    };
    if check(&plan, t).is_ok() {
        return Ok(None);
    }
    let reason = plan["blocked"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["id"] == t.id)
        .and_then(|v| v["reason"].as_str())
        .unwrap_or("not ready");
    Ok(Some(reason.into()))
}

/// The planner or the worker limit held a worker back before anything was launched. A new
/// worker that meets this waits in the queue; it never fails because the pool was busy.
#[derive(Debug)]
pub struct Held(pub String);

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Planner held worker: {}", self.0)
    }
}

impl std::error::Error for Held {}

/// Whether `e` is only a capacity hold (see [`Held`]).
pub fn held(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<Held>())
}

pub fn check(plan: &Value, t: &Thread) -> Result<()> {
    if plan["ready"]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|v| v == &t.id))
        && plan["assignments"][&t.id] == t.backend
    {
        return Ok(());
    }
    Err(Held(plan["blocked"].to_string()).into())
}

pub fn require_ready(st: &AppState, t: &Thread) -> Result<()> {
    if let Some(reason) = hold(st, t)? {
        return Err(Held(reason).into());
    }
    Ok(())
}

/// Route this worker as a reviewer launch does when policy routing blocks it: on its account's CLI
/// defaults, without the task's routing hints (`task_kind`, `risk`, `complexity`,
/// `context_tokens`). Set by autonomous handoffs for a non-critical correction (see `autopilot`).
/// It stays for the worker's later turns. A worker without task facts has no hints to drop, so
/// nothing is written for it.
pub fn set_routing_fallback(store: &Store, id: &str) -> Result<()> {
    store.conn().execute(
        "UPDATE orchestration_tasks SET body=json_set(body,'$.routing_fallback',json('true')) WHERE id=?1",
        [id],
    )?;
    Ok(())
}

/// Recompute from persisted facts, independent of queue state or availability.
pub fn critical(store: &Store, t: &Thread) -> Result<bool> {
    let task = facts(store, &t.id)?;
    if task == json!({}) {
        return Ok(false);
    }
    let plan = planner::plan(
        &json!({"tasks":[{"id":"candidate","risk":task["risk"],"task_kind":task["task_kind"],"visual":t.visual}]}),
    );
    match plan["reviews"][0]["independent_reviews"].as_u64() {
        Some(1) => Ok(false),
        Some(2) => Ok(true),
        _ => bail!("Missing review requirements"),
    }
}

pub fn eligible_reviewer(store: &Store, t: &Thread, r: &Thread) -> Result<()> {
    let account = r
        .account_id
        .as_deref()
        .context("Missing reviewer account")?;
    ensure!(
        r.id != t.id
            && t.account_id.is_some()
            && r.account_id != t.account_id
            && r.project_id == t.project_id
            && (!r.cloud || crate::projects::autopilot::is_cloud_reviewer(r))
            && r.profile == "read_only"
            && matches!(r.kind.as_str(), "worker" | "reviewer")
            && store.account(account)?.kind.as_str() == r.backend,
        "Critical reviews require independent read-only reviewers"
    );
    let assignment = facts(store, &r.id)?;
    ensure!(
        assignment["review_of"].as_str().is_none_or(|id| id == t.id),
        "Different review assignment"
    );
    ensure!(
        r.backend != t.backend
            || (review_mode(store, t)? != "require" && review_mode(store, r)? != "require"),
        "Independent provider required"
    );
    Ok(())
}

/// Count the latest verdict for each identity on this revision. A reviewer
/// cannot erase a different reviewer's failure by submitting another pass.
pub fn critical_verdicts(store: &Store, t: &Thread, head: &str) -> Result<()> {
    let mut accounts = std::collections::HashSet::new();
    let mut threads = std::collections::HashSet::new();
    let mut passes = 0;
    for item in store
        .items(&t.id, None)?
        .into_iter()
        .rev()
        .filter(|i| i.kind == "review")
    {
        let d = item.data.unwrap_or_default();
        if d["commit"] != head || d["branch"].as_str() != t.branch.as_deref() {
            // A reviewed revision in between also supersedes old passes after a rewind.
            break;
        }
        let Some(id) = d["by_thread"].as_str() else {
            continue;
        };
        let Some(account) = d["by_account"].as_str() else {
            continue;
        };
        let latest_thread = threads.insert(id.to_owned());
        let latest_account = accounts.insert(account.to_owned());
        if !latest_account {
            continue;
        }
        ensure!(d["passed"] == true, "Outstanding failed review on this commit");
        // Consume the identity before checking validity. An invalidated
        // replacement must never expose an older passing review.
        if !latest_thread
            || item.status.as_deref() != Some("passed")
            || d["invalidated"] == true
            || d["expected_sha"] != head
        {
            continue;
        }
        let Ok(r) = store.thread(id) else { continue };
        if r.account_id.as_deref() == Some(account)
            && d["by_backend"] == r.backend
            && eligible_reviewer(store, t, &r).is_ok()
        {
            passes += 1;
        }
    }
    ensure!(passes >= 2, "This commit requires two independent passing reviews");
    Ok(())
}

#[cfg(test)]
mod capacity_tests;
