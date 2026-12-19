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
            if !matches!(row["status"].as_str(), None | Some("pending"))
                || row["task_kind"] == "integration"
                || ["files", "provider", "resources", "attempts", "max_retries"]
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
            let mut task = Task::parse(raw, retries).map_err(|e| format!("{id}: {e}"))?;
            task.parent = parent;
            task.deps.extend(
                list(&parent["dependencies"])?
                    .iter()
                    .map(name)
                    .collect::<Result<Vec<_>, _>>()?,
            );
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
        let deps = tasks
            .keys()
            .copied()
            .filter(|&id| id != owner)
            .collect::<Vec<_>>();
        tasks.get_mut(owner).unwrap().deps.extend(deps);
    }
    Ok((tasks, integration))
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
}

impl<'a> Task<'a> {
    fn parse(raw: &'a Value, retries: u64) -> Result<Self, String> {
        let deps = list(&raw["dependencies"])?
            .iter()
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
        Ok(Self {
            raw,
            parent: &Value::Null,
            deps,
            files,
            provider,
            status,
            priority,
            resources: counts(&raw["resources"])?,
            estimate: number(&raw["estimate"], 1)?.max(1),
            attempts: number(&raw["attempts"], 0)?,
            retries: number(&raw["max_retries"], retries)?.min(retries),
        })
    }

    fn done(&self) -> bool {
        matches!(self.status, "done" | "completed" | "succeeded") && !self.has_gaps()
    }

    fn has_gaps(&self) -> bool {
        [self.raw, self.parent].iter().any(|v| {
            let gaps = &v["unavailable_checks"];
            !gaps.is_null() && !gaps.as_array().is_some_and(Vec::is_empty)
        }) || self.raw["interaction_supported"] == false
    }

    fn context(&self, key: &str) -> Result<Vec<&'a str>, String> {
        let mut fields = text(&self.parent[key])?;
        fields.extend(text(&self.raw[key])?);
        Ok(fields)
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
        boundaries.push(if self.files.is_empty() {
            "Read only. No writes."
        } else {
            "Write only within the listed paths in your own worktree."
        });
        if owner != Some(id) {
            boundaries.push("Hand off integration to the single owner.");
        }
        let mut outputs = self.context("expected_outputs")?;
        if outputs.is_empty() {
            outputs.push(if self.files.is_empty() {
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
        Ok(json!({
            "id":id, "group":self.parent["id"], "objective":objective,
            "inputs":inputs, "boundaries":boundaries, "files":self.files,
            "expected_outputs":outputs, "acceptance":acceptance, "checks":checks,
            "dependencies":self.deps, "resources":self.resources,
            "integration_owner":owner.unwrap_or("integrator"),
            "fresh_context":true, "max_retries":self.retries
        }))
    }

    fn live(&self) -> bool {
        matches!(
            self.status,
            "working" | "running" | "active" | "in_progress" | "stalled" | "uncertain"
        )
    }

    fn hold(&self) -> Option<&'static str> {
        match self.status {
            "done" | "completed" | "succeeded" if self.has_gaps() => Some("unavailable_checks"),
            "stalled" | "uncertain" => Some("verify_worker"),
            _ if self.live() => Some("active"),
            "pending" | "queued" | "ready" | "failed" | "changes_requested" => {
                let retry = matches!(self.status, "failed" | "changes_requested");
                if self.attempts.max(u64::from(retry)) > self.retries {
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
        for file in &task.files {
            self.owners.push((id, file));
        }
    }

    fn choose(&self, task: &Task<'a>) -> Result<Option<&'a str>, Value> {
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
            .max_by_key(|&(&p, &free)| (free, Reverse(p)))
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
        let mut task = Task::parse(reservation, 0)?;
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
        }
    }

    let graph = graph(&tasks);
    let mut briefs = BTreeMap::new();
    let mut blocked = Vec::new();
    let mut candidates = Vec::new();
    for (&id, task) in &tasks {
        briefs.insert(
            id,
            task.brief(id, integration)
                .map_err(|e| format!("{id}: {e}"))?,
        );
        if task.done() {
            continue;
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
    for id in candidates {
        let task = &tasks[id];
        match pool.choose(task) {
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
    Ok(json!({
        "ready":ready, "blocked":blocked, "reviews":[], "reason":reason, "briefs":briefs,
        "profile":profile, "max_parallel":limit, "max_retries":retries,
        "assignments":assignments, "cross_provider":opportunities,
        "cycles":graph.cycles, "critical_path":graph.critical_path,
        "remaining":graph.remaining, "integration_owner":integration.unwrap_or("integrator")
    }))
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
