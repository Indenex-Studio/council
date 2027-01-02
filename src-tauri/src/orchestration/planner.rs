//! One advisory scheduling snapshot. No I/O, clock, model selection or launches.
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

type Counts<'a> = BTreeMap<&'a str, u64>;
type Tasks<'a> = BTreeMap<&'a str, Task<'a>>;

fn name(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.trim() == *s)
        .ok_or_else(|| "expected a nonempty name".into())
}

fn list(value: &Value) -> Result<&[Value], String> {
    match value {
        Value::Null => Ok(&[]),
        Value::Array(items) => Ok(items),
        _ => Err("expected an array".into()),
    }
}

fn number(value: &Value, default: u64) -> Result<u64, String> {
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_u64()
        .ok_or_else(|| format!("expected a nonnegative integer, got {value}"))
}

fn counts(value: &Value) -> Result<Counts<'_>, String> {
    if value.is_null() {
        return Ok(Counts::new());
    }
    value
        .as_object()
        .ok_or("expected a map of counts")?
        .iter()
        .map(|(k, v)| {
            if k.is_empty() || k.trim() != k || v.is_null() {
                return Err("invalid count entry".into());
            }
            Ok((k.as_str(), number(v, 0)?))
        })
        .collect()
}

// Lexical repo-relative paths only. The caller resolves symlinks in its checkout.
fn canonical(path: &str) -> Result<String, String> {
    let path = path.replace('\\', "/");
    let invalid = || format!("invalid ownership path {path:?}");
    if path.starts_with('/') || path.contains([':', '\0']) {
        return Err(invalid());
    }
    let mut parts = Vec::new();
    for part in path.strip_suffix("/**").unwrap_or(&path).split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or_else(invalid)?;
            }
            "**" if path == "**" => {}
            _ if part.contains(['*', '?', '[', ']']) => return Err(invalid()),
            _ => parts.push(part),
        }
    }
    Ok(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}

/// `path` as a reservation, or its nearest folder when the name itself can't be one (`[id].ts`).
/// None at the top of the project, where that folder would be everything.
pub(crate) fn reservable(mut path: &str) -> Option<String> {
    loop {
        match canonical(path) {
            Ok(p) if p == "." => return None,
            Ok(p) if p.trim() == p => return Some(p),
            _ => path = path.rsplit_once('/')?.0,
        }
    }
}

/// Whether `path` is `scope` or lies in it. A path that can't be read lies in nothing.
pub(crate) fn within(path: &str, scope: &str) -> bool {
    let (Ok(path), Ok(scope)) = (canonical(path), canonical(scope)) else { return false };
    scope == "." || path.strip_prefix(&scope).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether two reservations touch the same files.
pub(crate) fn shares(a: &str, b: &str) -> bool {
    within(a, b) || within(b, a)
}

fn overlaps(a: &str, b: &str) -> bool {
    fn under(a: &str, b: &str) -> bool {
        b == "."
            || a.strip_prefix(b)
                .is_some_and(|s| s.is_empty() || s.starts_with('/'))
    }
    under(a, b) || under(b, a)
}

fn text(value: &Value) -> Result<Vec<&str>, String> {
    if value.is_string() {
        return Ok(vec![name(value)?]);
    }
    list(value)?.iter().map(name).collect()
}

// A group supplies context and prerequisites, never a second worker. The
// coordinator specifies the actual interfaces and independently owned units.
fn decompose<'a>(rows: &'a [Value], retries: u64) -> Result<(Tasks<'a>, Option<&'a str>), String> {
    let mut tasks = Tasks::new();
    let mut groups = BTreeMap::new();
    let mut integration = None;
    for row in rows {
        let group = name(&row["id"])?;
        let (parent, units) = if row.get("units").is_some() {
            let units = list(&row["units"])?;
            if units.is_empty() || groups.insert(group, Vec::new()).is_some() {
                return Err(format!("empty or duplicate group {group}"));
            }
            if (!row["status"].is_null() && row["status"] != "pending")
                || row["task_kind"] == "integration"
                || [
                    "files",
                    "provider",
                    "resources",
                    "attempts",
                    "max_retries",
                    "priority",
                    "estimate",
                    "stalled_corrections",
                ]
                .iter()
                .any(|k| !row[k].is_null())
            {
                return Err(format!(
                    "{group}: assign ownership, limits and status on each unit"
                ));
            }
            (row, units)
        } else {
            (&Value::Null, std::slice::from_ref(row))
        };
        for raw in units {
            let id = name(&raw["id"])?;
            if !parent.is_null() {
                if raw.get("units").is_some() {
                    return Err("nested units".into());
                }
                groups.get_mut(group).unwrap().push(id);
            }
            let task = Task::parse(raw, parent, retries).map_err(|e| format!("{id}: {e}"))?;
            if raw["task_kind"] == "integration" && integration.replace(id).is_some() {
                return Err("multiple integration owners".into());
            }
            if tasks.insert(id, task).is_some() {
                return Err(format!("duplicate task {id}"));
            }
        }
    }
    for group in groups.keys() {
        if tasks.contains_key(group) {
            return Err(format!("ambiguous group {group}"));
        }
    }
    if !groups.is_empty() {
        for task in tasks.values_mut() {
            for dep in std::mem::take(&mut task.deps) {
                if let Some(units) = groups.get(dep) {
                    task.deps.extend(units);
                } else {
                    task.deps.insert(dep);
                }
            }
        }
    }
    if let Some(owner) = integration {
        // Final-head checks consume the integration output. Adding their
        // reverse edges to the implicit join would manufacture a cycle.
        let mut checks = BTreeMap::<_, Vec<_>>::new();
        for (&id, task) in &tasks {
            if task.read_only() {
                for &dep in &task.deps {
                    checks.entry(dep).or_default().push(id);
                }
            }
        }
        let mut downstream = BTreeSet::new();
        let mut stack = vec![owner];
        while let Some(id) = stack.pop() {
            if downstream.insert(id) {
                if let Some(next) = checks.get(id) {
                    stack.extend(next);
                }
            }
        }
        let mut deps = Vec::new();
        let mut highest = tasks[owner].risk;
        let mut visual = tasks[owner].visual;
        for (&id, task) in &tasks {
            if !downstream.contains(id) {
                deps.push(id);
                highest = highest.max(task.risk);
                visual |= task.visual;
            }
        }
        let owner = tasks.get_mut(owner).unwrap();
        owner.deps.extend(deps);
        owner.risk = highest;
        owner.visual = visual;
    }
    Ok((tasks, integration))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Risk {
    Routine,
    Standard,
    High,
    Critical,
}

fn policy(raw: &Value, parent: &Value) -> Result<(Risk, bool), String> {
    let mut risk = if raw["risk"].is_null() && parent["risk"].is_null() {
        Risk::Standard
    } else {
        Risk::Routine
    };
    let mut visual = false;
    for source in [raw, parent] {
        if !source["risk"].is_null() {
            risk = risk.max(match name(&source["risk"])? {
                "routine" | "low" => Risk::Routine,
                "standard" | "medium" | "normal" => Risk::Standard,
                "high" | "important" => Risk::High,
                "critical" => Risk::Critical,
                _ => return Err("unknown risk".into()),
            });
        }
        if !source["visual"].is_null() {
            visual |= source["visual"]
                .as_bool()
                .ok_or("expected visual boolean")?;
        }
        if source["task_kind"].is_null() {
            continue;
        }
        match name(&source["task_kind"])? {
            "security" | "destructive" => risk = Risk::Critical,
            "architecture" | "design" | "migration" | "integration" => risk = risk.max(Risk::High),
            "visual" | "graphics" | "graphical" | "blender" | "godot" | "animation" | "model"
            | "texture" | "level" | "ui_art" => visual = true,
            _ => {}
        }
    }
    if visual {
        risk = risk.max(Risk::High);
    }
    Ok((risk, visual))
}

fn visual_recipe(references: Vec<&str>) -> Value {
    json!({
        "references":references,
        "concept":"Make at least three different looks in a quick demo apart from the project, and let the user pick one on a card (request_look_pick) before building. Only a small tweak skips this.",
        "baseline":"Record references, scene, fixed cameras, lighting, resolution, seed, frame and engine version. Capture real before renders.",
        "progress":"Share milestone images. Compare actual Blender or Godot after renders to the matched before views and approved references. Keep before and after as two separate files, never one joined image.",
        "interaction":"When supported, run the scene, replay real inputs and capture motion, transitions and collisions. Inspect clipping and intersections throughout movement.",
        "performance":"Compare measured frame times or render times under the same workload and hardware. Supply captures and measurements.",
        "finish":"Share final visuals, obtain current-commit review, then request user visual sign-off for the same branch and commit."
    })
}

struct Task<'a> {
    raw: &'a Value,
    parent: &'a Value,
    deps: BTreeSet<&'a str>,
    files: BTreeSet<String>,
    resources: Counts<'a>,
    provider: Option<&'a str>,
    status: &'a str,
    priority: i64,
    estimate: u64,
    attempts: u64,
    retries: u64,
    stalled_corrections: u64,
    risk: Risk,
    visual: bool,
    gaps: Vec<&'a str>,
}

