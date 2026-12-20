//! Pure subscription routing. See docs/orchestration-policy.md for the
//! registry trust boundary, optional inputs and prediction units.

use serde_json::{json, Value};

type Check<T> = Result<T, &'static str>;

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn strings(value: &Value) -> Check<Vec<&str>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    value
        .as_array()
        .ok_or("expected a list")?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .ok_or("invalid list entry")
        })
        .collect()
}

fn percent(value: &Value, default: u64) -> Check<u64> {
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_u64()
        .filter(|n| *n <= 100)
        .ok_or("invalid percentage")
}

#[derive(Default)]
struct Choice<'a> {
    value: &'a str,
    pinned: bool,
}

impl<'a> Choice<'a> {
    fn merge(&mut self, value: &'a str, pin: bool) -> Check<()> {
        if self.pinned {
            if pin && self.value != value {
                return Err("conflicting pins");
            }
        } else {
            self.value = value;
            self.pinned = pin;
        }
        Ok(())
    }

    fn permits(&self, value: &str) -> bool {
        !self.pinned || self.value == value
    }
}

#[derive(Default)]
struct Policy<'a> {
    profile: &'a str,
    provider: Choice<'a>,
    model: Choice<'a>,
    effort: Choice<'a>,
    speed: Choice<'a>,
    preferred: Vec<&'a str>,
    fallbacks: Vec<&'a str>,
    denied: Vec<&'a str>,
    allowed: Vec<Vec<&'a str>>,
    required: Vec<&'a str>,
    min_quality: u64,
    reserve: u64,
    weekly_reserve: u64,
    tolerance: u64,
    cross_review: &'a str,
}

impl<'a> Policy<'a> {
    fn resolve(input: &'a Value) -> Check<Self> {
        let scopes = &input["scopes"];
        if !input.is_object() || !(scopes.is_null() || scopes.is_object()) {
            return Err("invalid request or scopes");
        }
        let mut p = Self {
            profile: "balanced",
            cross_review: "prefer",
            ..Self::default()
        };
        // The flat request is the default task layer. The caller selects the
        // applicable scope objects, never a second registry or usage snapshot.
        for layer in [
            &scopes["global"],
            &scopes["provider"],
            &scopes["project"],
            &scopes["role"],
            &scopes["agent"],
            input,
            &scopes["task"],
            &scopes["stage"],
        ] {
            if !layer.is_null() {
                p.merge(layer)?;
            }
        }

        let (floor, reserve, tolerance) = match p.profile {
            "balanced" => (60, 5, 10),
            "quality" => (80, 5, 10),
            "performance" => (60, 2, 0),
            "conservation" => (60, 15, 35),
            "custom" => {
                let c = &input["custom"];
                if !c.is_null() && !c.is_object() {
                    return Err("invalid custom profile");
                }
                (
                    percent(&c["min_quality"], 60)?,
                    percent(&c["reserve_pct"], 5)?,
                    percent(&c["time_tolerance_pct"], 10)?,
                )
            }
            _ => return Err("unknown profile"),
        };
        p.min_quality = p.min_quality.max(floor);
        p.reserve = p.reserve.max(reserve);
        p.weekly_reserve = p.weekly_reserve.max(if p.profile == "custom" {
            percent(&input["custom"]["weekly_reserve_pct"], reserve)?
        } else {
            reserve
        });
        p.tolerance = if input["blocking"] == true {
            0
        } else {
            tolerance
        };
        Ok(p)
    }

    fn merge(&mut self, layer: &'a Value) -> Check<()> {
        if !layer.is_object() {
            return Err("invalid scope");
        }
        let pin = match &layer["pinned"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => return Err("invalid pinned flag"),
        };
        let mut specified = false;
        for (key, choice) in [
            ("provider", &mut self.provider),
            ("model", &mut self.model),
            ("effort", &mut self.effort),
            ("speed", &mut self.speed),
        ] {
            if !layer[key].is_null() {
                let value = layer[key].as_str().ok_or("invalid selector")?;
                if !matches!(value, "" | "auto") {
                    choice.merge(value, pin)?;
                    specified = true;
                }
            }
        }
        if pin && !specified {
            return Err("pin has no target");
        }
        if !layer["profile"].is_null() {
            self.profile = layer["profile"].as_str().ok_or("invalid profile")?;
        }
        for (key, list) in [
            ("preferred", &mut self.preferred),
            ("fallbacks", &mut self.fallbacks),
        ] {
            if !layer[key].is_null() {
                *list = strings(&layer[key])?;
            }
        }
        self.denied.extend(strings(&layer["denied"])?);
        self.required
            .extend(strings(&layer["required_capabilities"])?);
        if !layer["allowed"].is_null() {
            self.allowed.push(strings(&layer["allowed"])?);
        }
        self.min_quality = self.min_quality.max(percent(&layer["min_quality"], 0)?);
        self.reserve = self.reserve.max(percent(&layer["reserve_pct"], 0)?);
        self.weekly_reserve = self
            .weekly_reserve
            .max(percent(&layer["weekly_reserve_pct"], 0)?);
        if !layer["cross_provider_review"].is_null() {
            let mode = string(&layer["cross_provider_review"]);
            if !matches!(mode, "off" | "prefer" | "require") {
                return Err("invalid review policy");
            }
            if self.cross_review != "require" {
                self.cross_review = mode;
            }
        }
        Ok(())
    }
}

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn level(value: &Value) -> Check<u64> {
    match value {
        Value::Null => Ok(1),
        Value::Number(_) => value
            .as_u64()
            .filter(|n| *n <= 3)
            .ok_or("invalid task level"),
        _ => match string(value) {
            "low" | "simple" | "trivial" => Ok(0),
            "medium" | "moderate" | "normal" => Ok(1),
            "high" | "complex" => Ok(2),
            "critical" | "very_high" => Ok(3),
            _ => Err("invalid task level"),
        },
    }
}

struct Task<'a> {
    kind: &'a str,
    stage: &'a str,
    visual: bool,
    review: bool,
    author: &'a str,
    risk: u64,
    context: u64,
    floor: u64,
    min_effort: usize,
    session: &'a str,
}

