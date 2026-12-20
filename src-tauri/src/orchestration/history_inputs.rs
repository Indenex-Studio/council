//! Turn a measured T203 task batch into `policy::route` history rows. Pure:
//! no clock, storage, provider calls or policy changes. Not wired by itself.
//! The caller would set, immediately before `policy::route`,
//!
//! ```text
//! input["history"] = history_inputs::for_route(&input, &batch);
//! ```
//!
//! The batch is the one `optimization/metrics.rs` and `throughput/account.py`
//! define at ff48b588: `kind`, `expected_ids`, both side windows and one
//! cumulative row per side and task. T203 ignores extra row fields, so these
//! are added for routing and are all required:
//!
//! * `stage` (may be empty), `effort` and `speed` as actually executed. The
//!   policy treats an absent dimension as a wildcard, so none is ever omitted.
//! * `observed_at_ms`, Unix time of the terminal observation.
//! * `review_ms`, separately measured review time NOT already in `latency_ms`.
//!   Zero must be explicit. Unmeasured review is unknown, never free.
//!
//! `latency_ms` runs from launch to first acceptance across every attempt, so
//! it already contains retries and corrections. It becomes `elapsed_ms` alone.
//! Also emitting corrections would make the policy charge for them twice.
//!
//! Like T203, an incomplete, unmatched or unconfirmed roster yields nothing:
//! dropping only the inconvenient tasks would flatter a model. A failed,
//! unfinished or unmeasured task suppresses its whole cohort for that reason,
//! even when the other side of its pair is stale.
//!
//! The policy cannot see project, workload cohort, subscription or concurrency.
//! If the current cohorts relevant to a request differ in any of them, nothing
//! is emitted. Callers must supply a batch from the request's own scope.
//! Provenance and roster completeness remain caller assertions.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const DAY: u64 = 86_400_000;
const FRESH: u64 = 30 * DAY;
const MIN_PAIRS: usize = 3;
const SIDES: [&str; 2] = ["baseline", "candidate"];

/// Dimensions in `DIMENSIONS` order, then concurrency.
type Cohort<'a> = ([&'a str; 9], u64);
const DIMENSIONS: [&str; 9] = [
    "project",
    "cohort",
    "subscription",
    "provider",
    "model",
    "task",
    "stage",
    "effort",
    "speed",
];

fn number(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n <= 100_000_000_000)
}

fn label(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty() && s.len() <= 128)
}

fn labels(v: &Value, max: usize) -> Option<BTreeSet<&str>> {
    let list = v.as_array().filter(|a| (1..=max).contains(&a.len()))?;
    let set = list.iter().map(label).collect::<Option<BTreeSet<_>>>()?;
    (set.len() == list.len()).then_some(set)
}

fn unset(v: &Value) -> bool {
    v.is_null() || *v == false
}

/// None means the work cannot be attributed to one confirmed route.
fn cohort(row: &Value) -> Option<Cohort<'_>> {
    let mut fields = [""; 9];
    for (field, name) in fields.iter_mut().zip(DIMENSIONS) {
        *field = if row[name] == "" && name == "stage" {
            ""
        } else {
            label(&row[name])?
        };
        if field.eq_ignore_ascii_case("unknown") {
            return None;
        }
    }
    let known = row["model_confirmed"] == true
        && matches!(fields[3], "claude" | "codex")
        && matches!(fields[7], "low" | "medium" | "high" | "xhigh" | "max")
        && matches!(fields[8], "standard" | "fast");
    let concurrency = number(&row["concurrency"]).filter(|n| *n > 0)?;
    known.then_some((fields, concurrency))
}

/// Elapsed and additional review time of one fully measured acceptance.
fn acceptance(row: &Value) -> Option<(u64, u64)> {
    let required = labels(&row["required"], 64)?;
    let checks = row["checks"].as_object().filter(|c| c.len() <= 64)?;
    let passed = required
        .iter()
        .all(|name| checks.get(*name).is_some_and(|s| s == "pass"))
        && checks.values().all(|s| s == "pass" || s == "skipped");
    let planned = match row.get("planned") {
        None => true,
        Some(v) => required.is_subset(&labels(v, 64)?),
    };
    let attempts = row["attempt_ms"].as_array()?;
    let measured = (1..=32).contains(&attempts.len())
        && attempts.iter().all(|ms| number(ms).is_some())
        && number(&row["corrections"]).is_some();
    let accepted =
        matches!(row["outcome"].as_str(), Some("accepted" | "merged")) && unset(&row["censored"]);
    // Outside these bounds the policy would skip or cap the measurement.
    let elapsed = number(&row["latency_ms"]).filter(|n| (1..=DAY).contains(n))?;
    let review = number(&row["review_ms"]).filter(|n| *n <= DAY)?;
    (passed && planned && measured && accepted).then_some((elapsed, review))
}