impl<'a> Task<'a> {
    fn parse(raw: &'a Value, parent: &'a Value, retries: u64) -> Result<Self, String> {
        let deps = list(&raw["dependencies"])?
            .iter()
            .chain(list(&parent["dependencies"])?)
            .map(name)
            .collect::<Result<_, _>>()?;
        let files = list(&raw["files"])?
            .iter()
            .map(|s| canonical(name(s)?))
            .collect::<Result<_, _>>()?;
        let provider = match &raw["provider"] {
            Value::Null => None,
            p if matches!(p.as_str(), Some("claude" | "codex")) => p.as_str(),
            _ => return Err("unknown provider".into()),
        };
        let status = if raw["status"].is_null() {
            "pending"
        } else {
            name(&raw["status"])?
        };
        let priority = match &raw["priority"] {
            Value::Null => 0,
            n => n.as_i64().ok_or("priority must be an integer")?,
        };
        let (risk, visual) = policy(raw, parent)?;
        let mut gaps = text(&parent["unavailable_checks"])?;
        gaps.extend(text(&raw["unavailable_checks"])?);
        for source in [raw, parent] {
            if !source["interaction_supported"].is_null()
                && !source["interaction_supported"]
                    .as_bool()
                    .ok_or("expected interaction_supported boolean")?
            {
                gaps.push("Interaction unsupported on the selected device");
                break;
            }
        }
        let retry = matches!(status, "failed" | "changes_requested");
        Ok(Self {
            raw,
            parent,
            risk,
            visual,
            gaps,
            deps,
            files,
            provider,
            status,
            priority,
            resources: counts(&raw["resources"])?,
            estimate: number(&raw["estimate"], 1)?.max(1),
            attempts: number(&raw["attempts"], 0)?.max(u64::from(retry)),
            retries: number(&raw["max_retries"], retries)?.min(retries),
            stalled_corrections: number(&raw["stalled_corrections"], 0)?,
        })
    }

    fn done(&self) -> bool {
        matches!(self.status, "done" | "completed" | "succeeded") && self.gaps.is_empty()
    }