impl<'a> Task<'a> {
    fn parse(input: &'a Value, policy: &Policy) -> Check<Self> {
        if ["stage", "role", "task_kind", "author_provider"]
            .iter()
            .any(|k| !input[*k].is_null() && !input[*k].is_string())
            || ["blocking", "visual"]
                .iter()
                .any(|k| !input[*k].is_null() && !input[*k].is_boolean())
        {
            return Err("invalid task fields");
        }
        let kind = string(&input["task_kind"]);
        let stage = string(&input["stage"]);
        let role = string(&input["role"]);
        let review = matches!(stage, "review" | "independent_review" | "final_review")
            || matches!(role, "reviewer" | "review")
            || matches!(kind, "review" | "code_review");
        let risk = level(&input["risk"])?;
        let complex = level(&input["complexity"])? >= 2;
        let demanding = complex
            || risk >= 2
            || matches!(kind, "architecture" | "graphics" | "complex_engineering")
            || matches!(role, "coordinator" | "lead")
            || stage == "final_review";
        let light = matches!(kind, "extraction" | "transformation") && !review;
        let floor = policy.min_quality.max(if risk == 3 {
            90
        } else if demanding {
            80
        } else if review {
            70
        } else {
            60
        });
        let min_effort = if risk >= 2 || stage == "final_review" {
            2
        } else if light && !demanding {
            0
        } else {
            1
        };
        let author = string(&input["author_provider"]);
        if review && policy.cross_review == "require" && !matches!(author, "claude" | "codex") {
            return Err("independent review needs author_provider");
        }
        let context = match &input["context_tokens"] {
            Value::Null => 0,
            v => v.as_u64().ok_or("invalid context requirement")?,
        };
        Ok(Self {
            kind,
            stage,
            review,
            author,
            risk,
            context,
            floor,
            min_effort,
            visual: input["visual"] == true || matches!(kind, "visual_qa" | "graphics"),
            session: string(&input["session_model"]),
        })
    }
}

// A registry row represents one exact model ID on the selected account.
// Never infer availability or a subscription entitlement from a display name.
fn check_registry(model: &Value, provider: &str, id: &str) -> Check<()> {
    if !matches!(provider, "claude" | "codex") || id.trim().is_empty() || id == "auto" {
        return Err("invalid registry identity");
    }
    if model["available"] != true
        || ["verified", "account_available", "subscription_included"]
            .iter()
            .any(|key| model.get(*key).is_some_and(|v| v != true))
    {
        return Err("unverified or unavailable on account");
    }
    if id.to_ascii_lowercase().contains("fable") || model["fable"] == true {
        return Err("Fable requires separate operator authorization");
    }
    if [
        "paid",
        "requires_credits",
        "extra_usage",
        "requires_extra_usage",
    ]
    .iter()
    .any(|key| model.get(*key).is_some_and(|v| v != false))
        || model.get("billing").is_some_and(|v| v != "subscription")
    {
        return Err("outside subscription");
    }
    Ok(())
}

fn task_fit(model: &Value, task: &Task, p: &Policy) -> Check<u64> {
    let capabilities = strings(&model["capabilities"])?;
    let has = |name: &str| capabilities.contains(&name);
    if !p.required.iter().all(|s| has(s)) {
        return Err("missing required capability");
    }
    if task.visual && !has("vision") && !has("visual") && !has("visual_qa") {
        return Err("visual input unsupported");
    }
    if task.review && !has("review") && !has("code_review") {
        return Err("review unsupported");
    }
    let coding = has("coding") || has("code") || has("engineering") || has("complex_engineering");
    let fits = match task.kind {
        "" | "general" | "review" | "code_review" | "visual_qa" => true,
        "coding" | "code" | "engineering" | "implementation" => coding,
        "tests" | "testing" | "test" => coding || has("testing") || has("tests") || has("test"),
        "complex_engineering" => coding && (has("complex") || has("complex_engineering")),
        other => has(other),
    };
    if !fits {
        return Err("task capability unsupported");
    }
    let advanced = [
        "architecture",
        "complex",
        "complex_engineering",
        "graphics",
        "leadership",
    ]
    .iter()
    .any(|cap| has(cap));
    let quality = percent(&model["quality"], if advanced { 90 } else { 70 })?;
    if quality < task.floor {
        return Err("below quality floor");
    }
    Ok(quality)
}

fn choose_effort<'a>(model: &Value, task: &Task, p: &Policy<'a>) -> Check<&'a str> {
    let supported = strings(&model["efforts"])?;
    let allowed = &EFFORTS[task.min_effort..];
    if allowed.contains(&p.effort.value) && supported.contains(&p.effort.value) {
        return Ok(p.effort.value);
    }
    if p.effort.pinned {
        return Err("pinned effort unsupported or below floor");
    }
    if task.risk == 3 && supported.contains(&"xhigh") {
        return Ok("xhigh");
    }
    allowed
        .iter()
        .copied()
        .find(|e| supported.contains(e))
        .ok_or("no qualifying effort")
}

fn choose_speed(model: &Value, provider: &str, p: &Policy) -> Check<&'static str> {
    let supported = strings(&model["speeds"])?;
    if p.speed.value == "fast" {
        if provider == "claude" || model["fast_included"] != true {
            return Err("fast requires credits or lacks subscription confirmation");
        }
        if supported.contains(&"fast") {
            return Ok("fast");
        }
    }
    if !p.speed.permits("standard") || !supported.contains(&"standard") {
        return Err("unsupported speed");
    }
    Ok("standard")
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    id: &'a str,
    provider: &'a str,
    effort: &'a str,
    speed: &'a str,
    quality: u64,
    window: u64,
}

fn qualify<'a>(model: &'a Value, task: &Task, p: &Policy<'a>) -> Check<Candidate<'a>> {
    let id = string(&model["id"]);
    let provider = string(&model["provider"]);
    if !p.model.permits(id) || !p.provider.permits(provider) {
        return Err("excluded by pin");
    }
    check_registry(model, provider, id)?;
    if !p.model.pinned
        && (model["legacy"] == true || model["current"] == false || model["auto"] == false)
    {
        return Err("not eligible for automatic selection");
    }
    if p.denied.contains(&id) || p.allowed.iter().any(|list| !list.contains(&id)) {
        return Err("excluded by scope");
    }
    if task.review && p.cross_review == "require" && provider == task.author {
        return Err("cross-provider review required");
    }
    let window = model["context_window"].as_u64().unwrap_or_default();
    if task.context > window {
        return Err("insufficient context window");
    }
    Ok(Candidate {
        id,
        provider,
        window,
        quality: task_fit(model, task, p)?,
        effort: choose_effort(model, task, p)?,
        speed: choose_speed(model, provider, p)?,
    })
}

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

