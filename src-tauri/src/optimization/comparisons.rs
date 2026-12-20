//! T206's display subset of T203 task comparisons. The host supplies separate
//! windows. Neither the audit trail nor any verification v1 decision is exported.

use super::{bridge, metrics, Host, Provider};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_BATCHES: usize = 8;

#[derive(Deserialize, Serialize)]
pub(super) struct VerificationAggregate {
    kind: String,
    compare_models: bool,
    cohorts: Vec<Cohort>,
    unconfirmed_models: Vec<Unconfirmed>,
    matched_merges: u64,
    baseline: Totals,
    candidate: Totals,
    insufficient_coverage: bool,
    regressions: Vec<String>,
    compute_per_merge_savings_pct: Option<f64>,
    target_30_pct_met: bool,
}

#[derive(Deserialize, Serialize)]
struct Totals {
    accepted_per_hour: Option<f64>,
    merges_per_hour: Option<f64>,
    compute_ms_per_merge: Option<f64>,
    expenditure_usd_micros: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct Cohort {
    project: String,
    cohort: String,
    task: String,
    concurrency: u64,
    provider: String,
    subscription: String,
    baseline_model: String,
    candidate_model: String,
}

#[derive(Deserialize, Serialize)]
struct Unconfirmed {
    id: String,
    side: String,
    #[serde(skip_deserializing)]
    reported_model: (),
}

pub(super) fn verification(host: &Host<'_>) -> Option<Vec<VerificationAggregate>> {
    let batches = host.verification.filter(|v| v.len() <= MAX_BATCHES)?;
    // Do not silently drop a failed comparison from a set of windows.
    batches.iter().map(|input| aggregate(host, input)).collect()
}

fn aggregate(host: &Host<'_>, input: &str) -> Option<VerificationAggregate> {
    if input.len() > bridge::MAX_BATCH_BYTES {
        return None;
    }
    let mut request: Value = serde_json::from_str(input).ok()?;
    if request.get("verification_v1").is_some() {
        return None;
    }
    let rows = request.get_mut("rows")?.as_array_mut()?;
    if rows.len() > 512 {
        return None;
    }
    let mut pairs = BTreeMap::new();
    for row in rows {
        // T203 joins by ID alone. Scope IDs before pairing, even for unmatched
        // rows, and never let an unregistered project enter the shared totals.
        let key = row["project"].as_str()?;
        if key.eq_ignore_ascii_case("unknown") {
            return None;
        }
        let project = host.projects.iter().find(|p| p.key == key)?;
        let id = row["id"].as_str()?;
        if id.len() > 128 || id.trim().is_empty() {
            return None;
        }
        let next = pairs.len() + 1;
        let pair = pairs.entry((project.alias, id.to_owned())).or_insert(next);
        row["id"] = Value::String(format!("Pair {pair}"));
        row["project"] = Value::String(format!("Project {}", project.alias));
        if !row["model"].as_str().is_some_and(bridge::public_model) {
            row["model_confirmed"] = Value::Bool(false);
        }
    }
    // Only deserialize the display contract. Signed compute changes, coverage,
    // regression vetoes, unknown totals and the descriptive target come from T203.
    let output = metrics::aggregate(&request.to_string()).ok()?;
    let mut report: VerificationAggregate = serde_json::from_value(output).ok()?;
    redact_cohorts(host, &mut report.cohorts);
    Some(report)
}

// Preserve equality within a comparison without disclosing user-supplied
// workload labels, subscriptions or private model IDs. A catalog match permits
// display only. It never populates account usage or establishes confirmation.
fn redact_cohorts(host: &Host<'_>, groups: &mut [Cohort]) {
    let mut labels = BTreeMap::<_, BTreeMap<String, usize>>::new();
    let mut alias = |category: &'static str, raw: &mut String| {
        let entries = labels.entry(category).or_default();
        let next = entries.len() + 1;
        let number = entries.entry(std::mem::take(raw)).or_insert(next);
        *raw = format!("{category} {number}");
    };
    for group in groups {
        alias("Cohort", &mut group.cohort);
        alias("Task", &mut group.task);
        alias("Plan", &mut group.subscription);
        for model in [&mut group.baseline_model, &mut group.candidate_model] {
            let known = host
                .providers
                .filter(|p| p.len() <= bridge::MAX_RESOURCES)
                .unwrap_or_default()
                .iter()
                .any(|p| {
                    matches!(
                        (group.provider.as_str(), p.provider),
                        ("codex", Provider::Codex) | ("claude", Provider::Claude)
                    ) && p.public_models.len() <= bridge::MAX_PUBLIC_MODELS
                        && p.public_models.contains(&model.as_str())
                });
            if !known {
                alias("Model", model);
            }
        }
        if !matches!(group.provider.as_str(), "codex" | "claude") {
            alias("Provider", &mut group.provider);
        }
    }
}