    fn context(&self, key: &str) -> Result<Vec<&'a str>, String> {
        let mut fields = text(&self.parent[key])?;
        fields.extend(text(&self.raw[key])?);
        Ok(fields)
    }

    fn read_only(&self) -> bool {
        self.files.is_empty()
            || [self.raw, self.parent]
                .iter()
                .any(|v| matches!(v["task_kind"].as_str(), Some("review" | "design_review")))
    }

    fn brief(&self, id: &str, owner: Option<&str>) -> Result<Value, String> {
        let objective = if self.raw["objective"].is_null() {
            id
        } else {
            name(&self.raw["objective"])?
        };
        let mut inputs = self.context("inputs")?;
        if !self.parent["objective"].is_null() {
            inputs.push(name(&self.parent["objective"])?);
        }
        let mut boundaries = self.context("boundaries")?;
        let read_only = self.read_only();
        boundaries.push(if read_only {
            "Read only. No writes."
        } else {
            "Write only within the listed paths in your own worktree."
        });
        if owner != Some(id) {
            boundaries.push("Hand off integration to the single owner.");
        }
        let mut outputs = self.context("expected_outputs")?;
        if outputs.is_empty() {
            outputs.push(if read_only {
                "Findings with supporting evidence"
            } else {
                "Worker branch, commit SHA and change summary"
            });
        }
        let mut acceptance = self.context("acceptance")?;
        if acceptance.is_empty() {
            acceptance.push(objective);
        }
        let mut checks = self.context("checks")?;
        if checks.is_empty() {
            checks.push("Check each acceptance criterion against the actual result and run applicable project checks.");
        }
        let mut brief = json!({
            "id":id, "group":self.parent["id"], "objective":objective,
            "inputs":inputs, "boundaries":boundaries, "files":self.files,
            "expected_outputs":outputs, "acceptance":acceptance, "checks":checks,
            "dependencies":self.deps, "resources":self.resources,
            "integration_owner":owner.unwrap_or("integrator"),
            "fresh_context":true, "max_retries":self.retries,
            "task_kind":self.raw.get("task_kind").unwrap_or(&self.parent["task_kind"]),
            "visual":self.visual, "unavailable_checks":self.gaps,
            "attempts":self.attempts,"findings":self.context("findings")?
        });
        if read_only {
            brief["permission_profile"] = json!("read_only");
        }
        if read_only || self.visual {
            brief["cloud"] = json!(false);
        }
        if self.visual {
            brief["visual_workflow"] = visual_recipe(self.context("references")?);
        }
        if self.attempts > 0 {
            brief["correction"] = json!("Reproduce findings on the last commit, change the failed approach, rerun affected checks and request fresh review.");
        }
        Ok(brief)
    }

    // These are requirements, never a verdict or a substitute for review_gate.
    fn review(&self, id: &str, profile: &str) -> Value {
        let (risk, scope) = match self.risk {
            Risk::Routine => ("routine", "Self-check the diff and acceptance criteria."),
            Risk::Standard => ("standard", "Check the diff, interfaces, failure cases and regression tests."),
            Risk::High => ("high", "Independently reproduce the result and probe regressions, failure recovery and integration."),
            Risk::Critical => ("critical", "Obtain a second independent assessment of failure modes, safety and rollback. Resolve disagreements with the operator."),
        };
        let design = self.risk >= Risk::High || profile == "quality";
        let mut evidence = vec![
            "Branch, base and exact commit or input revision, changed paths and remaining risks",
            "Acceptance criteria mapped to actual observations, commands, exit codes, timings and artifacts",
            "Mark unavailable checks with reasons and next steps. Never simulate a pass.",
        ];
        if design {
            evidence.push("Design decision, alternatives, interface constraints and rollback plan");
        }
        if self.risk >= Risk::High {
            evidence.push("Independent reproduction and negative test results");
        }
        if self.risk == Risk::Critical {
            evidence.push("Two independent reports and resolution of disagreements");
        }
        if self.visual {
            evidence.push("Reference set, real before/after renders, interaction captures and performance measurements");
        }
        json!({
            "id":id,"risk":risk,"scope":scope,
            "design_check":design.then_some("Before implementation, independently check assumptions, interfaces, constraints, failure modes and verification plan."),
            "independent_reviews":if self.risk == Risk::Critical { 2 } else { 1 },
            "fresh_context":true, "permission_profile":"read_only", "cloud":false,
            "prefer_cross_provider":self.risk >= Risk::High,
            "evidence":evidence, "unavailable_checks":self.gaps,
            "pr_gate":{"current_branch_and_commit_review":true, "clean_worktree":true,
                "honor_existing_visual_decisions":true,
                "user_concept_approval":self.visual, "user_visual_signoff":self.visual}
        })
    }

    fn escalation(&self, id: &str) -> Option<Value> {
        let reason = self.hold()?;
        let action = match reason {
            "verify_worker" => "Verify the existing worker and its last commit before any retry. Keep its reservations.",
            "stalled_correction" => "Stop repeating the fix. Request an independent diagnosis with the failing evidence and a revised design.",
            "retries_exhausted" => "Stop automatic attempts. Send findings and alternatives to the operator.",
            "unavailable_checks" => "Keep results unverified. Arrange actual checks on a supported device.",
            _ => return None,
        };
        Some(json!({"id":id,"reason":reason,"action":action,"fresh_context":true}))
    }

    fn live(&self) -> bool {
        matches!(
            self.status,
            "working" | "running" | "active" | "in_progress" | "stalled" | "uncertain"
        )
    }

    /// A writer nobody can see any more. It keeps its files, but not a slot.
    fn files_only(&self) -> bool {
        self.status == "reserved"
    }

    fn hold(&self) -> Option<&'static str> {
        match self.status {
            "done" | "completed" | "succeeded" if !self.gaps.is_empty() => {
                Some("unavailable_checks")
            }
            "stalled" | "uncertain" | "reserved" => Some("verify_worker"),
            _ if self.stalled_corrections > 0 => Some("stalled_correction"),
            _ if self.live() => Some("active"),
            "pending" | "queued" | "ready" | "failed" | "changes_requested" => {
                if self.attempts > self.retries {
                    Some("retries_exhausted")
                } else {
                    None
                }
            }
            _ => Some("status_hold"),
        }
    }
}

struct Graph<'a> {
    cycles: Vec<Vec<&'a str>>,
    invalid: BTreeMap<&'a str, &'static str>,
    remaining: Counts<'a>,
    critical_path: Vec<&'a str>,
}

fn graph<'a>(tasks: &Tasks<'a>) -> Graph<'a> {
    // Iterative Kosaraju: finish prerequisites first, then visit consumers in
    // reverse order. Separate actual cycles from work merely waiting on one.
    let mut consumers = BTreeMap::<_, Vec<_>>::new();
    let mut invalid = BTreeMap::new();
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    for (&id, task) in tasks {
        if task.done() {
            continue;
        }
        let mut stack = vec![(id, false)];
        while let Some((node, exit)) = stack.pop() {
            if exit {
                order.push(node);
            } else if seen.insert(node) {
                stack.push((node, true));
                for &dep in &tasks[node].deps {
                    match tasks.get(dep) {
                        Some(t) if t.done() => {}
                        Some(_) => {
                            consumers.entry(dep).or_default().push(node);
                            stack.push((dep, false));
                        }
                        None => {
                            invalid.insert(node, "missing_dependency");
                        }
                    }
                }
            }
        }
    }
    let mut cycles = Vec::new();
    for &root in order.iter().rev() {
        let mut component = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if seen.remove(node) {
                component.push(node);
                if let Some(next) = consumers.get(node) {
                    stack.extend(next);
                }
            }
        }
        if component.len() > 1 || (component.len() == 1 && tasks[root].deps.contains(root)) {
            component.sort_unstable();
            for &id in &component {
                invalid.insert(id, "cycle");
            }
            cycles.push(component);
        }
    }
    for &id in &order {
        if tasks[id].deps.iter().any(|d| invalid.contains_key(d)) {
            invalid.entry(id).or_insert("invalid_dependency");
        }
    }

    // Weighted longest downstream chain, with lexical tie-breaking.
    let mut remaining = Counts::new();
    let mut next = BTreeMap::new();
    for &id in order.iter().rev() {
        if invalid.contains_key(id) {
            continue;
        }
        let best = consumers
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|&child| Some((*remaining.get(child)?, Reverse(child))))
            .max();
        let mut cost = tasks[id].estimate;
        if let Some((tail, Reverse(child))) = best {
            cost = cost.saturating_add(tail);
            next.insert(id, child);
        }
        remaining.insert(id, cost);
    }
    let mut critical_path = Vec::new();
    let mut node = remaining
        .iter()
        .max_by_key(|&(&id, &cost)| (cost, Reverse(id)))
        .map(|(&id, _)| id);
    while let Some(id) = node {
        critical_path.push(id);
        node = next.get(id).copied();
    }
    Graph {
        cycles,
        invalid,
        remaining,
        critical_path,
    }
}