struct Prediction {
    elapsed: u64,
    risk: u64,
    samples: u64,
    pressure: u64,
    switch: u64,
}

// A quick initial answer is not a quick acceptance. Count verification,
// rework and failed attempts. Ignore measurements of a different operation.
fn predict(model: &Value, c: &Candidate, task: &Task, history: &[Value]) -> Prediction {
    let mut total = 0u128;
    let mut samples = 0u64;
    for row in history {
        if row["model"] != c.id
            || [
                ("provider", c.provider),
                ("task_kind", task.kind),
                ("stage", task.stage),
                ("effort", c.effort),
                ("speed", c.speed),
            ]
            .iter()
            .any(|(key, expected)| !row[*key].is_null() && row[*key] != *expected)
        {
            continue;
        }
        let Some(first) = row["elapsed_ms"].as_u64().filter(|n| (1..=DAY).contains(n)) else {
            continue;
        };
        let pass = first + row["verification_ms"].as_u64().unwrap_or(0).min(DAY);
        let cycles =
            row["corrections"].as_u64().unwrap_or(0).min(100) + u64::from(row["accepted"] == false);
        let correction = row["correction_ms"].as_u64().unwrap_or(pass).min(DAY);
        total += u128::from(pass + cycles * correction);
        samples += 1;
    }
    let base = if samples > 0 {
        (total / u128::from(samples)) as u64
    } else {
        let default_ms = match c.effort {
            "low" => 30_000,
            "medium" => 60_000,
            "high" => 90_000,
            _ => 120_000,
        };
        model["estimated_ms"]
            .as_u64()
            .filter(|n| (1..=DAY).contains(n))
            .unwrap_or(default_ms)
    };
    let occupancy = (u128::from(task.context) * 100 / u128::from(c.window.max(1))) as u64;
    let pressure = base * occupancy.saturating_sub(50) / 100;
    let switch = if !task.session.is_empty() && task.session != c.id && !task.review {
        10_000 + task.context.min(300_000) / 10
    } else {
        0
    };
    let risk = base * task.risk * (100 - c.quality) / 200;
    Prediction {
        elapsed: base + risk + pressure + switch,
        risk,
        samples,
        pressure,
        switch,
    }
}

/// Measured samples each effort needs before history may raise the effort.
const LEARN_MIN: u64 = 3;

/// Raise an automatically chosen effort when measured history shows a higher
/// qualifying effort reaches acceptance sooner once its corrections count.
/// Never below the floor, never over an explicit or pinned choice, and never
/// on one effort's history alone.
fn learn_effort<'a>(
    model: &Value,
    c: Candidate<'a>,
    task: &Task,
    p: &Policy<'a>,
    history: &[Value],
) -> Candidate<'a> {
    if p.effort.pinned || c.effort == p.effort.value || history.is_empty() {
        return c;
    }
    let Ok(supported) = strings(&model["efforts"]) else {
        return c;
    };
    let current = predict(model, &c, task, history);
    if current.samples < LEARN_MIN {
        return c;
    }
    let start = EFFORTS.iter().position(|e| *e == c.effort).unwrap_or(EFFORTS.len());
    let mut best = (c, current.elapsed);
    for effort in EFFORTS.iter().skip(start.max(task.min_effort) + 1) {
        if !supported.contains(effort) {
            continue;
        }
        let trial = Candidate { effort, ..c };
        let time = predict(model, &trial, task, history);
        if time.samples >= LEARN_MIN && time.elapsed < best.1 {
            best = (trial, time.elapsed);
        }
    }
    best.0
}

struct Allowance {
    score: i64,
    short: &'static str,
    weekly: &'static str,
}

fn window(
    remaining: &Value,
    reset: &Value,
    now: u64,
    duration: u64,
    reserve: u64,
    exhausted: &'static str,
) -> Check<(Option<i64>, &'static str)> {
    let Some(pct) = remaining.as_f64().filter(|p| (0.0..=100.0).contains(p)) else {
        return Ok((None, "unknown"));
    };
    let until = reset.as_u64().map(|t| t.saturating_sub(now));
    if until == Some(0) {
        return Ok((None, "reset_passed"));
    }
    if pct <= reserve as f64 {
        return Err(exhausted);
    }
    // Basis points beyond what an even pace would leave at this time.
    // An unknown reset gets no near-reset bonus.
    let pace = until.unwrap_or(duration).min(duration) * 10_000 / duration;
    let score = (pct * 100.0).round() as i64 - (reserve * 100 + pace) as i64;
    Ok((
        Some(score),
        if until.is_some() {
            "fresh"
        } else {
            "reset_unknown"
        },
    ))
}

fn allowance(input: &Value, provider: &str, p: &Policy) -> Check<Allowance> {
    let unknown = |state| {
        Ok(Allowance {
            score: -7500,
            short: state,
            weekly: state,
        })
    };
    let Some(now) = input["now_ms"].as_u64() else {
        return unknown("unknown");
    };
    let Some((at, row)) = rows(&input["usage"])
        .iter()
        .filter(|r| r["provider"] == provider)
        .filter_map(|r| Some((r["observed_at_ms"].as_u64()?, r)))
        .filter(|(at, _)| *at <= now)
        .max_by_key(|(at, _)| *at)
    else {
        return unknown("unknown");
    };
    if now - at > 15 * 60_000 {
        return unknown("stale");
    }
    let (short_score, short) = window(
        &row["remaining_pct"],
        &row["reset_at_ms"],
        now,
        5 * HOUR,
        p.reserve,
        "short allowance exhausted or reserved",
    )?;
    let (week_score, weekly) = window(
        &row["weekly_remaining_pct"],
        &row["weekly_reset_at_ms"],
        now,
        7 * DAY,
        p.weekly_reserve,
        "weekly allowance exhausted or reserved",
    )?;
    let score = match (short_score, week_score) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) | (None, Some(a)) => a - 500,
        (None, None) => -7500,
    };
    Ok(Allowance {
        score,
        short,
        weekly,
    })
}

struct Ranked<'a> {
    candidate: Candidate<'a>,
    time: Prediction,
    allowance: Allowance,
    same_author: bool,
    preference: Option<usize>,
    index: usize,
}

