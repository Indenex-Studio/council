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

use crate::{projects::{cloud_capacity::lost, status::RUNNING, web_turns}, state::AppState, store::{now_ms, Thread}};
use std::collections::HashMap;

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
                    | "routing_fallback"
            ),
            "Unsupported task field {k}"
        );
    }
    if let Some(v) = v.get("routing_fallback") {
        ensure!(v == true, "Invalid routing fallback");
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

/// The only providers that may review this project's work, or None when any may. Each level can only
/// narrow the one above it.
pub fn review_providers(store: &Store, project: Option<&str>) -> Result<Option<Vec<String>>> {
    let c = store.conn();
    let mut allowed: Option<Vec<String>> = None;
    for k in [Some(json!(["global", "", ""])), project.map(|p| json!(["project", p, ""]))].into_iter().flatten() {
        let Some(list) = read(&c, &k.to_string())?["review_providers"].as_array().cloned() else { continue };
        let list: Vec<String> = list.iter().filter_map(|p| p.as_str().map(String::from)).collect();
        allowed = Some(match allowed {
            Some(a) => a.into_iter().filter(|p| list.contains(p)).collect(),
            None => list,
        });
    }
    Ok(allowed)
}

/// Whether this worker was started to review another one. Council's own reviewers have no task facts
/// when routing had no evidence to go by, so where they came from counts as well.
pub fn reviews(store: &Store, id: &str) -> Result<bool> {
    Ok(facts(store, id)?["review_of"].is_string()
        || crate::projects::delivery::round(store, id)?.is_some()
        || store.thread(id).is_ok_and(|t| t.kind == "worker" && matches!(t.created_by.as_str(), crate::projects::autopilot::ORIGIN | "cloud-review")))
}

/// Refuse a reviewer of a provider that the user excluded from reviews.
pub fn may_review(store: &Store, project: Option<&str>, provider: &str) -> Result<()> {
    if let Some(allowed) = review_providers(store, project)? {
        ensure!(allowed.iter().any(|p| p == provider), "The review policy doesn't let {provider} review this project (Settings → Model routing → Review providers)");
    }
    Ok(())
}

/// What a peer's saved state says about the slot and files it may be using.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reservation {
    /// Council runs or watches this turn.
    Confirmed,
    /// It may still be working, but Council can't see the turn. It keeps its reservation.
    Uncertain,
    /// A web session that has shown nothing new for hours, a Codex turn whose stream was lost a
    /// while ago, or a launch that was never confirmed. That proves no end, so for `KEEP_FILES_MS`
    /// nobody else gets the files it is known to write ([`quiet`]). It keeps no slot.
    Quiet,
    /// A web session that marked its latest message finished (see [`web_turns`]), or that Council
    /// gave up on after it stayed silent (see `web_watch`): it can write only its own branch.
    Finished,
    /// No turn of its own.
    Free,
}

impl Reservation {
    fn slot(self) -> bool {
        matches!(self, Self::Confirmed | Self::Uncertain)
    }

    fn files(self) -> bool {
        self.slot() || self == Self::Quiet
    }
}

/// Silent work holds files for this long after its last sign. It is cloud work on a branch of its
/// own, so letting go too early costs a merge conflict and never work. Keeping them for good stops
/// the project.
const KEEP_FILES_MS: i64 = 24 * 60 * 60_000;

/// The files a silent peer still holds: what its branch changed when Council read it, or else what
/// it declared. Never the whole project, declared or assumed: that only guards work that Council
/// can still take for running.
fn known_files(store: &Store, peer: &Thread) -> Result<Vec<String>> {
    if let Some(changed) = crate::projects::autopilot::changed_files(store, &peer.id)? {
        return Ok(changed);
    }
    Ok(with_extra(store, &peer.id, facts(store, &peer.id)?)?["files"].as_array().into_iter().flatten().filter_map(|f| planner::reservable(f.as_str()?)).collect())
}

/// Task facts with the files that were added since (`projects::delivery::expand`). Work that declared
/// none reserves the whole project already. Graphical work whose look isn't picked yet writes none of
/// them, so it neither waits for them nor keeps them from others while the user makes up their mind.
fn with_extra(store: &Store, id: &str, mut task: Value) -> Result<Value> {
    if crate::projects::looks::only_demos(store, id)? {
        task["files"] = json!([format!("{}looks/{id}", crate::projects::looks::OWN)]);
        return Ok(task);
    }
    if let Some(files) = task.get_mut("files").and_then(Value::as_array_mut).filter(|f| !f.is_empty()) {
        files.extend(crate::projects::delivery::extra_files(store, id)?.into_iter().map(Value::String));
    }
    Ok(task)
}