fn collect(input: &Value, batch: &Value) -> Option<Vec<Value>> {
    let now = input["now_ms"].as_u64()?;
    if batch["kind"] != "observed" || !unset(&batch["compare_models"]) {
        return None;
    }
    for window in ["baseline_window_ms", "candidate_window_ms"] {
        number(&batch[window]).filter(|n| *n > 0)?;
    }
    let ids = labels(&batch["expected_ids"], 256)?;
    let rows = batch["rows"].as_array()?;
    if rows.len() != 2 * ids.len() {
        return None;
    }
    let mut tasks = BTreeMap::new();
    for row in rows {
        let side = row["side"].as_str().filter(|s| SIDES.contains(s))?;
        let id = row["id"].as_str().filter(|id| ids.contains(id))?;
        if row["kind"] != "observed" || tasks.insert((id, side), row).is_some() {
            return None;
        }
    }

    // None marks a cohort suppressed by a task that cannot be counted.
    let mut cohorts: BTreeMap<Cohort, Option<Vec<(u64, u64)>>> = BTreeMap::new();
    for id in ids {
        let a = *tasks.get(&(id, SIDES[0]))?;
        let b = *tasks.get(&(id, SIDES[1]))?;
        let key = cohort(a)?;
        if cohort(b)? != key || labels(&a["required"], 64)? != labels(&b["required"], 64)? {
            return None;
        }
        // A missing or future timestamp cannot establish freshness.
        let seen = |row: &Value| row["observed_at_ms"].as_u64().filter(|t| *t <= now);
        let stale = |row: &Value| seen(row).is_some_and(|t| now - t > FRESH);
        if stale(a) && stale(b) {
            continue;
        }
        // Some(None) is a stale side: not a sample, but it must not hide the
        // other side. None is a current side that cannot be counted.
        let read = |row: &Value| {
            if stale(row) {
                Some(None)
            } else {
                seen(row).and(acceptance(row)).map(Some)
            }
        };
        let group = cohorts.entry(key).or_insert_with(|| Some(Vec::new()));
        match (read(a), read(b), group.as_mut()) {
            (Some(x), Some(y), Some(samples)) => {
                if let Some((x, y)) = x.zip(y) {
                    samples.extend([x, y]);
                }
            }
            _ => *group = None,
        }
    }

    let text = |key: &str| input[key].as_str().unwrap_or_default();
    cohorts.retain(|(fields, _), _| {
        let [_, _, _, provider, model, task, stage, _, _] = *fields;
        let registered = input["models"].as_array().is_some_and(|models| {
            models
                .iter()
                .any(|m| m["id"] == model && m["provider"] == provider)
        });
        registered && task == text("task_kind") && stage == text("stage")
    });
    // The policy cannot see these four dimensions and would average or compare
    // across them. Suppressed and sparse cohorts count as evidence of a mix.
    let scopes: BTreeSet<_> = cohorts
        .keys()
        .map(|(f, concurrency)| (f[0], f[1], f[2], *concurrency))
        .collect();
    if scopes.len() > 1 {
        return None;
    }

    let mut history = Vec::new();
    for ((fields, _), samples) in cohorts {
        let [_, _, _, provider, model, task, stage, effort, speed] = fields;
        let samples = samples.unwrap_or_default();
        if samples.len() < 2 * MIN_PAIRS {
            continue;
        }
        history.extend(samples.into_iter().map(|(elapsed, review)| {
            json!({"provider":provider, "model":model, "task_kind":task, "stage":stage,
                "effort":effort, "speed":speed, "elapsed_ms":elapsed,
                "verification_ms":review, "accepted":true})
        }));
    }
    Some(history)
}

