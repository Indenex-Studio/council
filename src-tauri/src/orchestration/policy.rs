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

const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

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
            3
        } else if light && !demanding {
            1
        } else {
            2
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

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, provider: &str) -> Value {
        json!({"id":id, "provider":provider, "available":true, "efforts":["low","medium","high"],
            "speeds":["standard"], "context_window":128000, "capabilities":["coding","review"]})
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