// Charge both live workers and this wave against the same ledgers.
struct Pool<'a> {
    slots: u64,
    providers: Option<Counts<'a>>,
    resources: Counts<'a>,
    owners: Vec<(&'a str, &'a str)>,
}

impl<'a> Pool<'a> {
    fn reserve(&mut self, id: &'a str, task: &'a Task<'_>, provider: Option<&str>) {
        self.slots = self.slots.saturating_sub(1);
        // An unknown live provider might occupy either seat.
        for (&p, free) in self.providers.iter_mut().flatten() {
            if provider.is_none() || provider == Some(p) {
                *free = free.saturating_sub(1);
            }
        }
        for (&key, &need) in &task.resources {
            let free = self.resources.entry(key).or_insert(1);
            *free = free.saturating_sub(need);
        }
        self.own(id, task);
    }

    fn own(&mut self, id: &'a str, task: &'a Task<'_>) {
        for file in &task.files {
            self.owners.push((id, file));
        }
    }

    fn choose(&self, task: &Task<'a>, pins: &Counts<'_>) -> Result<Option<&'a str>, Value> {
        if self.slots == 0 {
            return Err(json!({"reason":"parallel_limit"}));
        }
        for file in &task.files {
            if let Some((owner, path)) = self.owners.iter().find(|(_, p)| overlaps(file, p)) {
                return Err(json!({"reason":"file_conflict","owner":owner,"path":path}));
            }
        }
        for (&key, &need) in &task.resources {
            if need > *self.resources.get(key).unwrap_or(&1) {
                return Err(json!({"reason":"resource_limit","resource":key}));
            }
        }
        let Some(providers) = &self.providers else {
            return Ok(task.provider);
        };
        providers
            .iter()
            .filter(|&(&p, &free)| {
                free > 0 && (task.provider.is_none() || task.provider == Some(p))
            })
            // Prefer capacity that no later pinned task depends on.
            .max_by_key(|&(&p, &free)| {
                (
                    free.saturating_sub(*pins.get(p).unwrap_or(&0)),
                    free,
                    Reverse(p),
                )
            })
            .map(|(&p, _)| Some(p))
            .ok_or_else(|| json!({"reason":"provider_limit","provider":task.provider}))
    }
}

/// Return a proposal only. The caller rechecks capacity, routing and Council gates.
pub fn plan(input: &Value) -> Value {
    schedule(input).unwrap_or_else(|error| {
        json!({
            "ready":[], "blocked":[{"reason":"invalid_input","detail":error}],
            "reviews":[], "reason":error
        })
    })
}