/// Whether others wait for this worker's files right now.
pub(crate) fn holds_files(store: &Store, t: &Thread) -> Result<bool> {
    let mut other = t.clone();
    other.session_id = None;
    let unconfirmed: HashMap<_, _> = crate::optimization::holds::reserved(&store.conn(), &t.project_id)?.into_iter().collect();
    Ok(t.profile != "read_only" && reservation(store, t, &other, &unconfirmed)?.files())
}

/// Another writer that holds one of these files, with the file.
pub(crate) fn writer_of(st: &AppState, t: &Thread, wanted: &[String]) -> Result<Option<(Thread, String)>> {
    for peer in st.store.threads(Some(&t.project_id))? {
        if peer.kind != "worker" || peer.id == t.id || crate::projects::looks::only_demos(&st.store, &peer.id)? || !holds_files(&st.store, &peer)? {
            continue;
        }
        let files = known_files(&st.store, &peer)?;
        // One that declared nothing uses everything.
        let declared = facts(&st.store, &peer.id)?["files"].as_array().is_some_and(|f| !f.is_empty());
        if let Some(w) = wanted.iter().find(|w| !declared || files.iter().any(|f| planner::shares(f, w))) {
            return Ok(Some((peer, w.clone())));
        }
    }
    Ok(None)
}

/// What a peer without a slot holds. `expired` says that its last sign is `KEEP_FILES_MS` old.
fn quiet(store: &Store, peer: &Thread, expired: bool) -> Result<Reservation> {
    Ok(if expired || known_files(store, peer)?.is_empty() { Reservation::Free } else { Reservation::Quiet })
}

/// A Codex turn that Council can't see any more.
fn unseen_turn(store: &Store, peer: &Thread) -> Result<Reservation> {
    let now = now_ms();
    if !lost(store, peer, now)? { return Ok(Reservation::Uncertain); }
    quiet(store, peer, lost(store, peer, now - KEEP_FILES_MS)?)
}

// A Claude web session stays "cloud_pending" from launch until it is marked
// done, so its status alone can't say whether it still works. Only its own
// finish trailer for the last message it was sent proves that it ended.
fn web_session(store: &Store, t: &Thread) -> Result<Reservation> {
    Ok(if t.started_at.is_none() {
        Reservation::Uncertain
    } else if web_turns::finished(store, t)? || crate::projects::web_watch::given_up(store, t)? {
        Reservation::Finished
    } else if crate::projects::autopilot::web_session_active(store, t)? {
        Reservation::Uncertain
    } else {
        let expired = crate::projects::web_watch::silence(store, t)? >= KEEP_FILES_MS;
        if !expired && crate::projects::web_watch::unheard(store, t)? { Reservation::Uncertain } else { quiet(store, t, expired)? }
    })
}

/// Whether this web session went silent and still holds files that others may wait for.
pub(crate) fn keeps_files(store: &Store, t: &Thread) -> Result<bool> {
    Ok(web_session(store, t)? == Reservation::Quiet)
}