/// History rows for this request, or an empty array when the evidence is
/// simulated, stale, sparse, incomplete or malformed. With no rows the policy
/// keeps its own cold-start estimates. Both measured sides are emitted.
pub fn for_route(input: &Value, batch: &Value) -> Value {
    Value::Array(collect(input, batch).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::super::policy;
    use super::*;

    const NOW: u64 = 1_795_000_000_000;

    fn request() -> Value {
        let model = |id: &str, provider: &str| {
            json!({"id":id, "provider":provider, "available":true, "efforts":["medium"],
                "speeds":["standard"], "context_window":128000, "capabilities":["coding"]})
        };
        json!({"models":[model("a","codex"), model("b","claude")],
            "task_kind":"coding", "risk":"low", "now_ms":NOW, "history":[]})
    }

    // Constructed data. "observed" only exercises the observed code path.
    fn batch(pairs: usize) -> Value {
        let mut rows = Vec::new();
        let ids: Vec<_> = (0..pairs).map(|i| format!("t{i}")).collect();
        for id in &ids {
            for side in SIDES {
                rows.push(json!({"kind":"observed", "side":side, "id":id, "project":"p",
                    "cohort":"small", "task":"coding", "subscription":"plan", "provider":"codex",
                    "model":"a", "model_confirmed":true, "concurrency":1, "stage":"",
                    "effort":"medium", "speed":"standard", "required":["unit"],
                    "checks":{"unit":"pass"}, "outcome":"accepted", "corrections":1,
                    "attempt_ms":[10,20], "latency_ms":40000, "review_ms":5000,
                    "observed_at_ms":NOW - DAY}));
            }
        }
        json!({"kind":"observed", "expected_ids":ids, "baseline_window_ms":DAY,
            "candidate_window_ms":DAY, "rows":rows})
    }

    fn count(batch: &Value) -> usize {
        for_route(&request(), batch).as_array().unwrap().len()
    }

    #[test]
    fn retries_and_review_reach_the_prediction_once() {
        let mut input = request();
        assert_eq!(policy::route(&input)["model"], "a");
        let mut data = batch(3);
        // Retried and corrected work is inside latency. Review time is added.
        for row in data["rows"].as_array_mut().unwrap() {
            row["latency_ms"] = json!(80_000);
            row["review_ms"] = json!(10_000);
        }
        input["history"] = for_route(&input, &data);
        let out = policy::route(&input);
        let a = &out["trace"]["candidates"][0];
        assert_eq!(a["predicted_ms"], 90_000, "{out}");
        assert_eq!(a["samples"], 6);
        assert_eq!(out["trace"]["candidates"][1]["samples"], 0);
        assert_eq!(out["model"], "b");
    }

    #[test]
    fn sparse_and_stale_pairs() {
        assert_eq!(count(&batch(2)), 0);
        assert_eq!(count(&batch(3)), 6);
        let mut data = batch(4);
        data["rows"][0]["observed_at_ms"] = json!(NOW - FRESH);
        assert_eq!(count(&data), 8);
        data["rows"][0]["observed_at_ms"] = json!(NOW - FRESH - 1);
        assert_eq!(count(&data), 6);
        data["rows"][2]["observed_at_ms"] = json!(NOW - FRESH - 1);
        assert_eq!(count(&data), 0);
        let mut input = request();
        input["now_ms"] = Value::Null;
        assert_eq!(for_route(&input, &batch(3)), json!([]));
    }

    #[test]
    fn stale_side_never_masks_a_current_failure() {
        for (old, current) in [(0, 1), (1, 0)] {
            let mut usable = batch(4);
            usable["rows"][old]["observed_at_ms"] = json!(NOW - FRESH - 1);
            assert_eq!(count(&usable), 6);
            for (field, value) in [
                ("outcome", json!("failed")),
                ("censored", json!(true)),
                ("review_ms", Value::Null),
                ("observed_at_ms", Value::Null),
            ] {
                let mut data = usable.clone();
                data["rows"][current][field] = value.clone();
                assert_eq!(count(&data), 0, "{current} {field}: {value}");
                // Once both sides are stale, neither is current evidence.
                if field != "observed_at_ms" {
                    data["rows"][current]["observed_at_ms"] = json!(NOW - FRESH - 1);
                    assert_eq!(count(&data), 6, "{current} {field}: {value}");
                }
            }
        }
    }

    #[test]
    fn mixed_scopes_emit_nothing() {
        for (field, value) in [
            ("project", json!("q")),
            ("cohort", json!("large")),
            ("subscription", json!("other")),
            ("concurrency", json!(2)),
        ] {
            for model in ["a", "b"] {
                let mut data = batch(6);
                for row in data["rows"].as_array_mut().unwrap().iter_mut().skip(6) {
                    row["model"] = json!(model);
                    row["provider"] = json!(if model == "a" { "codex" } else { "claude" });
                }
                assert_eq!(count(&data), 12);
                for row in data["rows"].as_array_mut().unwrap().iter_mut().skip(6) {
                    row[field] = value.clone();
                }
                assert_eq!(count(&data), 0, "{model} {field}");
                // A suppressed cohort still proves the mix.
                data["rows"][6]["outcome"] = json!("failed");
                assert_eq!(count(&data), 0, "{model} {field} suppressed");
                // Work irrelevant to this request does not.
                for row in data["rows"].as_array_mut().unwrap().iter_mut().skip(6) {
                    row["task"] = json!("tests");
                }
                assert_eq!(count(&data), 6, "{model} {field} other task");
            }
        }
    }

    #[test]
    fn one_unusable_row_is_never_quietly_dropped() {
        // Four pairs: discarding just the bad one would still leave enough.
        for (field, value) in [
            ("kind", json!("simulated")),
            ("side", json!("other")),
            ("id", json!("t1")),
            ("id", json!("unrostered")),
            ("model_confirmed", json!(false)),
            ("model_confirmed", json!("true")),
            ("model", Value::Null),
            ("model", json!("Unknown")),
            ("model", json!("b")),
            ("provider", json!("other")),
            ("provider", json!("claude")),
            ("project", json!("q")),
            ("subscription", json!("unknown")),
            ("concurrency", json!(0)),
            ("stage", Value::Null),
            ("effort", Value::Null),
            ("effort", json!("high")),
            ("speed", Value::Null),
            ("required", json!([])),
            ("required", json!(["other"])),
            ("planned", json!(["other"])),
            ("checks", json!({})),
            ("checks", json!({"unit":"skipped"})),
            ("checks", json!({"unit":"pass","lint":"fail"})),
            ("outcome", json!("failed")),
            ("outcome", json!("unknown")),
            ("censored", json!(true)),
            ("corrections", Value::Null),
            ("attempt_ms", json!([])),
            ("latency_ms", json!(0)),
            ("latency_ms", json!(DAY + 1)),
            ("latency_ms", json!(1.5)),
            ("review_ms", Value::Null),
            ("review_ms", json!(-1)),
            ("observed_at_ms", Value::Null),
            ("observed_at_ms", json!(NOW + 1)),
        ] {
            let mut data = batch(4);
            data["rows"][0][field] = value.clone();
            assert_eq!(count(&data), 0, "{field}: {value}");
        }
    }

    #[test]
    fn batch_must_be_complete_and_observed() {
        for (field, value) in [
            ("kind", json!("simulated")),
            ("kind", json!("projected")),
            ("kind", Value::Null),
            ("compare_models", json!(true)),
            ("baseline_window_ms", json!(0)),
            ("candidate_window_ms", Value::Null),
            ("expected_ids", json!(["t0", "t1", "t2"])),
            ("expected_ids", json!(["t0", "t1", "t2", "t2"])),
            ("rows", json!([])),
        ] {
            let mut data = batch(4);
            data[field] = value.clone();
            assert_eq!(count(&data), 0, "{field}: {value}");
        }
        let mut missing = batch(4);
        missing["rows"].as_array_mut().unwrap().pop();
        assert_eq!(count(&missing), 0);
        for malformed in [Value::Null, json!([]), json!("observed"), json!({})] {
            assert_eq!(count(&malformed), 0, "{malformed}");
        }
    }

    #[test]
    fn suppression_stays_within_its_cohort_and_request() {
        let mut data = batch(6);
        for row in data["rows"].as_array_mut().unwrap().iter_mut().skip(6) {
            row["provider"] = json!("claude");
            row["model"] = json!("b");
        }
        assert_eq!(count(&data), 12);
        data["rows"][0]["outcome"] = json!("failed");
        let rows = for_route(&request(), &data);
        assert_eq!(rows.as_array().unwrap().len(), 6);
        assert!(rows.as_array().unwrap().iter().all(|r| r["model"] == "b"));

        for (field, value) in [
            ("task_kind", json!("tests")),
            ("task_kind", Value::Null),
            ("stage", json!("review")),
            ("models", json!([])),
            ("models", json!([{"id":"a","provider":"claude"}])),
        ] {
            let mut input = request();
            input[field] = value.clone();
            assert_eq!(for_route(&input, &batch(3)), json!([]), "{field}: {value}");
        }
    }

    #[test]
    fn row_order_does_not_matter() {
        let mut data = batch(4);
        for (i, row) in data["rows"].as_array_mut().unwrap().iter_mut().enumerate() {
            row["latency_ms"] = json!(10_000 + i);
        }
        let expected = for_route(&request(), &data);
        data["rows"].as_array_mut().unwrap().reverse();
        data["expected_ids"].as_array_mut().unwrap().reverse();
        assert_eq!(for_route(&request(), &data), expected);
    }
}