impl Ranked<'_> {
    fn trace(&self) -> Value {
        let c = &self.candidate;
        json!({
            "model": c.id, "provider": c.provider, "effort": c.effort, "speed": c.speed,
            "quality": c.quality, "predicted_ms": self.time.elapsed, "samples": self.time.samples,
            "risk_ms": self.time.risk, "context_ms": self.time.pressure, "switch_ms": self.time.switch,
            "short": self.allowance.short, "weekly": self.allowance.weekly,
            "allowance_bps": self.allowance.score, "same_author": self.same_author,
            "preference": self.preference
        })
    }
}

fn select(eligible: &[Ranked], p: &Policy, mut trace: Value) -> Value {
    // Compare everyone to the same fastest time. Pairwise tolerance tests
    // would be non-transitive and depend on registry order.
    let best = eligible.iter().map(|r| r.time.elapsed).min().unwrap();
    let ceiling = best + best * p.tolerance / 100;
    trace["time_ceiling_ms"] = json!(ceiling);
    let soft_choices = |c: &Candidate| {
        (
            c.provider != p.provider.value,
            c.effort != p.effort.value,
            c.speed != p.speed.value,
        )
    };
    let winner = eligible
        .iter()
        .min_by_key(|r| {
            (
                r.time.elapsed > ceiling,
                r.same_author,
                -r.allowance.score,
                r.preference.unwrap_or(usize::MAX),
                soft_choices(&r.candidate),
                r.time.elapsed,
                r.candidate.id,
            )
        })
        .expect("at least one eligible candidate");
    let c = &winner.candidate;
    for r in eligible {
        let decision = if r.index == winner.index {
            "selected"
        } else if r.time.elapsed > ceiling {
            "outside time band"
        } else if r.same_author != winner.same_author {
            "cross-provider review preferred"
        } else if r.allowance.score != winner.allowance.score {
            "less allowance headroom"
        } else if r.preference != winner.preference || soft_choices(&r.candidate) != soft_choices(c)
        {
            "lower preference"
        } else if r.time.elapsed != winner.time.elapsed {
            "slower acceptance"
        } else {
            "model ID tie-break"
        };
        trace["candidates"][r.index]["decision"] = json!(decision);
    }
    let basis = if p.model.pinned {
        "pinned"
    } else if c.id == p.model.value {
        "requested"
    } else if p.preferred.contains(&c.id) {
        "preferred"
    } else if p.fallbacks.contains(&c.id) {
        "fallback"
    } else {
        "automatic"
    };
    trace["selection"] = json!(basis);
    let reason = format!(
        "Selected {} ({basis}). Quality {} meets floor {}. Predicted {} ms to acceptance. Short allowance {}, weekly {}.",
        c.id, c.quality, trace["quality_floor"], winner.time.elapsed, winner.allowance.short, winner.allowance.weekly
    );
    let mut result = json!({"status":"selected","provider":c.provider,"model":c.id,"effort":c.effort,
        "speed":c.speed,"reason":reason});
    result["trace"] = trace;
    result
}

fn blocked(reason: &str, trace: Value) -> Value {
    json!({"status":"blocked", "provider":null, "model":null, "effort":null, "speed":null,
        "reason":reason, "trace":trace})
}