// A detached observer still uses "working" for silence warnings. Keep
// counting actual launches, including live turns with a dropped stream.
// An unconfirmed remote turn may still be writing, so it blocks new work.
// An existing session already holds its branch. If recovery alone blocked
// its follow-up too, interrupted peers would wait on each other forever.
// `unconfirmed` lists launches that wait for the owner's decision.
fn reservation(store: &Store, peer: &Thread, candidate: &Thread, unconfirmed: &HashMap<String, Value>) -> Result<Reservation> {
    if peer.codex_history_only() { return Ok(Reservation::Free); }
    // A reviewer writes nothing, so losing sight of one holds no files. A slot
    // held until someone looks would stop the project. Marked done, someone did
    // look: that is the go-ahead for the next review.
    let lost_reviewer = peer.profile == "read_only" && matches!(peer.status.as_str(), "stopped" | "done");
    if candidate.session_id.is_none() && !lost_reviewer
        && (peer.codex_recovery_held() || unconfirmed.contains_key(&peer.id)) {
        if unconfirmed.contains_key(&peer.id) {
            // Nothing will ever confirm a launch that lost contact, so after a while it frees its
            // slot by itself, and later the files it declared too. The owner can still settle it.
            let now = now_ms();
            if !peer.launch_quiet(now) { return Ok(Reservation::Uncertain); }
            return quiet(store, peer, peer.launch_quiet(now - KEEP_FILES_MS));
        }
        return unseen_turn(store, peer);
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
        unseen_turn(store, peer)?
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
    /// The candidate writes but declared no files, so it waits for every writer that runs.
    undeclared: bool,
    peers: Vec<Peer>,
}

struct Peer {
    id: String,
    /// None once the worker was removed.
    number: Option<i64>,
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
                .map(|p| p.number).collect::<Vec<Option<i64>>>();
            n.sort_unstable();
            n
        };
        let uncertain = numbers(Reservation::Uncertain);
        let mut v = json!({
            "max_parallel": self.max_parallel,
            "confirmed": numbers(Reservation::Confirmed).len(),
            "uncertain": uncertain.len(),
            "released_finished": numbers(Reservation::Finished).len(),
        });
        let listed = |n: Vec<Option<i64>>| n.into_iter().flatten().take(LISTED).collect::<Vec<_>>();
        v["uncertain_workers"] = json!(listed(uncertain));
        let quiet = numbers(Reservation::Quiet);
        v["files_only"] = json!(quiet.len());
        v["files_only_workers"] = json!(listed(quiet));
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
        let unsure = owner.map_or(uncertain > 0, |p| p.state != Reservation::Confirmed);
        let action = match limit {
            "paused" => "max_parallel is 0, which pauses new work. Raise it to start work.",
            "provider_paused" => "provider_caps gives this provider no slots, so waiting won't start it. Raise its cap, or use a provider that has slots.",
            "local_workers" => "Every local worker slot on this computer is in use. Wait for one to finish.",
            _ if unsure => "Council can't see whether the uncertain workers finished. It replaces silent Claude web sessions by itself. Use read_worker on the others, and mark_worker_done on those that are finished or no longer needed. The rest keep their reservations for now: silent cloud work lets go of its files a day after its last sign.",
            _ => "Wait for a running worker to finish.",
        };
        // Whose missing `files` made this a conflict.
        let undeclared = match limit {
            "files" if self.undeclared => " This worker declared no files, so it waits for every running writer. To start it sooner, take it back with remove_unstarted_worker and spawn it again with files.",
            "files" if block["path"] == "." => " The other worker reserves the whole project, which is what a writer without declared files does. Give each new worker its files.",
            _ => "",
        };
        v["limit"] = json!(limit);
        v["action"] = json!(format!("{action}{undeclared}"));
        if limit == "files" && self.undeclared {
            v["undeclared"] = json!(true);
        }
        if let Some(p) = owner {
            v["owner_number"] = json!(p.number);
            v["owner_state"] = json!(match p.state {
                Reservation::Quiet => "files_only",
                Reservation::Uncertain => "uncertain",
                _ => "confirmed",
            });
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
    let declares = task != json!({});
    let task = with_extra(store, &t.id, task)?;
    let mut config = json!({});
    for p in routing::layers(store, &t.backend, Some(&t.project_id), Some(&t.id), None)? {
        for k in ["profile", "max_parallel", "max_retries", "provider_caps"] {
            if !p[k].is_null() {
                config[k] = p[k].clone()
            }
        }
    }
    // Threads first: a launch that ends unconfirmed in between then still counts, as running or
    // as unconfirmed.
    let all = store.threads(None)?;
    let unconfirmed: HashMap<_, _> =
        crate::optimization::holds::reserved(&store.conn(), &t.project_id)?.into_iter().collect();
    // Decide each peer once: every use below must see the same answer.
    let mut states = HashMap::new();
    for peer in all.iter().filter(|r| r.kind == "worker" && r.id != t.id) {
        states.insert(peer.id.as_str(), reservation(store, peer, t, &unconfirmed)?);
    }
    // Launches whose worker was removed before anyone confirmed them.
    let removed: Vec<_> = unconfirmed.iter()
        .filter(|(id, _)| t.session_id.is_none() && !all.iter().any(|r| r.id == **id)).collect();
    if config == json!({}) && !declares {
        // Demos are in a folder of their own, so nobody's files are in their way.
        if crate::projects::looks::only_demos(store, &t.id)? {
            return Ok(None);
        }
        // A legacy writer still competes with an active planned reservation.
        // Registration repeats this check under the worker lock in either order.
        let mut reserved = t.profile != "read_only" && !removed.is_empty();
        if t.profile != "read_only" {
            for peer in all.iter().filter(|r| {
                r.id != t.id
                    && r.project_id == t.project_id
                    && r.kind == "worker"
            }) {
                // This candidate declared no files: see `undeclared` below.
                if !states[peer.id.as_str()].slot() || crate::projects::looks::only_demos(store, &peer.id)? {
                    continue;
                }
                // A stopped monitor cannot certify that a remote writer
                // released its files, even on a pre-planner project.
                let held = t.session_id.is_none()
                    && (peer.codex_recovery_held() || unconfirmed.contains_key(&peer.id));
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
    // Silent work can't hold back a writer that declared no files: any one file would do, while
    // nothing says that both touch it.
    let undeclared = t.profile != "read_only" && task["files"].as_array().is_none_or(Vec::is_empty);
    let mut capacity = Capacity { undeclared, ..Default::default() };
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
        let state = states[peer.id.as_str()];
        let active = state.slot();
        if active && !peer.cloud {
            other_local += 1
        }
        if peer.project_id == t.project_id && state != Reservation::Free {
            capacity.peers.push(Peer { id: peer.id.clone(), number: Some(peer.number), provider: peer.backend.clone(), state });
        }
        let holds = state.files() && !(undeclared && state == Reservation::Quiet);
        if peer.project_id != t.project_id || (!holds && !dependencies.contains(&peer.id)) {
            continue;
        }
        let mut row = with_extra(store, &peer.id, facts(store, &peer.id)?)?;
        row["id"] = json!(peer.id);
        row["provider"] = json!(peer.backend);
        row["status"] = json!(if active {
            "active"
        } else if holds {
            "reserved"
        } else if peer.status == "done" && crate::optimization::completion::satisfied(store, peer)? {
            "done"
        } else {
            "hold"
        });
        if state == Reservation::Quiet {
            row["files"] = json!(known_files(store, peer)?);
        } else if active
            && peer.profile != "read_only"
            && row["files"].as_array().is_none_or(Vec::is_empty)
        {
            row["files"] = json!(["."])
        }
        // One that declared nothing waits for every writer, but not for a demo apart from the project.
        if undeclared && crate::projects::looks::only_demos(store, &peer.id)? {
            row["files"] = json!([]);
        }
        tasks.push(row);
    }
    for (id, facts) in removed {
        let mut row = facts.clone();
        row["id"] = json!(id);
        row["status"] = json!("active");
        capacity.peers.push(Peer {
            id: id.clone(),
            number: None,
            provider: row["provider"].as_str().unwrap_or_default().into(),
            state: Reservation::Uncertain,
        });
        tasks.push(row);
    }
    let mut candidate = task;
    candidate["id"] = json!(t.id);
    candidate["provider"] = json!(t.backend);
    candidate["visual"] = json!(t.visual);
    candidate["objective"] = json!(t.task.trim());
    // A lost connection is no attempt that failed.
    candidate["status"] = json!(if t.status == "failed" && crate::projects::net::cut_off(st, t).is_none() {
        "failed"
    } else {
        "pending"
    });
    if undeclared {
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
    // Before anything else: a paused project starts nothing, whatever else would let it.
    if t.kind == "worker" && crate::projects::pause::is(st, &t.project_id) {
        return Ok(Some(crate::projects::pause::plan(t)));
    }
    // New work waits in the queue. A worker that has started before waits in its own task instead
    // (worker::wait_for_sign_in), so a message to it isn't refused.
    if t.kind == "worker" && t.session_id.is_none() && t.account_id.as_deref().is_some_and(|a| st.gate.is_closed(a)) {
        return Ok(Some(crate::account_gate::plan(t)));
    }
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
    critical_facts(&facts(store, &t.id)?, t.visual)
}

/// [`critical`] for a worker that doesn't exist yet.
pub(crate) fn critical_facts(task: &Value, visual: bool) -> Result<bool> {
    if task == &json!({}) {
        return Ok(false);
    }
    let plan = planner::plan(
        &json!({"tasks":[{"id":"candidate","risk":task["risk"],"task_kind":task["task_kind"],"visual":visual}]}),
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
        .items_of(&t.id, "review")?
        .into_iter()
        .rev()
    {
        let d = item.data.unwrap_or_default();
        // It came after the branch had left its commit, so it says nothing about a rewind.
        if d["late"] == true && d["commit"] != head {
            continue;
        }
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