fn schedule(input: &Value) -> Result<Value, String> {
    let profile = if input["profile"].is_null() {
        "balanced"
    } else {
        name(&input["profile"])?
    };
    let (parallel, retries) = match profile {
        "balanced" | "custom" => (3, 1),
        "quality" => (2, 2),
        "performance" => (3, 1),
        "conservation" => (1, 0),
        _ => return Err("unknown profile".into()),
    };
    let limit = number(&input["max_parallel"], parallel)?.min(64);
    let retries = number(&input["max_retries"], retries)?;
    let mut pool = Pool {
        slots: limit,
        providers: input.get("provider_caps").map(counts).transpose()?,
        resources: counts(&input["resource_caps"])?,
        owners: Vec::new(),
    };
    if pool
        .providers
        .iter()
        .flat_map(|p| p.keys())
        .any(|&p| !matches!(p, "claude" | "codex"))
    {
        return Err("unknown provider cap".into());
    }
    let rows = input["tasks"].as_array().ok_or("expected tasks array")?;
    let (tasks, integration) = decompose(rows, retries)?;
    let mut active = Tasks::new();
    for reservation in list(&input["active"])? {
        let id = name(&reservation["id"])?;
        if tasks.contains_key(id) || active.contains_key(id) {
            return Err(format!("duplicate reservation {id}"));
        }
        let mut task = Task::parse(reservation, &Value::Null, 0)?;
        task.status = "active";
        active.insert(id, task);
    }
    let mut occupied = BTreeMap::new();
    for (&id, task) in tasks.iter().chain(&active) {
        if task.live() {
            pool.reserve(id, task, task.provider);
            if let Some(p) = task.provider {
                occupied.insert(p, id);
            }
        } else if task.files_only() {
            pool.own(id, task);
        }
    }

    let graph = graph(&tasks);
    let mut briefs = serde_json::Map::new();
    let mut reviews = Vec::new();
    let mut escalations = Vec::new();
    let mut blocked = Vec::new();
    let mut candidates = Vec::new();
    for (&id, task) in &tasks {
        let mut brief = task
            .brief(id, integration)
            .map_err(|e| format!("{id}: {e}"))?;
        let review = task.review(id, profile);
        brief["risk"] = review["risk"].clone();
        briefs.insert(id.to_owned(), brief);
        reviews.push(review);
        if task.done() {
            continue;
        }
        if let Some(action) = task.escalation(id) {
            escalations.push(action);
        }
        let waiting: Vec<_> = task
            .deps
            .iter()
            .filter(|&&d| !tasks.get(d).is_some_and(Task::done))
            .collect();
        if let Some(reason) = graph.invalid.get(id).copied().or_else(|| task.hold()) {
            blocked.push(json!({"id":id,"reason":reason,"waiting_for":waiting}));
        } else if !waiting.is_empty() {
            blocked.push(json!({"id":id,"reason":"dependencies","waiting_for":waiting}));
        } else {
            candidates.push(id);
        }
    }
    candidates.sort_by_key(|&id| {
        let task = &tasks[id];
        let cost = graph.remaining[id];
        (
            Reverse(if profile == "performance" { cost } else { 0 }),
            Reverse(task.priority),
            Reverse(cost),
            task.provider.is_none(),
            id,
        )
    });

    let mut ready = Vec::new();
    let mut assignments = BTreeMap::new();
    let mut opportunities = Vec::new();
    let mut pins = Counts::new();
    for p in candidates.iter().filter_map(|id| tasks[id].provider) {
        *pins.entry(p).or_default() += 1;
    }
    for id in candidates {
        let task = &tasks[id];
        if let Some(p) = task.provider {
            *pins.get_mut(p).unwrap() -= 1;
        }
        match pool.choose(task, &pins) {
            Ok(provider) => {
                if let Some(p) = provider {
                    if let Some((_, other)) = occupied.iter().find(|(&prior, _)| prior != p) {
                        opportunities.push(json!({"id":id,"provider":p,"alongside":other}));
                    }
                    occupied.entry(p).or_insert(id);
                }
                pool.reserve(id, task, provider);
                assignments.insert(id, provider);
                ready.push(id);
            }
            Err(mut detail) => {
                detail["id"] = json!(id);
                blocked.push(detail);
            }
        }
    }
    let reason = format!(
        "{} ready, {} held ({} slots total)",
        ready.len(),
        blocked.len(),
        limit
    );
    let mut output = json!({
        "ready":ready, "reason":reason, "integration_task":integration,
        "profile":profile, "max_parallel":limit, "max_retries":retries,
        "assignments":assignments,
        "cycles":graph.cycles, "critical_path":graph.critical_path,
        "remaining":graph.remaining, "integration_owner":integration.unwrap_or("integrator")
    });
    // Move the per-task payloads, avoiding a second serialization of each brief.
    output["briefs"] = Value::Object(briefs);
    output["reviews"] = Value::Array(reviews);
    output["blocked"] = Value::Array(blocked);
    output["escalations"] = Value::Array(escalations);
    output["cross_provider"] = Value::Array(opportunities);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason<'a>(plan: &'a Value, id: &str) -> &'a Value {
        &plan["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["id"] == id)
            .unwrap()["reason"]
    }

    #[test]
    fn profiles_change_budgets_without_weakening_review() {
        for (profile, slots, retries) in [
            ("balanced", 3, 1),
            ("quality", 2, 2),
            ("performance", 3, 1),
            ("conservation", 1, 0),
            ("custom", 3, 1),
        ] {
            let p = plan(&json!({"profile":profile,"tasks":[
                {"id":"a","risk":"routine"},{"id":"b","risk":"standard"},
                {"id":"c","risk":"high"},{"id":"d","risk":"critical"}
            ]}));
            assert_eq!(p["max_parallel"], slots);
            assert_eq!(p["max_retries"], retries);
            assert_eq!(
                p["reviews"][0]["design_check"].is_string(),
                profile == "quality"
            );
            for (i, r) in p["reviews"].as_array().unwrap().iter().enumerate() {
                assert_eq!(r["risk"], ["routine", "standard", "high", "critical"][i]);
                assert_eq!(r["pr_gate"]["current_branch_and_commit_review"], true);
                assert_eq!(r["fresh_context"], true);
                assert_eq!(r["permission_profile"], "read_only");
                assert_eq!(r["cloud"], false);
                assert_eq!(r["independent_reviews"], if i == 3 { 2 } else { 1 });
                assert!(r["evidence"].as_array().unwrap().len() >= 3);
                assert!(r.get("passed").is_none());
                if i >= 2 {
                    assert!(r["design_check"].is_string());
                }
            }
        }
        let p = plan(&json!({"profile":"custom","max_parallel":200,"max_retries":8,"tasks":[]}));
        assert_eq!(p["max_parallel"], 64);
        assert_eq!(p["max_retries"], 8);
    }

    #[test]
    fn graphical_work_is_local_and_requires_real_evidence_and_user_decisions() {
        for engine in ["blender", "godot"] {
            let p = plan(&json!({"tasks":[
                {"id":"art","task_kind":engine,"risk":"critical","references":["concept.png"],
                  "units":[{"id":"asset","files":["art/"],"visual":false,"risk":"routine",
                      "interaction_supported":false,"unavailable_checks":["Render device absent"]}]},
                {"id":"ship","task_kind":"integration","files":["scene"]}
            ]}));
            let b = &p["briefs"]["asset"];
            assert_eq!(b["visual_workflow"]["references"][0], "concept.png");
            assert_eq!(b["unavailable_checks"].as_array().unwrap().len(), 2);
            assert_eq!(b["cloud"], false);
            assert_eq!(p["briefs"]["ship"]["visual"], true);
            for r in p["reviews"].as_array().unwrap() {
                assert_eq!(r["risk"], "critical");
                assert_eq!(r["pr_gate"]["user_concept_approval"], true);
                assert_eq!(r["pr_gate"]["user_visual_signoff"], true);
                assert!(r.get("approved").is_none());
            }
        }
    }

    #[test]
    fn corrections_start_fresh_and_stalls_escalate_even_with_budget_left() {
        let p = plan(&json!({"max_retries":4, "max_parallel":4, "tasks":[
            {"id":"a","status":"changes_requested","attempts":1,"findings":["Missing edge case"]},
            {"id":"b","status":"failed","attempts":2,"stalled_corrections":1},
            {"id":"c","status":"stalled","files":["src"]},
            {"id":"d","files":["src/lib.rs"]},
            {"id":"e","status":"failed","attempts":5}
        ]}));
        assert_eq!(p["ready"], json!(["a"]));
        assert_eq!(p["briefs"]["a"]["fresh_context"], true);
        assert_eq!(p["briefs"]["a"]["findings"][0], "Missing edge case");
        assert!(p["briefs"]["a"]["correction"].is_string());
        assert_eq!(p["escalations"][0]["reason"], "stalled_correction");
        assert_eq!(p["escalations"][1]["reason"], "verify_worker");
        assert_eq!(p["escalations"][2]["reason"], "retries_exhausted");
        assert_eq!(reason(&p, "d"), "file_conflict");
    }

    #[test]
    fn review_scopes_do_not_grant_edit_or_cloud_authority() {
        let p = plan(&json!({"tasks":[{"id":"r","task_kind":"review","files":["src"]}]}));
        assert_eq!(p["briefs"]["r"]["permission_profile"], "read_only");
        assert_eq!(p["briefs"]["r"]["cloud"], false);
        assert_eq!(
            p["reviews"][0]["pr_gate"]["honor_existing_visual_decisions"],
            true
        );
    }

    #[test]
    fn flexible_work_leaves_scarce_seats_for_later_pins() {
        let p = plan(&json!({"provider_caps":{"claude":1,"codex":1},"tasks":[
            {"id":"a","priority":10},{"id":"b","provider":"claude"}
        ]}));
        assert_eq!(p["ready"], json!(["a", "b"]));
        assert_eq!(p["assignments"], json!({"a":"codex","b":"claude"}));
        assert_eq!(
            p["cross_provider"],
            json!([{"id":"b","provider":"claude","alongside":"a"}])
        );
    }

    #[test]
    fn compare_cycle_detection_with_reachability_for_all_three_node_graphs() {
        let ids = ["a", "b", "c"];
        for edges in 0..512 {
            let mut reachable = [[false; 3]; 3];
            let mut rows = Vec::new();
            for (i, row) in reachable.iter_mut().enumerate() {
                let mut deps = Vec::new();
                for (j, dep) in ids.iter().enumerate() {
                    row[j] = edges & (1 << (3 * i + j)) != 0;
                    if row[j] {
                        deps.push(dep);
                    }
                }
                rows.push(json!({"id":ids[i],"dependencies":deps}));
            }
            for k in 0..3 {
                for i in 0..3 {
                    for j in 0..3 {
                        reachable[i][j] |= reachable[i][k] && reachable[k][j];
                    }
                }
            }
            let (tasks, _) = decompose(&rows, 1).unwrap();
            let g = graph(&tasks);
            for (i, &id) in ids.iter().enumerate() {
                let cycle = reachable[i][i];
                let downstream = (0..3).any(|j| reachable[i][j] && reachable[j][j]);
                assert_eq!(g.invalid.get(id) == Some(&"cycle"), cycle, "{edges}: {id}");
                assert_eq!(g.remaining.contains_key(id), !downstream, "{edges}: {id}");
            }
        }
    }

    #[test]
    fn deep_graph_has_a_deterministic_critical_path() {
        let mut tasks = Vec::new();
        for i in 0..512 {
            let mut row = json!({"id":i.to_string(),"files":[format!("src/{i}")]});
            if i > 0 {
                row["dependencies"] = json!([(i - 1).to_string()]);
            }
            tasks.push(row);
        }
        let input = json!({"tasks":tasks});
        let start = std::time::Instant::now();
        let p = plan(&input);
        eprintln!("512-task chain, plan only: {:?}", start.elapsed());
        assert_eq!(p["ready"], json!(["0"]));
        assert_eq!(p["critical_path"].as_array().unwrap().len(), 512);
        assert_eq!(p["remaining"]["0"], 512);
        assert_eq!(p, plan(&input));
    }

    #[test]
    fn group_fans_out_and_dependents_wait_for_all_outputs() {
        let mut input = json!({"tasks":[
            {"id":"base","status":"done"},
            {"id":"goal","objective":"Add export","inputs":"schema","dependencies":["base"],
             "boundaries":["Keep compatibility"],"checks":"Run export tests",
             "units":[
                {"id":"lib","objective":"Implement export","files":["./lib/"],"acceptance":"Valid output"},
                {"id":"tests","objective":"Cover public API","files":["tests"],"expected_outputs":"Cases"}
             ]},
            {"id":"check","dependencies":["goal","lib"]}
        ]});
        let p = plan(&input);
        assert_eq!(p["ready"], json!(["lib", "tests"]));
        let b = &p["briefs"]["lib"];
        assert_eq!(b["group"], "goal");
        assert_eq!(b["inputs"], json!(["schema", "Add export"]));
        assert_eq!(b["boundaries"][0], "Keep compatibility");
        assert_eq!(b["acceptance"], json!(["Valid output"]));
        assert_eq!(b["checks"], json!(["Run export tests"]));
        assert_eq!(b["files"], json!(["lib"]));
        assert_eq!(b["dependencies"], json!(["base"]));
        assert_eq!(p["briefs"]["tests"]["expected_outputs"], json!(["Cases"]));
        assert_eq!(
            p["briefs"]["check"]["dependencies"],
            json!(["lib", "tests"])
        );
        input["tasks"][1]["units"][0]["status"] = json!("completed");
        input["tasks"][1]["units"][1]["status"] = json!("done");
        assert_eq!(plan(&input)["ready"], json!(["check"]));
        input["tasks"][1]["unavailable_checks"] = json!(["No export tool"]);
        let p = plan(&input);
        assert_eq!(p["ready"], json!([]));
        assert_eq!(reason(&p, "lib"), "unavailable_checks");
        assert_eq!(reason(&p, "check"), "dependencies");
    }

    #[test]
    fn invalid_inputs_cannot_reserve_or_duplicate_work() {
        for input in [
            json!({"tasks":[{"id":"x","units":[{"id":"x"}]}]}),
            json!({"tasks":[{"id":"x","units":[]}]}),
            json!({"tasks":[{"id":"x","dependencies":"wrong"}]}),
            json!({"tasks":[{"id":"x"}],"active":[{"id":"x"}]}),
            json!({"tasks":[{"id":"x","resources":{"gpu":-1}}]}),
            json!({"tasks":[{"id":"x"},{"id":"x"}]}),
            json!({"tasks":[{"id":"x"}],"provider_caps":{"other":1}}),
        ] {
            let p = plan(&input);
            assert_eq!(p["ready"], json!([]));
            assert_eq!(p["blocked"][0]["reason"], "invalid_input");
        }
    }

    #[test]
    fn replay_council_191_195() {
        fn status(input: &mut Value, ids: &[&str], state: &str) {
            let rows = input["tasks"].as_array_mut().unwrap();
            for &id in ids {
                let row = rows.iter_mut().find(|t| t["id"] == id).unwrap();
                row["status"] = json!(state);
            }
        }
        fn snapshot(label: &str, input: &Value) -> Value {
            let start = std::time::Instant::now();
            let p = plan(input);
            let elapsed = start.elapsed();
            let blocked: BTreeMap<_, _> = p["blocked"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| (b["id"].as_str().unwrap(), &b["reason"]))
                .collect();
            eprintln!(
                "{label} plan={elapsed:?} ready={} blocked={} path={}",
                p["ready"],
                json!(blocked),
                p["critical_path"]
            );
            assert_eq!(p["cycles"], json!([]));
            assert_eq!(p["integration_owner"], "191");
            assert_eq!(p["integration_task"], "191");
            p
        }

        // The five IDs below denote versioned inputs, not authority to relaunch
        // their producers. T191 owns wiring, adapter assembly and the final join.
        let inputs = ["191-wiring", "192", "193", "194", "195"];
        let mut workload = json!({
            "max_parallel":5, "max_retries":0, "provider_caps":{"codex":5},
            "resource_caps":{"local_benchmark":1},
            "tasks":[
                {"id":"191-wiring","provider":"codex","risk":"critical",
                 "objective":"Wire Rust launches and the native bridge",
                 "files":["src-tauri/src/backends/","src-tauri/src/orchestration/mod.rs","src/lib/api.svelte.ts","src/lib/devmock.ts"]},
                {"id":"192","provider":"codex","objective":"Route pure policy","files":["src-tauri/src/orchestration/policy.rs"]},
                {"id":"193","provider":"codex","objective":"Plan dependency waves","files":["src-tauri/src/orchestration/planner.rs"]},
                {"id":"194","provider":"codex","objective":"Produce offline benchmark harness",
                 "files":["src-tauri/src/orchestration/bench.rs","scripts/orchestration-bench/"]},
                {"id":"195","provider":"codex","objective":"Build the Svelte controls",
                 "files":["src/lib/orchestration.ts","src/lib/WorkerModel.svelte","src/views/Settings.svelte"]},
                {"id":"policy-test","dependencies":["192"],"objective":"Test the exact policy module offline"},
                {"id":"planner-test","dependencies":["193"],"objective":"Test the exact planner module offline"},
                {"id":"bench-rs","dependencies":["194"],"objective":"Compile and test bench.rs offline","resources":{"local_benchmark":1}},
                {"id":"ui-contract","dependencies":["191-wiring","195"],"objective":"Test Svelte IPC shapes against the native bridge including optional fields"},
                {"id":"adapter-build","dependencies":["191-wiring","192","194"],"risk":"critical",
                 "objective":"T191 builds CLI adapters offline and checks budget guards",
                 "files":["src-tauri/src/backends/codex.rs","src-tauri/src/backends/claude.rs"]},
                {"id":"handoffs","dependencies":inputs,"status":"waiting","objective":"Confirm individual handoffs on exact revisions"},
                {"id":"191","task_kind":"integration","risk":"critical","files":["src-tauri/src/","src/"],
                 "objective":"T191 alone integrates approved inputs, builds and freezes the final SHA"},
                {"id":"approved-path","dependencies":["191"],"status":"waiting",
                 "objective":"Require approved signed-in local path and shared eight-turn budget before dispatch"},
                {"id":"local-claude","dependencies":["approved-path"],"provider":"claude","resources":{"local_benchmark":1},
                 "objective":"Validate Claude adapter on frozen SHA","acceptance":"At most four short included turns, no extras or Fable"},
                {"id":"local-codex","dependencies":["approved-path"],"provider":"codex","resources":{"local_benchmark":1},
                 "objective":"Validate Codex adapter on frozen SHA","acceptance":"At most four short included turns, no extras or Fable"},
                {"id":"ui-interaction","dependencies":["191"],"objective":"Exercise real controls on the integrated build"},
                {"id":"review","task_kind":"review","risk":"critical",
                 "dependencies":["ui-interaction","local-claude","local-codex"],
                 "objective":"Independently review the exact final SHA and actual validation evidence"}
            ]
        });
        let initial = snapshot("initial", &workload);
        assert_eq!(initial["ready"], json!(inputs));
        assert_eq!(
            initial["critical_path"],
            json!([
                "191-wiring",
                "adapter-build",
                "191",
                "approved-path",
                "local-claude",
                "review"
            ])
        );
        assert_eq!(initial["blocked"].as_array().unwrap().len(), 12);
        status(&mut workload, &inputs, "running");
        assert_eq!(snapshot("five live", &workload)["ready"], json!([]));

        status(&mut workload, &["194"], "done");
        assert_eq!(
            snapshot("194 available", &workload)["ready"],
            json!(["bench-rs"])
        );
        status(&mut workload, &inputs, "done");
        let available = snapshot("inputs available", &workload);
        assert_eq!(
            available["ready"],
            json!([
                "adapter-build",
                "bench-rs",
                "planner-test",
                "policy-test",
                "ui-contract"
            ])
        );
        status(
            &mut workload,
            &["bench-rs", "policy-test", "planner-test"],
            "done",
        );
        workload["max_parallel"] = json!(2);
        let current = snapshot("current", &workload);
        assert_eq!(current["ready"], json!(["adapter-build", "ui-contract"]));
        assert_eq!(
            current["critical_path"],
            json!([
                "adapter-build",
                "191",
                "approved-path",
                "local-claude",
                "review"
            ])
        );
        assert_eq!(current["blocked"].as_array().unwrap().len(), 7);
        for id in ["local-claude", "local-codex", "ui-interaction", "review"] {
            assert_eq!(reason(&current, id), "dependencies");
        }
        assert_eq!(reason(&current, "handoffs"), "status_hold");
        assert_eq!(reason(&current, "191"), "dependencies");
        assert_eq!(reason(&current, "approved-path"), "status_hold");
        let mut busy = workload.clone();
        busy["active"] =
            json!([{"id":"191-live","provider":"codex","files":["./src-tauri/src/backends/**"]}]);
        let p = snapshot("wiring reserved", &busy);
        assert_eq!(p["ready"], json!(["ui-contract"]));
        assert_eq!(reason(&p, "adapter-build"), "file_conflict");

        // Counterfactual snapshots only. No approval, launch or verdict occurs.
        status(
            &mut workload,
            &["adapter-build", "ui-contract", "handoffs"],
            "done",
        );
        assert_eq!(
            snapshot("after handoffs", &workload)["ready"],
            json!(["191"])
        );
        status(&mut workload, &["191"], "done");
        assert_eq!(
            snapshot("frozen head", &workload)["ready"],
            json!(["ui-interaction"])
        );
        status(&mut workload, &["approved-path"], "done");
        workload["provider_caps"] = json!({"claude":1,"codex":1});
        let p = snapshot("if authorized", &workload);
        assert_eq!(p["ready"], json!(["local-claude", "ui-interaction"]));
        assert_eq!(reason(&p, "local-codex"), "resource_limit");
        status(&mut workload, &["local-claude"], "running");
        assert_eq!(reason(&plan(&workload), "local-codex"), "resource_limit");
        status(&mut workload, &["local-claude", "ui-interaction"], "done");
        assert_eq!(plan(&workload)["ready"], json!(["local-codex"]));
        status(&mut workload, &["local-codex"], "done");
        let p = snapshot("evidence collected", &workload);
        assert_eq!(p["ready"], json!(["review"]));
        let review = p["reviews"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "review")
            .unwrap();
        assert_eq!(review["risk"], "critical");
        assert_eq!(review["independent_reviews"], 2);
        assert_eq!(review["cloud"], false);
        assert_eq!(review["fresh_context"], true);
        assert_eq!(review["permission_profile"], "read_only");
        assert_eq!(review["pr_gate"]["current_branch_and_commit_review"], true);
    }

    #[test]
    fn final_checks_consume_the_join_without_hiding_real_cycles() {
        let mut input = json!({"tasks":[
            {"id":"work","files":["src"]},
            {"id":"join","task_kind":"integration","files":["src"]},
            {"id":"exercise","dependencies":["join"]},
            {"id":"review","task_kind":"review","dependencies":["exercise"]}
        ]});
        let p = plan(&input);
        assert_eq!(
            p["critical_path"],
            json!(["work", "join", "exercise", "review"])
        );
        assert_eq!(p["briefs"]["join"]["dependencies"], json!(["work"]));
        input["tasks"][1]["dependencies"] = json!(["review"]);
        assert_eq!(reason(&plan(&input), "join"), "cycle");
        input["tasks"][1]["dependencies"] = json!([]);
        input["tasks"][2]["files"] = json!(["src"]);
        assert_eq!(reason(&plan(&input), "join"), "cycle");
    }

    #[test]
    fn longest_unfinished_chain_and_one_integration_owner() {
        let mut input = json!({"max_parallel":1, "tasks":[
            {"id":"ship","task_kind":"integration"},
            {"id":"short","priority":1},
            {"id":"root","dependencies":["base"]},
            {"id":"base","status":"done","estimate":90},
            {"id":"tail","dependencies":["root"],"estimate":4}
        ]});
        let p = plan(&input);
        assert_eq!(p["critical_path"], json!(["root", "tail", "ship"]));
        assert_eq!(p["remaining"]["root"], 6);
        assert_eq!(p["integration_owner"], "ship");
        assert_eq!(p["ready"], json!(["short"]));
        assert_eq!(reason(&p, "ship"), "dependencies");
        input["profile"] = json!("performance");
        let p = plan(&input);
        assert_eq!(p["ready"], json!(["root"]));
        input["tasks"].as_array_mut().unwrap().reverse();
        assert_eq!(plan(&input), p);
        input["tasks"][0]["task_kind"] = json!("integration");
        assert_eq!(plan(&input)["blocked"][0]["reason"], "invalid_input");
    }

    #[test]
    fn isolate_cycles_missing_dependencies_and_descendants() {
        let p = plan(&json!({"tasks":[
            {"id":"a","dependencies":["b","c"]}, {"id":"b","dependencies":["a","b"]},
            {"id":"c","dependencies":["b"]}, {"id":"d","dependencies":["c"]},
            {"id":"e","dependencies":["e"]}, {"id":"f","dependencies":["missing"]},
            {"id":"g"}
        ]}));
        assert_eq!(p["ready"], json!(["g"]));
        assert_eq!(p["cycles"].as_array().unwrap().len(), 2);
        assert!(p["cycles"]
            .as_array()
            .unwrap()
            .contains(&json!(["a", "b", "c"])));
        assert_eq!(reason(&p, "e"), "cycle");
        assert_eq!(reason(&p, "d"), "invalid_dependency");
        assert_eq!(reason(&p, "f"), "missing_dependency");
        assert_eq!(p["critical_path"], json!(["g"]));
    }

    #[test]
    fn normalized_tree_claims_apply_to_active_and_new_workers() {
        let p = plan(
            &json!({"max_parallel":6, "active":[{"id":"live","files":["./src//model/**"]}],
            "tasks":[{"id":"a","files":["src/tmp/../model/pos.rs"]},
            {"id":"b","files":["src/model2/pos.rs"]},{"id":"c","files":["src\\model2\\"]},
            {"id":"d","files":["src/model2/./pos.rs"]},{"id":"e","files":["."]}]}),
        );
        assert_eq!(p["ready"], json!(["b"]));
        for id in ["a", "c", "d", "e"] {
            assert_eq!(reason(&p, id), "file_conflict");
        }
        for path in ["../escape", "a/../../b", "/root", "C:\\dir", "src/*.rs", ""] {
            let p = plan(&json!({"tasks":[{"id":"x","files":[path]}]}));
            assert_eq!(p["blocked"][0]["reason"], "invalid_input");
        }
    }

    #[test]
    fn live_slots_and_named_resources_are_charged_first() {
        let p = plan(&json!({"max_parallel":4,"resource_caps":{"cpu":3},
            "active":[{"id":"other","resources":{"cpu":2}}],
            "tasks":[{"id":"work","status":"working","resources":{"gpu":1}},
                {"id":"a","resources":{"cpu":2}},{"id":"b","resources":{"gpu":1}},
                {"id":"c","resources":{"cpu":1}},{"id":"d","resources":{"cpu":1}},
                {"id":"e"},{"id":"f"}]}));
        assert_eq!(p["ready"], json!(["c", "e"]));
        for id in ["a", "b", "d"] {
            assert_eq!(reason(&p, id), "resource_limit");
        }
        assert_eq!(reason(&p, "work"), "active");
        assert_eq!(reason(&p, "f"), "parallel_limit");
        assert_eq!(
            plan(&json!({"max_parallel":0,"tasks":[{"id":"x"}]}))["ready"],
            json!([])
        );
    }

    #[test]
    fn a_files_only_reservation_uses_no_slot() {
        let p = plan(&json!({"max_parallel":1,"provider_caps":{"claude":1},"tasks":[
            {"id":"quiet","status":"reserved","provider":"claude","files":["src/a"]},
            {"id":"other","provider":"claude","files":["src/b"]}]}));
        assert_eq!(p["ready"], json!(["other"]));
        assert_eq!(reason(&p, "quiet"), "verify_worker");
        let p = plan(&json!({"max_parallel":1,"tasks":[
            {"id":"quiet","status":"reserved","files":["src/a"]},
            {"id":"same","files":["src/a/b"]}]}));
        assert_eq!(reason(&p, "same"), "file_conflict");
    }

    #[test]
    fn cross_provider_placement_never_switches_pinned_work() {
        let mut input = json!({"max_parallel":5,"provider_caps":{"claude":1,"codex":1},
            "active":[{"id":"live","provider":"codex"}],
            "tasks":[{"id":"pin","provider":"codex"},{"id":"free"},{"id":"wait"}]});
        let p = plan(&input);
        assert_eq!(p["assignments"], json!({"free":"claude"}));
        assert_eq!(p["cross_provider"][0]["alongside"], "live");
        assert_eq!(reason(&p, "pin"), "provider_limit");
        assert_eq!(reason(&p, "wait"), "provider_limit");
        input["active"][0]["provider"] = Value::Null;
        assert_eq!(plan(&input)["ready"], json!([]));
        input["provider_caps"] = json!({});
        assert_eq!(plan(&input)["ready"], json!([]));
    }

    #[test]
    fn retry_budget_is_in_addition_to_the_initial_attempt() {
        let mut input = json!({"max_retries":1, "tasks":[
            {"id":"first","status":"failed","attempts":1},
            {"id":"second","status":"failed","attempts":2},
            {"id":"live","status":"uncertain"},
            {"id":"local","status":"changes_requested","max_retries":0}
        ]});
        let p = plan(&input);
        assert_eq!(p["ready"], json!(["first"]));
        assert_eq!(reason(&p, "second"), "retries_exhausted");
        assert_eq!(reason(&p, "local"), "retries_exhausted");
        assert_eq!(reason(&p, "live"), "verify_worker");
        input["max_retries"] = json!(0);
        assert_eq!(plan(&input)["ready"], json!([]));
    }
}
