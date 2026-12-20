//! Pure aggregation of normalized orchestration benchmark rows. No provider I/O.
use serde_json::{json, Value};
use std::collections::BTreeMap;

const METRICS: &[&str] = &[
    "startup_ms", "coordination_ms", "first_useful_ms", "verified_ms", "elapsed_ms",
    "defects", "escapes", "passed", "tests", "retries", "reviews", "human_actions",
    "context_bytes", "input_tokens", "output_tokens", "usage_pct", "parallel_efficiency",
];

fn verified(row: &Value) -> bool {
    row["status"] == "verified"
        && row["tests"].as_u64().is_some_and(|n| n > 0)
        && row["tests"] == row["passed"]
        && row["verified_ms"].as_f64().is_some_and(|ms| ms >= 0.0)
        && (row["escapes"].as_u64() == Some(0)
            || (row["config"] == "baseline" && row["escapes"].is_null()))
}

fn median(rows: &[&Value], field: &str) -> Value {
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(n) = row[field].as_f64().filter(|n| *n >= 0.0) else {
            return json!("unknown");
        };
        values.push(n);
    }
    values.sort_by(f64::total_cmp);
    let left = values[(values.len() - 1) / 2];
    let right = values[values.len() / 2];
    json!(left + (right - left) / 2.0)
}

/// Accept the runner's JSON array or {"runs": [...]}. Unknown observations
/// remain unknown. A failed gate suppresses the entire group's verified time.
pub fn report(input: &Value) -> Value {
    let Some(runs) = input.as_array().or_else(|| input.get("runs")?.as_array()) else {
        return json!({"status":"invalid", "rows":[]});
    };
    let mut groups = BTreeMap::new();
    for row in runs {
        let (Some(config), Some(phase), Some(fault)) = (
            row["config"].as_str(),
            row["phase"].as_str(),
            row["injection"].as_str(),
        ) else {
            return json!({"status":"invalid", "rows":[]});
        };
        groups.entry((config, phase, fault)).or_insert_with(Vec::new).push(row);
    }
    let mut rows = Vec::new();
    for ((config, phase, fault), sample) in groups {
        let passed = sample.iter().filter(|r| verified(r)).count();
        let abandoned = sample.iter().filter(|r| r["status"] == "abandoned").count();
        let mut summary = json!({
            "config":config, "phase":phase, "injection":fault,
            "verified":passed, "abandoned":abandoned,
            "failed":sample.len() - passed - abandoned,
        });
        for &field in METRICS {
            summary[field] = if field == "verified_ms" && passed != sample.len() {
                json!("unknown")
            } else {
                median(&sample, field)
            };
        }
        rows.push(summary);
    }
    json!({"status":"ok", "rows":rows})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_telemetry_and_failed_gates() {
        let mut run = json!({"config":"automatic","phase":"cold","injection":"none",
            "status":"verified","tests":1,"passed":1,"escapes":0,"verified_ms":4});
        let mut runs = vec![run.clone()];
        run["verified_ms"] = json!(8);
        runs.push(run.clone());
        let result = report(&json!({"runs":runs}));
        assert_eq!(result["rows"][0]["verified_ms"], 6.0);
        assert_eq!(result["rows"][0]["input_tokens"], "unknown");
        run["escapes"] = json!(1);
        runs.push(run);
        let result = report(&json!(runs));
        assert_eq!(result["rows"][0]["failed"], 1);
        assert_eq!(result["rows"][0]["verified_ms"], "unknown");
        assert_eq!(report(&Value::Null)["status"], "invalid");
    }
}