/// Return a recommendation only. No wall clock, account reads, launches or writes.
pub fn route(input: &Value) -> Value {
    let p = match Policy::resolve(input) {
        Ok(p) => p,
        Err(reason) => return blocked(reason, Value::Null),
    };
    let task = match Task::parse(input, &p) {
        Ok(t) => t,
        Err(reason) => return blocked(reason, Value::Null),
    };
    let models = rows(&input["models"]);
    let mut counts = std::collections::BTreeMap::new();
    for m in models {
        *counts.entry(string(&m["id"])).or_insert(0usize) += 1;
    }

    let mut decisions = Vec::with_capacity(models.len());
    let mut eligible = Vec::new();
    let mut failure = if p.model.pinned {
        "pinned model absent from registry"
    } else {
        "no matching registry entry"
    };
    for (index, model) in models.iter().enumerate() {
        let id = string(&model["id"]);
        let provider = string(&model["provider"]);
        let result = qualify(model, &task, &p).and_then(|c| {
            let c = learn_effort(model, c, &task, &p, rows(&input["history"]));
            if counts[c.id] > 1 {
                return Err("ambiguous model ID");
            }
            Ok((c, allowance(input, provider, &p)?))
        });
        match result {
            Err(reason) => {
                if reason != "excluded by pin" || (p.model.pinned && p.model.value == id) {
                    failure = reason;
                }
                decisions.push(json!({"model":id,"provider":provider,"rejected":reason}));
            }
            Ok((c, quota)) => {
                let time = predict(model, &c, &task, rows(&input["history"]));
                let same_author = task.review && task.author == provider && p.cross_review != "off";
                let preference = std::iter::once(&p.model.value)
                    .chain(&p.preferred)
                    .chain(&p.fallbacks)
                    .filter(|s| !s.is_empty())
                    .position(|s| *s == id);
                let ranked = Ranked {
                    candidate: c,
                    time,
                    same_author,
                    allowance: quota,
                    preference,
                    index,
                };
                decisions.push(ranked.trace());
                eligible.push(ranked);
            }
        }
    }
    let mut trace = json!({"profile":p.profile,"quality_floor":task.floor,
        "min_effort":EFFORTS[task.min_effort],"time_tolerance_pct":p.tolerance,
        "reserve_pct":p.reserve,"weekly_reserve_pct":p.weekly_reserve,
        "review":task.review,"stage":task.stage,"cross_provider_review":p.cross_review});
    trace["candidates"] = Value::Array(decisions);
    if eligible.is_empty() {
        return blocked(failure, trace);
    }
    select(&eligible, &p, trace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, provider: &str) -> Value {
        json!({"id":id, "provider":provider, "available":true, "efforts":["low","medium","high"],
            "speeds":["standard"], "context_window":128000, "capabilities":["coding","review"]})
    }

    const NOW: u64 = 1_795_000_000_000;

    fn pair() -> Value {
        json!({"models":[model("a","codex"),model("b","claude")],
            "task_kind":"coding", "now_ms":NOW, "risk":"low"})
    }

    #[test]
    fn contract_defaults_and_explicit_fallback() {
        let mut input = pair();
        input["preferred"] = json!(["missing", "a"]);
        input["fallbacks"] = json!(["b"]);
        input["models"][0]["available"] = json!(false);
        input["models"][1]["speeds"] = json!(["fast", "standard"]);
        input["models"]
            .as_array_mut()
            .unwrap()
            .push(model("aa", "codex"));
        let out = route(&input);
        assert_eq!(out["status"], "selected");
        assert_eq!(out["provider"], "claude");
        assert_eq!(out["model"], "b");
        assert_eq!(out["speed"], "standard");
        assert_eq!(out["effort"], "medium");
        assert_eq!(out["trace"]["candidates"][1]["short"], "unknown");
        assert_eq!(out["trace"]["selection"], "fallback");
        assert_eq!(
            out["trace"]["candidates"][2]["decision"],
            "lower preference"
        );
        input["model"] = json!("a");
        input["pinned"] = json!(true);
        assert_eq!(route(&input)["status"], "blocked");
        input["model"] = json!("missing");
        assert_eq!(route(&input)["reason"], "pinned model absent from registry");
    }

    #[test]
    fn hard_gates_even_on_pins() {
        for patch in [
            json!({"verified":false}),
            json!({"available":null}),
            json!({"account_available":false}),
            json!({"subscription_included":false}),
            json!({"provider":"other"}),
            json!({"requires_credits":true}),
            json!({"paid":true}),
            json!({"extra_usage":true}),
            json!({"billing":"metered"}),
            json!({"fable":true}),
            json!({"efforts":[]}),
            json!({"speeds":["fast"]}),
            json!({"quality":59}),
            json!({"capabilities":["review"]}),
        ] {
            let mut input = pair();
            input["model"] = json!("a");
            input["pinned"] = json!(true);
            for (key, value) in patch.as_object().unwrap() {
                input["models"][0][key] = value.clone();
            }
            let out = route(&input);
            assert_eq!(out["status"], "blocked", "{patch} → {out}");
            assert!(out["model"].is_null());
        }
        for input in [
            Value::Null,
            json!({}),
            json!({"models":[model("test-FABLE","claude")]}),
            json!({"models":[model("dup","codex"),model("dup","codex")]}),
            json!({"models":[model("a","codex")],"visual":true}),
            json!({"models":[model("a","codex")],"context_tokens":128001}),
            json!({"models":[model("a","codex")],"allowed":[]}),
        ] {
            assert_eq!(route(&input)["status"], "blocked", "{input}");
        }
    }

    #[test]
    fn legacy_requires_exact_model_pin() {
        let mut input = pair();
        input["models"][0]["legacy"] = json!(true);
        input["preferred"] = json!(["a"]);
        assert_eq!(route(&input)["model"], "b");
        input["pinned"] = json!(true);
        input["model"] = json!("a");
        assert_eq!(route(&input)["model"], "a");
    }

    #[test]
    fn measured_corrections_can_raise_only_an_automatic_effort() {
        let row = |effort: &str, elapsed: u64, corrections: u64| {
            json!({"model":"a","effort":effort,"elapsed_ms":elapsed,"corrections":corrections})
        };
        let mut input = json!({"models":[model("a","codex")],"risk":"low"});
        let slow = |n: usize| (0..n).map(|_| row("high", 50_000, 0));
        let mut history: Vec<_> = (0..3).map(|_| row("medium", 30_000, 3)).collect();
        history.extend(slow(2));
        input["history"] = json!(history);
        assert_eq!(route(&input)["effort"], "medium", "two samples are not enough");
        history.extend(slow(1));
        input["history"] = json!(history);
        assert_eq!(route(&input)["effort"], "high");
        // A cheaper record at the higher effort is required, never assumed.
        input["history"] = json!((0..3).map(|_| row("medium", 30_000, 0))
            .chain(slow(3)).collect::<Vec<_>>());
        assert_eq!(route(&input)["effort"], "medium");
        input["history"] = json!(history);
        input["effort"] = json!("medium");
        assert_eq!(route(&input)["effort"], "medium", "explicit");
        input["pinned"] = json!(true);
        assert_eq!(route(&input)["effort"], "medium", "pinned");
    }

    #[test]
    fn effort_and_speed_are_independent() {
        for (provider, effort, speed, included, expected) in [
            ("claude", "high", "standard", false, "selected"),
            ("claude", "high", "fast", true, "blocked"),
            ("codex", "high", "fast", false, "blocked"),
            ("codex", "high", "fast", true, "selected"),
            ("codex", "xhigh", "standard", true, "blocked"),
            ("codex", "fast", "standard", true, "blocked"),
            ("codex", "medium", "high", true, "blocked"),
            ("codex", "low", "standard", true, "blocked"),
        ] {
            let mut input = json!({"provider":provider,"pinned":true,"effort":effort,
                "speed":speed,"models":[model("a",provider)]});
            input["models"][0]["speeds"] = json!(["standard", "fast"]);
            input["models"][0]["fast_included"] = json!(included);
            let out = route(&input);
            assert_eq!(out["status"], expected, "{input} → {out}");
            if expected == "selected" {
                assert_eq!(out["speed"], speed);
                assert_eq!(out["effort"], effort);
            }
        }
    }

    #[test]
    fn high_risk_needs_quality_before_speed_or_headroom() {
        let mut input = pair();
        input["risk"] = json!("critical");
        input["models"][0]["estimated_ms"] = json!(1);
        input["models"][1]["quality"] = json!(90);
        input["models"][1]["efforts"] = json!(["medium", "high", "xhigh"]);
        input["preferred"] = json!(["a"]);
        let out = route(&input);
        assert_eq!(out["model"], "b");
        assert_eq!(out["effort"], "xhigh");
        assert_eq!(
            out["trace"]["candidates"][0]["rejected"],
            "below quality floor"
        );
        input["models"][1]["efforts"] = json!(["medium"]);
        assert_eq!(route(&input)["status"], "blocked");
    }

    #[test]
    fn predict_through_verification_with_rework_and_failures() {
        let mut input = pair();
        input["history"] = json!([
            {"model":"a","elapsed_ms":10000,"verification_ms":5000,"corrections":2,"correction_ms":20000},
            {"model":"a","elapsed_ms":30000,"accepted":false},
            {"model":"b","elapsed_ms":40000,"task_kind":"coding"},
            {"model":"b","elapsed_ms":80000,"task_kind":"review"},
            {"model":"b","elapsed_ms":80000,"effort":"high"},
            {"model":"b","elapsed_ms":u64::MAX}
        ]);
        let out = route(&input);
        assert_eq!(out["model"], "b");
        let trace = &out["trace"]["candidates"];
        assert_eq!(trace[0]["predicted_ms"], 57500);
        assert_eq!(trace[0]["samples"], 2);
        assert_eq!(trace[0]["decision"], "outside time band");
        assert_eq!(trace[1]["predicted_ms"], 40000);
        assert_eq!(trace[1]["samples"], 1);
    }

    #[test]
    fn context_continuity_and_review_independence() {
        let mut input = pair();
        input["session_model"] = json!("b");
        assert_eq!(route(&input)["model"], "b");
        input["context_tokens"] = json!(120000);
        input["models"][0]["context_window"] = json!(256000);
        assert_eq!(route(&input)["model"], "a");
        input["context_tokens"] = json!(1000);
        input["author_provider"] = json!("claude");
        input["stage"] = json!("review");
        assert_eq!(route(&input)["model"], "a");
        input["models"][0]["available"] = json!(false);
        assert_eq!(route(&input)["model"], "b");
        input["scopes"] = json!({"project":{"cross_provider_review":"require"},
            "stage":{"cross_provider_review":"off"}});
        assert_eq!(route(&input)["status"], "blocked");
        input["stage"] = json!("implementation");
        assert_eq!(route(&input)["model"], "b");
    }

    fn usage(provider: &str, remaining: f64, weekly: f64, until: u64) -> Value {
        json!({"provider":provider,"remaining_pct":remaining,"weekly_remaining_pct":weekly,
            "observed_at_ms":NOW-60_000, "reset_at_ms":NOW+until,"weekly_reset_at_ms":NOW+3*DAY})
    }

    #[test]
    fn subscription_snapshot_table() {
        let healthy = usage("claude", 56.5, 72.0, 2 * HOUR);
        let mut stale = usage("codex", 100.0, 100.0, HOUR);
        stale["observed_at_ms"] = json!(NOW - 16 * 60_000);
        let mut future = stale.clone();
        future["observed_at_ms"] = json!(NOW + 1000);
        let mut post_reset = usage("codex", 0.0, 80.0, 0);
        post_reset["weekly_reset_at_ms"] = json!(NOW - 1);
        let mut partial = usage("codex", 98.5, 80.0, HOUR);
        partial["weekly_remaining_pct"] = Value::Null;
        let cases = [
            ("absent", json!([]), "a", "unknown"),
            ("unknown vs observed", json!([healthy]), "b", "unknown"),
            ("stale", json!([stale, healthy]), "b", "stale"),
            ("future", json!([future, healthy]), "b", "unknown"),
            (
                "reset passed",
                json!([post_reset, healthy]),
                "b",
                "reset_passed",
            ),
            ("partial", json!([partial, healthy]), "a", "fresh"),
            (
                "low, reset distant",
                json!([usage("codex", 20.0, 85.0, 4 * HOUR), healthy]),
                "b",
                "fresh",
            ),
            (
                "low, reset near",
                json!([usage("codex", 20.0, 85.0, 60_000), healthy]),
                "a",
                "fresh",
            ),
            (
                "weekly pressure",
                json!([usage("codex", 99.0, 12.0, HOUR), healthy]),
                "b",
                "fresh",
            ),
            (
                "protected reserve",
                json!([usage("codex", 5.0, 60.0, HOUR), healthy]),
                "b",
                "rejected",
            ),
            (
                "weekly reserve",
                json!([usage("codex", 90.0, 4.9, HOUR), healthy]),
                "b",
                "rejected",
            ),
            (
                "exhausted",
                json!([
                    usage("codex", 0.0, 50.0, HOUR),
                    usage("claude", 52.0, 0.0, HOUR)
                ]),
                "",
                "rejected",
            ),
        ];
        for (name, signals, want, state) in cases {
            let mut input = pair();
            input["usage"] = signals;
            let out = route(&input);
            assert_eq!(string(&out["model"]), want, "{name} → {out}");
            assert_eq!(
                out["status"],
                if want.is_empty() {
                    "blocked"
                } else {
                    "selected"
                }
            );
            let first = &out["trace"]["candidates"][0];
            if state == "rejected" {
                assert!(first["rejected"].is_string(), "{name} → {out}");
            } else {
                assert_eq!(first["short"], state, "{name} → {out}");
            }
        }
    }

    #[test]
    fn reset_does_not_replenish_weekly_or_override_pin() {
        let mut input = pair();
        input["model"] = json!("a");
        input["pinned"] = json!(true);
        let mut older = usage("codex", 85.0, 50.0, HOUR);
        older["observed_at_ms"] = json!(NOW - 120_000);
        input["usage"] = json!([usage("codex", 0.0, 0.0, 0), older]);
        assert_eq!(
            route(&input)["reason"],
            "weekly allowance exhausted or reserved"
        );
        input["usage"][0]["weekly_remaining_pct"] = json!(60);
        assert_eq!(route(&input)["model"], "a");
    }

    #[test]
    fn profiles_and_time_band() {
        let mut input = pair();
        input["models"][0]["estimated_ms"] = json!(10000);
        input["models"][1]["estimated_ms"] = json!(11000);
        input["models"][1]["quality"] = json!(90);
        input["usage"] = json!([
            usage("codex", 22.0, 21.0, 4 * HOUR),
            usage("claude", 70.0, 64.0, HOUR)
        ]);
        for (profile, custom, blocking, expected) in [
            ("balanced", json!({}), false, "b"),
            ("quality", json!({}), true, "b"),
            ("performance", json!({}), false, "a"),
            ("conservation", json!({}), false, "b"),
            ("balanced", json!({}), true, "a"),
            ("custom", json!({"time_tolerance_pct":9}), false, "a"),
            ("custom", json!({"min_quality":85}), true, "b"),
            ("custom", json!({"weekly_reserve_pct":30}), true, "b"),
            ("custom", json!({"reserve_pct":25}), true, "b"),
        ] {
            input["profile"] = json!(profile);
            input["custom"] = custom;
            input["blocking"] = json!(blocking);
            let out = route(&input);
            assert_eq!(out["model"], expected, "{input} → {out}");
        }
    }

    #[test]
    fn deterministic_without_a_provider_target() {
        let mut input = pair();
        let expected = route(&input);
        assert_eq!(route(&input), expected);
        input["models"].as_array_mut().unwrap().reverse();
        assert_eq!(route(&input)["model"], expected["model"]);
        input["models"][0]["provider"] = json!("codex");
        input["models"][1]["provider"] = json!("claude");
        assert_eq!(route(&input)["model"], expected["model"]);
    }

    #[test]
    #[ignore = "local timing only"]
    fn routing_overhead() {
        use std::{hint::black_box, time::Instant};
        let mut input = pair();
        let ids = ["a", "b", "c", "d", "e", "f", "g"];
        input["models"] = Value::Array(
            ids.iter()
                .enumerate()
                .map(|(i, id)| model(id, if i % 2 == 0 { "codex" } else { "claude" }))
                .collect(),
        );
        input["usage"] = json!([
            usage("codex", 67.0, 54.5, HOUR),
            usage("claude", 35.5, 45.0, 2 * HOUR)
        ]);
        input["history"] = Value::Array((0..70).map(|i| json!({
            "model":ids[i%7],"elapsed_ms":45000+i*100,"verification_ms":12000,"corrections":i%3
        })).collect());
        assert_eq!(route(&input)["status"], "selected");
        let start = Instant::now();
        for _ in 0..10000 {
            black_box(route(black_box(&input)));
        }
        let elapsed = start.elapsed();
        eprintln!("10000 routes: {elapsed:?}, mean {:?}", elapsed / 10000);
    }

    #[test]
    fn specialties_require_evidence_and_pick_an_effort_independently() {
        for (kind, capabilities, effort) in [
            ("visual_qa", json!(["vision"]), "medium"),
            ("graphics", json!(["graphics", "visual"]), "medium"),
            ("architecture", json!(["architecture"]), "medium"),
            (
                "complex_engineering",
                json!(["complex_engineering"]),
                "medium",
            ),
            ("extraction", json!(["extraction"]), "low"),
            ("transformation", json!(["transformation"]), "low"),
        ] {
            let mut input = pair();
            input["task_kind"] = json!(kind);
            assert_eq!(route(&input)["status"], "blocked", "{kind}");
            input["models"][1]["capabilities"] = capabilities;
            let out = route(&input);
            assert_eq!(out["model"], "b", "{kind} → {out}");
            assert_eq!(out["effort"], effort);
        }
    }

    #[test]
    fn malformed_task_fields_and_extreme_context() {
        let mut input = pair();
        for (key, value) in [
            ("visual", json!("true")),
            ("task_kind", json!(42)),
            ("risk", json!(-1)),
            ("context_tokens", json!(-1)),
            ("stage", json!({})),
        ] {
            let mut broken = input.clone();
            broken[key] = value;
            assert_eq!(route(&broken)["status"], "blocked", "{broken}");
        }
        input["context_tokens"] = json!(u64::MAX);
        input["models"][0]["context_window"] = json!(u64::MAX);
        input["history"] = json!([{"model":"a","elapsed_ms":DAY,"corrections":u64::MAX,
            "correction_ms":u64::MAX,"verification_ms":u64::MAX,"accepted":false}]);
        assert_eq!(route(&input)["model"], "a");
    }

    // Replay only. The bundled catalog is evidence of IDs and supported
    // effort values, never of entitlement, launch options or execution.
    mod council_workload {
        use super::*;

        const ASTRA: &str = "gpt-6.3-astra";
        const SOL: &str = "gpt-6.2-sol";
        const TERRA: &str = "gpt-6.1-terra";
        const LUNA: &str = "gpt-6-luna";

        fn installed() -> Value {
            let rows: Vec<_> = [ASTRA, SOL, TERRA, LUNA]
                .iter()
                .map(|id| {
                    json!({
                        "id":id, "provider":"codex", "available":null, "account_available":null,
                        "efforts":[], "speeds":[], "capabilities":[]
                    })
                })
                .collect();
            json!({"provider":"codex","models":rows,"usage":[],"history":[]})
        }

        // A separate hypothetical account with selectable standard-speed
        // routes. These are task-fit assumptions and effort subsets.
        fn hypothetical(profile: &str) -> Value {
            let rows: Vec<_> = [
                (
                    ASTRA,
                    json!(["medium", "high", "xhigh"]),
                    json!(["complex_engineering", "review", "vision"]),
                ),
                (SOL, json!(["medium"]), json!(["coding", "vision"])),
                (TERRA, json!(["medium"]), json!(["visual_qa", "vision"])),
                (LUNA, json!(["low"]), json!(["transformation"])),
            ]
            .into_iter()
            .map(|(id, efforts, capabilities)| {
                json!({
                    "id":id, "provider":"codex", "available":true, "account_available":true,
                    "subscription_included":true, "efforts":efforts, "speeds":["standard"],
                    "capabilities":capabilities
                })
            })
            .collect();
            json!({"profile":profile,"provider":"codex","models":rows,"usage":[],"history":[]})
        }

        fn blocked_route(input: &Value) -> Value {
            let out = route(input);
            assert_eq!(out["status"], "blocked", "{out}");
            assert!(out.get("confirmed_model").is_none());
            for field in ["provider", "model", "effort", "speed"] {
                assert_eq!(out.get(field), Some(&Value::Null), "{out}");
            }
            out
        }

        #[test]
        fn assignments_and_remaining_stages() {
            eprintln!("Baseline: five concurrent Codex cloud defaults, no overrides, model and quotas unknown.");
            for (stage, kind, risk, expected, effort) in [
                ("191_wiring", "complex_engineering", "high", ASTRA, "high"),
                ("192_policy", "coding", "medium", SOL, "medium"),
                ("193_planner", "coding", "medium", SOL, "medium"),
                ("194_bench_replay_only", "tests", "low", SOL, "medium"),
                ("195_svelte", "coding", "medium", SOL, "medium"),
                (
                    "191_integration",
                    "complex_engineering",
                    "critical",
                    ASTRA,
                    "xhigh",
                ),
                ("adapter_validation", "tests", "high", ASTRA, "high"),
                ("final_review", "review", "critical", ASTRA, "xhigh"),
                ("ui_interaction", "visual_qa", "medium", TERRA, "medium"),
            ] {
                // Identical task facts and preferences in all three snapshots.
                let request = |mut input: Value| {
                    input["stage"] = json!(stage);
                    input["task_kind"] = json!(kind);
                    input["risk"] = json!(risk);
                    input["blocking"] = json!(risk == "critical");
                    input["preferred"] = match kind {
                        "coding" | "tests" => json!([SOL, ASTRA]),
                        "visual_qa" => json!([TERRA, ASTRA]),
                        _ => json!([ASTRA]),
                    };
                    if stage == "final_review" {
                        input["author_provider"] = json!("codex");
                    }
                    input
                };
                let actual = blocked_route(&request(installed()));
                assert_eq!(actual["reason"], "unverified or unavailable on account");
                eprintln!(
                    "{stage} installed: {} ({})",
                    actual["status"], actual["reason"]
                );
                for profile in ["balanced", "conservation"] {
                    let input = request(hypothetical(profile));
                    let out = route(&input);
                    assert_eq!(out["status"], "selected", "{stage} {out}");
                    assert_eq!(out["model"], expected, "{stage} {out}");
                    assert_eq!(out["effort"], effort);
                    assert_eq!(out["speed"], "standard");
                    let candidate = rows(&out["trace"]["candidates"])
                        .iter()
                        .find(|r| r["decision"] == "selected")
                        .unwrap();
                    assert_eq!(candidate["short"], "unknown");
                    assert_eq!(candidate["weekly"], "unknown");
                    assert_eq!(candidate["same_author"], stage == "final_review");
                    assert!(out.get("confirmed_model").is_none());
                    eprintln!(
                        "{stage} hypothetical {profile}: {} {} {}",
                        out["model"], out["effort"], out["speed"]
                    );
                }
            }
        }

        #[test]
        fn pins_and_exclusions() {
            for profile in ["balanced", "conservation"] {
                let mut pinned = hypothetical(profile);
                pinned["task_kind"] = json!("coding");
                pinned["scopes"] = json!({"project":{"pinned":true,"model":SOL,"effort":"medium"}});
                pinned["preferred"] = json!([ASTRA]);
                let chosen = route(&pinned);
                assert_eq!(chosen["model"], SOL);
                assert_eq!(chosen["trace"]["selection"], "pinned");

                // Even with every other capability enabled, a catalog entry
                // with unknown account access cannot satisfy a pin.
                let mut unknown = pinned.clone();
                unknown["models"][1]["account_available"] = Value::Null;
                blocked_route(&unknown);
                let row = unknown["models"][1].as_object_mut().unwrap();
                row.remove("available");
                row.remove("account_available");
                blocked_route(&unknown);
                let mut paid = pinned.clone();
                paid["models"][1]["requires_credits"] = json!(true);
                assert_eq!(blocked_route(&paid)["reason"], "outside subscription");
                let mut critical = pinned.clone();
                critical["risk"] = json!("critical");
                assert_eq!(blocked_route(&critical)["reason"], "below quality floor");
                pinned["denied"] = json!([SOL]);
                assert_eq!(blocked_route(&pinned)["reason"], "excluded by scope");
                pinned["scopes"] = Value::Null;
                pinned["preferred"] = json!([SOL]);
                pinned["fallbacks"] = json!([ASTRA]);
                assert_eq!(route(&pinned)["model"], ASTRA);

                let mut review = hypothetical(profile);
                review["stage"] = json!("final_review");
                review["risk"] = json!("critical");
                review["author_provider"] = json!("codex");
                review["cross_provider_review"] = json!("require");
                blocked_route(&review);

                // Separate sensitivity check, never part of the observed workload.
                let mut low = hypothetical(profile);
                low["task_kind"] = json!("complex_engineering");
                low["risk"] = json!("critical");
                low["now_ms"] = json!(NOW);
                low["usage"] = json!([usage("codex", 10.0, 60.0, HOUR)]);
                let out = route(&low);
                if profile == "balanced" {
                    assert_eq!(out["model"], ASTRA);
                } else {
                    assert_eq!(
                        out["trace"]["candidates"][0]["rejected"],
                        "short allowance exhausted or reserved"
                    );
                    assert_eq!(out["status"], "blocked");
                }
                eprintln!(
                    "hypothetical {profile}: Sol pin honored, unknown, paid, critical or denied pin blocked, \
                     unpinned fallback Astra, strict cross-provider review blocked, synthetic 10% remaining {}",
                    out["status"]
                );
            }
        }
    }

    #[test]
    fn restrictions_accumulate_and_pins_survive_more_specific_preferences() {
        let input = json!({
            "scopes":{
                "global":{"allowed":["a","b","c"], "denied":["b"], "min_quality":65},
                "provider":{"provider":"codex","pinned":true},
                "project":{"allowed":["a","b","d"],"reserve_pct":20},
                "role":{"required_capabilities":["review"]},
                "agent":{"effort":"high","pinned":true},
                "task":{"preferred":["b"],"effort":"medium","pinned":false},
                "stage":{"preferred":["c"],"min_quality":10,"reserve_pct":1,"provider":"claude"}
            }, "preferred":["a"], "denied":[]
        });
        let p = Policy::resolve(&input).unwrap();
        let t = Task::parse(&input, &p).unwrap();
        assert_eq!(
            (p.min_quality, p.reserve, p.preferred.as_slice()),
            (65, 20, &["c"][..])
        );
        let a = model("a", "codex");
        assert_eq!(qualify(&a, &t, &p).unwrap().effort, "high");
        assert!(qualify(&model("a", "claude"), &t, &p).is_err());
        for id in ["b", "c", "d"] {
            assert!(qualify(&model(id, "codex"), &t, &p).is_err());
        }
        let mut missing = a;
        missing["capabilities"] = json!(["coding"]);
        assert!(qualify(&missing, &t, &p).is_err());
    }

    #[test]
    fn reject_conflicting_or_malformed_restrictions() {
        for input in [
            json!({"scopes":{"role":{"model":"a","pinned":true}},"model":"b","pinned":true}),
            json!({"pinned":true}),
            json!({"denied":"a"}),
            json!({"pinned":"true"}),
            json!({"scopes":{"stage":{"required_capabilities":[false]}}}),
        ] {
            assert!(Policy::resolve(&input).is_err(), "{input}");
        }
    }
}
