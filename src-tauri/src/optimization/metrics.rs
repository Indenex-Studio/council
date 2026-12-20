//! Read-only verification shadow report. Call once per evidence kind and comparable
//! window. Example request (one side only returns insufficient coverage):
//! ```json
//! {"baseline_window_ms":60000,"candidate_window_ms":60000,"rows":[
//!   {"kind":"simulated","side":"candidate","id":"a","project":"p","cohort":"small",
//!    "task":"fix","concurrency":2,"model_confirmed":true,"corrections":0,
//!    "idle_ms":5,"review_caught":1,"review_escaped":0,
//!    "provider":"vendor","model":"m","subscription":"plan","required":["unit"],
//!    "checks":{"unit":"pass"},"outcome":"merged","attempt_ms":[40,20],
//!    "latency_ms":100,"queue_ms":10,"interventions":0,"duplicates":0,
//!    "artifact_hits":1,"restore_ms":5,"adopted":true,"bottleneck":"queue"}]}
//! ```
//! Caller supplies stable workload/risk cohort, authoritative requirements and
//! total verification compute per attempt (including restore). An attempt before
//! the last counts as a retry cost. Optional expenditure_usd_micros is all-in.
//! Outcomes: merged, accepted (unmerged), failed, unknown. Check outcomes: pass,
//! fail, skipped or unknown. Missing and skipped required checks are omissions.
//! Optional planned names describe a shadow selection. A required check absent
//! from that selection is flagged even if it ran in the full verification run.
//! task is a task class. concurrency is the positive worker count. Set
//! model_confirmed only for an explicitly established provider/model pair in
//! that evidence kind. Missing confirmation excludes the row from all totals.
//! Optional compare_models:true on the request allows descriptive model-only
//! differences. All rates use the whole side's window (day = 24 hours).
//! idle_ms excludes queue time. corrections counts explicit correction rounds.
//! review_caught and review_escaped count validated defects found during review
//! and after it. Effectiveness is caught / (caught + escaped). Missing counters
//! and empty denominators yield null. No token, pricing or usage estimates.
//! Use unique JSON keys. Windows cover the whole batch, including failed work.
//!
//! Verification v1 projection (audit only)
//!
//! After upstream schema validation and evaluation, pass one exchange as
//! `json!({"kind":"simulated","verification_v1":{"plan":plan,"results":[result],"decision":decision}})`
//! serialized to a string. Supply the kind separately from the wire documents.
//! Use simulated for T199 examples. Never mix this envelope with task rows.
//! plan.repository → project, integration_candidate → id, required_checks[].check_id
//! → required. Each result contributes its check_id, literal outcome and duration_ms
//! once to reported_checks and the outcome counts. The duration sum is reported
//! check time only. decision is copied verbatim, including missing and invalidated.
//! A reported pass does not establish reuse. Missing evidence in a decision does
//! not establish a skipped execution. No planned selection, task outcome, attempts,
//! compute, windows, model usage or costs are inferred. Both task summaries stay null.
//! Limits per exchange are 64 requirements and 64 result records.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, &'static str>;

fn label(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 128)
        .ok_or("invalid label")
}

// At most 512 rows x 32 attempts. Even summed compute fits exactly in 53 bits.
fn number(v: &Value) -> Result<u64> {
    v.as_u64()
        .filter(|n| *n <= 100_000_000_000)
        .ok_or("invalid count or duration")
}

fn names(v: &Value) -> Result<BTreeSet<&str>> {
    let list = v
        .as_array()
        .filter(|a| a.len() <= 64)
        .ok_or("invalid check list")?;
    let set = list.iter().map(label).collect::<Result<BTreeSet<_>>>()?;
    if list.len() != set.len() {
        return Err("duplicate check name");
    }
    Ok(set)
}

fn optional(v: &Value) -> Result<Option<u64>> {
    if v.is_null() {
        Ok(None)
    } else {
        number(v).map(Some)
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Cohort<'a> {
    project: &'a str,
    workload: &'a str,
    task: &'a str,
    concurrency: u64,
    provider: &'a str,
    subscription: &'a str,
    baseline_model: &'a str,
    candidate_model: &'a str,
}

struct Row<'a> {
    raw: &'a Value,
    model: Option<&'a str>,
    concurrency: u64,
    idle: Option<u64>,
    corrections: Option<u64>,
    caught: Option<u64>,
    escaped: Option<u64>,
    required: BTreeSet<&'a str>,
    omissions: Vec<&'a str>,
    failed: Vec<&'a str>,
    unknown: Vec<&'a str>,
    compute: u64,
    retries: usize,
    accepted: bool,
    merged: bool,
    unknown_outcome: bool,
    latency: u64,
    queue: u64,
    interventions: u64,
    duplicates: u64,
    hits: u64,
    restore: u64,
    cost: Option<u64>,
}

const MATCH_FIELDS: [&str; 5] = ["project", "cohort", "provider", "task", "subscription"];

impl<'a> Row<'a> {
    fn parse(v: &'a Value) -> Result<Self> {
        for field in MATCH_FIELDS {
            label(&v[field])?;
        }
        label(&v["bottleneck"])?;
        let model = if v["model"].is_null() {
            None
        } else {
            Some(label(&v["model"])?)
        };
        let model = model.filter(|m| {
            v["model_confirmed"] == true
                && !m.eq_ignore_ascii_case("unknown")
                && v["provider"] != "unknown"
        });
        let concurrency = number(&v["concurrency"])?;
        if concurrency == 0 {
            return Err("zero concurrency");
        }
        let idle = optional(&v["idle_ms"])?;
        v["adopted"].as_bool().ok_or("expected adoption flag")?;
        let required = names(&v["required"])?;
        let planned = v.get("planned").map(names).transpose()?;
        let checks = v["checks"]
            .as_object()
            .filter(|m| m.len() <= 64)
            .ok_or("invalid checks")?;
        let omissions = required
            .iter()
            .copied()
            .filter(|name| {
                planned.as_ref().is_some_and(|set| !set.contains(*name))
                    || !checks.contains_key(*name)
                    || checks[*name] == "skipped"
            })
            .collect();
        let mut failed = Vec::new();
        let mut unknown = Vec::new();
        for (name, status) in checks {
            if name.trim().is_empty() || name.len() > 128 {
                return Err("invalid check name");
            }
            match status.as_str() {
                Some("pass" | "skipped") => (),
                Some("fail") => failed.push(name.as_str()),
                _ => unknown.push(name.as_str()),
            }
        }
        failed.sort_unstable();
        unknown.sort_unstable();
        let attempts = v["attempt_ms"]
            .as_array()
            .filter(|a| (1..=32).contains(&a.len()))
            .ok_or("invalid attempts")?;
        let compute = attempts.iter().map(number).sum::<Result<u64>>()?;
        let latency = number(&v["latency_ms"])?;
        let queue = number(&v["queue_ms"])?;
        if queue + idle.unwrap_or(0) > latency {
            return Err("queue plus idle exceeds latency");
        }
        let outcome = v["outcome"].as_str();
        Ok(Self {
            raw: v,
            model,
            concurrency,
            idle,
            corrections: optional(&v["corrections"])?,
            caught: optional(&v["review_caught"])?,
            escaped: optional(&v["review_escaped"])?,
            required,
            omissions,
            failed,
            unknown,
            compute,
            retries: attempts.len() - 1,
            accepted: matches!(outcome, Some("accepted" | "merged")),
            merged: outcome == Some("merged"),
            unknown_outcome: !matches!(outcome, Some("accepted" | "merged" | "failed")),
            latency,
            queue,
            interventions: number(&v["interventions"])?,
            duplicates: number(&v["duplicates"])?,
            hits: number(&v["artifact_hits"])?,
            restore: number(&v["restore_ms"])?,
            cost: optional(&v["expenditure_usd_micros"])?,
        })
    }

    fn incomplete(&self) -> bool {
        self.required.is_empty()
            || self.unknown_outcome
            || !self.unknown.is_empty()
            || !self.omissions.is_empty()
    }

    fn first_pass(&self) -> bool {
        self.accepted
            && self.corrections == Some(0)
            && self.retries == 0
            && self.failed.is_empty()
            && !self.incomplete()
    }

    fn audit(&self) -> Value {
        json!({"required":self.required,"planned":self.raw["planned"],"checks":self.raw["checks"],"false_omissions":self.omissions,
            "failed_checks":self.failed,"unknown_checks":self.unknown,"unknown_outcome":self.unknown_outcome,
            "insufficient_coverage":self.incomplete(),"outcome":self.raw["outcome"],"retries":self.retries,
            "compute_ms":self.compute,"project":self.raw["project"],"cohort":self.raw["cohort"],
            "task":self.raw["task"],"concurrency":self.concurrency,
            "model":self.model,"model_confirmed":self.model.is_some(),"reported_model":self.raw["model"],"provider":self.raw["provider"],"subscription":self.raw["subscription"]})
    }
}

fn ratio(n: u64, d: usize) -> Option<f64> {
    (d > 0).then(|| n as f64 / d as f64)
}

// Conventional midpoint median and nearest-rank p95.
fn distribution(mut values: Vec<u64>) -> Option<(f64, u64)> {
    let n = values.len();
    if n == 0 {
        return None;
    }
    values.sort_unstable();
    Some((
        (values[(n - 1) / 2] + values[n / 2]) as f64 / 2.,
        values[n - 1 - n / 20],
    ))
}

#[derive(Default)]
struct Stats<'a> {
    compute: u64,
    accepted: usize,
    merges: usize,
    failures: usize,
    retries: usize,
    first: usize,
    interventions: u64,
    duplicates: u64,
    hits: u64,
    restore: u64,
    idle: Option<u64>,
    corrections: Option<u64>,
    caught: Option<u64>,
    escaped: Option<u64>,
    latency: Vec<u64>,
    queue: Vec<u64>,
    cost: Option<u64>,
    projects: BTreeSet<&'a str>,
    adopted: BTreeSet<&'a str>,
    bottlenecks: BTreeMap<&'a str, usize>,
}

impl<'a> Stats<'a> {
    fn add(&mut self, r: &Row<'a>) {
        self.compute += r.compute;
        self.accepted += r.accepted as usize;
        self.merges += r.merged as usize;
        self.failures += (!r.accepted && !r.unknown_outcome) as usize;
        self.retries += r.retries;
        self.first += r.first_pass() as usize;
        self.interventions += r.interventions;
        self.duplicates += r.duplicates;
        self.hits += r.hits;
        self.restore += r.restore;
        let total = |previous: Option<u64>, next: Option<u64>| {
            if self.latency.is_empty() {
                next
            } else {
                previous.zip(next).map(|(a, b)| a + b)
            }
        };
        self.cost = total(self.cost, r.cost);
        self.idle = total(self.idle, r.idle);
        self.corrections = total(self.corrections, r.corrections);
        self.caught = total(self.caught, r.caught);
        self.escaped = total(self.escaped, r.escaped);
        self.latency.push(r.latency);
        self.queue.push(r.queue);
        let project = r.raw["project"].as_str().unwrap();
        self.projects.insert(project);
        if r.raw["adopted"] == true {
            self.adopted.insert(project);
        }
        *self
            .bottlenecks
            .entry(r.raw["bottleneck"].as_str().unwrap())
            .or_default() += 1;
    }

    fn effectiveness(&self) -> Option<f64> {
        let caught = self.caught?;
        let known = caught + self.escaped?;
        (known > 0).then(|| caught as f64 / known as f64)
    }

    fn report(&self, window: u64) -> Value {
        let n = self.latency.len();
        let latency = distribution(self.latency.clone());
        let queue = distribution(self.queue.clone());
        json!({
            "tasks":n,"accepted":self.accepted,"merges":self.merges,"failures":self.failures,
            "compute_ms":self.compute,"compute_ms_per_accepted":ratio(self.compute,self.accepted),
            "compute_ms_per_merge":ratio(self.compute,self.merges),"retries":self.retries,
            "latency_median_ms":latency.map(|p|p.0),"latency_p95_ms":latency.map(|p|p.1),
            "queue_median_ms":queue.map(|p|p.0),"queue_p95_ms":queue.map(|p|p.1),
            "interventions":self.interventions,"first_pass_rate":self.corrections.and_then(|_|ratio(self.first as u64,n)),
            "first_pass_count":self.corrections.map(|_|self.first),"corrections":self.corrections,
            "review_caught":self.caught,"review_escaped":self.escaped,"review_effectiveness":self.effectiveness(),
            "idle_ms":self.idle,"queue_ms":self.queue.iter().sum::<u64>(),
            "accepted_per_day":(n>0).then(||self.accepted as f64*86400000./window as f64),
            "merges_per_day":(n>0).then(||self.merges as f64*86400000./window as f64),
            "accepted_per_hour":(n>0).then(||self.accepted as f64*3600000./window as f64),
            "merges_per_hour":(n>0).then(||self.merges as f64*3600000./window as f64),
            "expenditure_usd_micros":self.cost,"projects":self.projects.len(),"adopted_projects":self.adopted,
            "duplicates":self.duplicates,"artifact_hits":self.hits,"restore_ms":self.restore,
            "bottlenecks":self.bottlenecks
        })
    }
}

// Check the join keys only. The verifier owns policy, validity and attestation.
fn verification_report(kind: &Value, exchange: &Value) -> Result<Value> {
    let kind = evidence_kind(kind)?;
    let plan = &exchange["plan"];
    let decision = &exchange["decision"];
    let results = exchange["results"]
        .as_array()
        .filter(|v| v.len() <= 64)
        .ok_or("invalid v1 results")?;
    for doc in [plan, decision].into_iter().chain(results) {
        if doc["schema_version"] != 1 {
            return Err("expected verification v1");
        }
        for key in [
            "repository",
            "integration_candidate",
            "source_revision",
            "base_revision",
            "policy_revision",
        ] {
            if label(&doc[key])? != label(&plan[key])? {
                return Err("mixed v1 exchange");
            }
        }
    }
    let required = plan["required_checks"]
        .as_array()
        .filter(|v| v.len() <= 64)
        .ok_or("invalid v1 requirements")?
        .iter()
        .map(|c| label(&c["check_id"]))
        .collect::<Result<Vec<_>>>()?;
    let mut checks = Vec::new();
    let mut counts = BTreeMap::new();
    let mut duration = 0_u64;
    for result in results {
        let check_id = label(&result["check_id"])?;
        let outcome = label(&result["outcome"])?;
        let ms = number(&result["duration_ms"])?;
        duration += ms;
        *counts.entry(outcome).or_insert(0_usize) += 1;
        checks.push(json!({"check_id":check_id,"outcome":outcome,"duration_ms":ms}));
    }
    Ok(json!({
        "kind":kind,"baseline":null,"candidate":null,"cohorts":[],
        "insufficient_coverage":true,"compute_per_merge_savings_pct":null,"target_30_pct_met":false,
        "verification_v1":{
            "project":plan["repository"],"id":plan["integration_candidate"],"required":required,
            "reported_checks":checks,"outcome_counts":counts,
            "reported_duration_sum_ms":(!results.is_empty()).then_some(duration),
            "decision":decision
        }
    }))
}

fn evidence_kind(v: &Value) -> Result<&str> {
    let kind = label(v)?;
    if !matches!(kind, "observed" | "projected" | "simulated") {
        return Err("invalid evidence kind");
    }
    Ok(kind)
}

/// Aggregate one verification v1 exchange (see module docs) or up to 512 rows in 1 MiB. Each ID pairs one baseline with one
/// candidate, with identical dimensions and requirements. Only matched pairs
/// enter totals. Use "unknown" for missing matching dimensions to block
/// a target claim. A complete batch with at least two matched merges is the
/// minimum descriptive comparison. Only observed evidence can meet the target.
/// Results never authorize changing checks or policy.
pub fn aggregate(input: &str) -> Result<Value> {
    if input.len() > 1_048_576 {
        return Err("batch too large");
    }
    let request: Value = serde_json::from_str(input).map_err(|_| "invalid JSON")?;
    if let Some(exchange) = request.get("verification_v1") {
        if request.as_object().map(|o| o.len()) != Some(2) {
            return Err("expected kind and verification_v1 only");
        }
        return verification_report(&request["kind"], exchange);
    }
    let bw = number(&request["baseline_window_ms"])?;
    let cw = number(&request["candidate_window_ms"])?;
    if bw == 0 || cw == 0 {
        return Err("empty window");
    }
    let rows = request["rows"]
        .as_array()
        .filter(|a| (1..=512).contains(&a.len()))
        .ok_or("invalid row count")?;
    let kind = evidence_kind(&rows[0]["kind"])?;
    let mut pairs = BTreeMap::new();
    for v in rows {
        if v["kind"] != kind {
            return Err("mixed evidence");
        }
        let id = label(&v["id"])?;
        let pair = pairs.entry(id).or_insert((None, None));
        let slot = match label(&v["side"])? {
            "baseline" => &mut pair.0,
            "candidate" => &mut pair.1,
            _ => return Err("invalid side"),
        };
        if slot.replace(Row::parse(v)?).is_some() {
            return Err("duplicate side for ID");
        }
    }

    let (mut b, mut c) = (Stats::default(), Stats::default());
    let compare_models = request["compare_models"] == true;
    let mut groups: BTreeMap<Cohort, (Stats, Stats)> = BTreeMap::new();
    let mut unconfirmed = Vec::new();
    let mut audits = Vec::new();
    let mut insufficient = false;
    let mut regressions = BTreeSet::new();
    let mut matched_merges = 0;
    for (id, (base, candidate)) in pairs {
        for row in base
            .iter()
            .chain(candidate.iter())
            .filter(|r| r.model.is_none())
        {
            unconfirmed
                .push(json!({"id":id,"side":row.raw["side"],"reported_model":row.raw["model"]}));
        }
        let matched = base.as_ref().zip(candidate.as_ref()).filter(|(x, y)| {
            x.model.is_some()
                && y.model.is_some()
                && (compare_models || x.model == y.model)
                && x.concurrency == y.concurrency
                && x.required == y.required
                && MATCH_FIELDS
                    .iter()
                    .all(|&f| x.raw[f] != "unknown" && x.raw[f] == y.raw[f])
        });
        audits.push(json!({"id":id,"matched":matched.is_some(),
            "baseline":base.as_ref().map(Row::audit),"candidate":candidate.as_ref().map(Row::audit)}));
        if let Some(y) = &candidate {
            if !y.omissions.is_empty() {
                regressions.insert("false_omission");
            }
            if !y.failed.is_empty() {
                regressions.insert("failed_check");
            }
        }
        let Some((x, y)) = matched else {
            insufficient = true;
            continue;
        };
        let key = Cohort {
            project: x.raw["project"].as_str().unwrap(),
            workload: x.raw["cohort"].as_str().unwrap(),
            provider: x.raw["provider"].as_str().unwrap(),
            subscription: x.raw["subscription"].as_str().unwrap(),
            task: x.raw["task"].as_str().unwrap(),
            concurrency: x.concurrency,
            baseline_model: x.model.unwrap(),
            candidate_model: y.model.unwrap(),
        };
        let (left, right) = groups.entry(key).or_default();
        left.add(x);
        right.add(y);
        insufficient |=
            x.incomplete() || y.incomplete() || x.corrections.is_none() || y.corrections.is_none();
        if x.accepted && !y.accepted && !y.unknown_outcome {
            regressions.insert("lost_acceptance");
        }
        if x.merged && !y.merged && !y.unknown_outcome {
            regressions.insert("lost_merge");
        }
        if x.first_pass() && y.corrections.is_some() && !y.first_pass() && !y.incomplete() {
            regressions.insert("first_pass");
        }
        matched_merges += (x.merged && y.merged) as usize;
        b.add(x);
        c.add(y);
    }
    insufficient |= matched_merges < 2 || b.compute == 0;
    let mut check_regressions = |b: &Stats, c: &Stats| {
        for (name, worse) in [
            (
                "corrections",
                c.corrections
                    .zip(b.corrections)
                    .is_some_and(|(new, old)| new > old),
            ),
            (
                "idle",
                c.idle.zip(b.idle).is_some_and(|(new, old)| new > old),
            ),
            (
                "review_escaped",
                c.escaped.zip(b.escaped).is_some_and(|(new, old)| new > old),
            ),
            (
                "review_effectiveness",
                c.effectiveness()
                    .zip(b.effectiveness())
                    .is_some_and(|(new, old)| new < old),
            ),
            ("retries", c.retries > b.retries),
            ("interventions", c.interventions > b.interventions),
            ("duplicates", c.duplicates > b.duplicates),
            (
                "throughput",
                c.merges as u64 * bw < b.merges as u64 * cw
                    || c.accepted as u64 * bw < b.accepted as u64 * cw,
            ),
            (
                "expenditure",
                c.cost.zip(b.cost).is_some_and(|(new, old)| new > old),
            ),
        ] {
            if worse {
                regressions.insert(name);
            }
        }
        for (name, old, new) in [
            ("latency", &b.latency, &c.latency),
            ("queue", &b.queue, &c.queue),
        ] {
            if let (Some((m, p)), Some((nm, np))) =
                (distribution(old.clone()), distribution(new.clone()))
            {
                if nm > m || np > p {
                    regressions.insert(name);
                }
            }
        }
    };
    check_regressions(&b, &c);
    let cohorts:Vec<_>=groups.into_iter().map(|(k,(left,right))|{
        check_regressions(&left,&right);
        json!({"project":k.project,"cohort":k.workload,"provider":k.provider,"subscription":k.subscription,
            "task":k.task,"concurrency":k.concurrency,"baseline_model":k.baseline_model,
            "candidate_model":k.candidate_model,"baseline":left.report(bw),"candidate":right.report(cw)})
    }).collect();
    // Cross multiply for an exact inclusive 30% threshold.
    let old = b.compute as u128 * c.merges as u128;
    let new = c.compute as u128 * b.merges as u128;
    let saving = (!insufficient).then(|| 100. * (old as f64 - new as f64) / old as f64);
    let met = !compare_models
        && kind == "observed"
        && !insufficient
        && regressions.is_empty()
        && 10 * new <= 7 * old;
    Ok(
        json!({"kind":kind,"pairs":audits,"cohorts":cohorts,"unconfirmed_models":unconfirmed,"compare_models":compare_models,"matched_merges":matched_merges,
        "baseline":b.report(bw),"candidate":c.report(cw),"insufficient_coverage":insufficient,
        "regressions":regressions,"compute_per_merge_savings_pct":saving,"target_30_pct_met":met}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verbatim docs/verification/v1/examples/{plan,result,decision}.json
    // from Studio 34b3b5a9440ffba50761a0fc9e416a100e2837d1.
    fn v1_fixture() -> Value {
        let plan:Value=serde_json::from_str(r#"{
  "schema_version": 1,
  "repository": "example/project",
  "source_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "base_revision": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "integration_candidate": "cccccccccccccccccccccccccccccccccccccccc",
  "policy_revision": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
  "required_checks": [
    {
      "check_id": "core.test",
      "input_fingerprint": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
      "recipe_version": "1",
      "platform": "linux-x86_64",
      "dependencies": [],
      "required_artifacts": [],
      "selection_reason": "Core source changed"
    }
  ],
  "exclusions": []
}
"#).unwrap();
        let result: Value = serde_json::from_str(
            r#"{
  "schema_version": 1,
  "repository": "example/project",
  "source_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "base_revision": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "integration_candidate": "cccccccccccccccccccccccccccccccccccccccc",
  "policy_revision": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
  "check_id": "core.test",
  "input_fingerprint": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
  "recipe_version": "1",
  "platform": "linux-x86_64",
  "actual_inputs": {
    "source_tree": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "dependencies": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "environment": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "toolchain": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "flags": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "recipe": "sha256:1111111111111111111111111111111111111111111111111111111111111111"
  },
  "provenance": {
    "executor": "fixture",
    "run_id": "run-1"
  },
  "outcome": "passed",
  "artifacts": [],
  "duration_ms": 120,
  "completed_at": "2026-12-19T10:00:00Z",
  "valid_until": "2026-12-19T11:00:00Z",
  "failure": null
}
"#,
        )
        .unwrap();
        let decision: Value = serde_json::from_str(
            r#"{
  "schema_version": 1,
  "repository": "example/project",
  "source_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "base_revision": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "integration_candidate": "cccccccccccccccccccccccccccccccccccccccc",
  "policy_revision": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
  "status": "requires_verification",
  "reasons": [
    "No independent executor attestation"
  ],
  "reused": [],
  "invalidated": [],
  "missing": [
    "core.test"
  ]
}
"#,
        )
        .unwrap();
        json!({"kind":"simulated","verification_v1":{"plan":plan,"results":[result],"decision":decision}})
    }

    #[test]
    fn pinned_v1_exchange_reports_only_supplied_evidence() {
        let input = v1_fixture();
        let exchange = &input["verification_v1"];
        let r = report(&input);
        let audit = &r["verification_v1"];
        assert_eq!(r["kind"], "simulated");
        assert_eq!(audit["project"], "example/project");
        assert_eq!(audit["id"], exchange["plan"]["integration_candidate"]);
        assert_eq!(audit["required"], json!(["core.test"]));
        assert_eq!(
            audit["reported_checks"],
            json!([{"check_id":"core.test","outcome":"passed","duration_ms":120}])
        );
        assert_eq!(audit["outcome_counts"], json!({"passed":1}));
        assert_eq!(audit["reported_duration_sum_ms"], 120);
        assert_eq!(audit["decision"], exchange["decision"]);
        assert_eq!(audit["decision"]["status"], "requires_verification");
        assert_eq!(audit["decision"]["missing"], json!(["core.test"]));
        assert_eq!(r["insufficient_coverage"], true);
        assert_eq!(r["target_30_pct_met"], false);
        assert_eq!(r["cohorts"], json!([]));
        for key in ["candidate", "baseline", "compute_per_merge_savings_pct"] {
            assert_eq!(r.get(key), Some(&Value::Null));
        }
    }

    #[test]
    fn v1_rejects_mixed_inputs_and_preserves_absence() {
        let mut v = v1_fixture();
        v["rows"] = json!([]);
        assert!(aggregate(&v.to_string()).is_err());
        v.as_object_mut().unwrap().remove("rows");
        v["verification_v1"]["results"][0]["source_revision"] =
            json!("dddddddddddddddddddddddddddddddddddddddd");
        assert_eq!(aggregate(&v.to_string()), Err("mixed v1 exchange"));
        v["verification_v1"]["results"] = json!([]);
        assert!(report(&v)["verification_v1"]["reported_duration_sum_ms"].is_null());
    }

    fn batch(n: usize) -> Value {
        let mut rows = Vec::new();
        for id in 0..n {
            for (side, ms) in [("baseline", 100), ("candidate", 70)] {
                rows.push(json!({"id":id.to_string(),"kind":"observed","side":side,
                    "project":"p","cohort":"small","provider":"vendor","model":"m",
                    "task":"fix","concurrency":2,"model_confirmed":true,"idle_ms":5,
                    "corrections":0,"review_caught":2,"review_escaped":0,
                    "subscription":"plan","required":["unit","lint"],
                    "checks":{"unit":"pass","lint":"pass"},"outcome":"merged",
                    "attempt_ms":[ms],"latency_ms":200,"queue_ms":10,
                    "interventions":0,"duplicates":0,"artifact_hits":1,"restore_ms":5,
                    "adopted":true,"bottleneck":"queue","expenditure_usd_micros":10}));
            }
        }
        json!({"baseline_window_ms":60000,"candidate_window_ms":60000,"rows":rows})
    }

    fn report(v: &Value) -> Value {
        aggregate(&v.to_string()).unwrap()
    }

    #[test]
    fn inclusive_thirty_percent_and_regression_vetoes() {
        let mut v = batch(2);
        assert_eq!(report(&v)["target_30_pct_met"], true);
        v["rows"][1]["attempt_ms"] = json!([71]);
        assert_eq!(report(&v)["target_30_pct_met"], false);
        v["rows"][1]["attempt_ms"] = json!([10]);
        for (field, value) in [
            ("latency_ms", json!(201)),
            ("queue_ms", json!(11)),
            ("interventions", json!(1)),
            ("duplicates", json!(1)),
            ("expenditure_usd_micros", json!(11)),
            ("attempt_ms", json!([5, 5])),
            ("outcome", json!("failed")),
            ("checks", json!({"unit":"fail","lint":"pass"})),
        ] {
            let mut w = v.clone();
            w["rows"][1][field] = value;
            let r = report(&w);
            assert_eq!(r["target_30_pct_met"], false, "{field}");
            assert!(!r["regressions"].as_array().unwrap().is_empty(), "{field}");
        }
        v["candidate_window_ms"] = json!(60001);
        assert_eq!(report(&v)["regressions"], json!(["throughput"]));
    }

    #[test]
    fn shadow_plan_cannot_hide_behind_a_passing_full_run() {
        let mut v = batch(2);
        v["rows"][1]["planned"] = json!(["lint"]);
        let r = report(&v);
        assert_eq!(
            r["pairs"][0]["candidate"]["false_omissions"],
            json!(["unit"])
        );
        assert_eq!(r["regressions"], json!(["false_omission"]));
        assert_eq!(r["target_30_pct_met"], false);
        v["rows"][1]["planned"] = json!(["unit", "lint"]);
        assert_eq!(report(&v)["target_30_pct_met"], true);
        for row in v["rows"].as_array_mut().unwrap() {
            row["subscription"] = json!("unknown");
        }
        assert_eq!(report(&v)["insufficient_coverage"], true);
        assert_eq!(report(&v)["candidate"]["tasks"], 0);
    }

    #[test]
    fn audit_preserves_missing_skipped_unknown_and_failed() {
        let mut v = batch(3);
        v["rows"][1]["checks"] = json!({"unit":"skipped","extra":"fail","other":null});
        v["rows"][1]["outcome"] = Value::Null;
        let r = report(&v);
        let a = &r["pairs"][0]["candidate"];
        assert_eq!(a["false_omissions"], json!(["lint", "unit"]));
        assert_eq!(a["failed_checks"], json!(["extra"]));
        assert_eq!(a["unknown_checks"], json!(["other"]));
        assert_eq!(a["unknown_outcome"], true);
        assert_eq!(r["insufficient_coverage"], true);
        assert!(r["compute_per_merge_savings_pct"].is_null());
        assert_eq!(r["target_30_pct_met"], false);
    }

    #[test]
    fn failed_and_retried_work_is_charged_once() {
        let mut v = batch(4);
        for i in [4, 5] {
            v["rows"][i]["outcome"] = json!("accepted");
        }
        for i in [6, 7] {
            v["rows"][i]["outcome"] = json!("failed");
        }
        v["rows"][7]["attempt_ms"] = json!([50, 40]);
        v["rows"][7]["expenditure_usd_micros"] = Value::Null;
        let r = report(&v);
        let c = &r["candidate"];
        assert_eq!(c["compute_ms_per_accepted"], 100.);
        assert_eq!(c["compute_ms_per_merge"], 150.);
        assert_eq!(c["failures"], 1);
        assert_eq!(c["retries"], 1);
        assert_eq!(c["first_pass_rate"], 0.75);
        assert_eq!(c["merges_per_hour"], 120.);
        assert_eq!(c["accepted_per_hour"], 180.);
        assert_eq!(c["artifact_hits"], 4);
        assert_eq!(c["restore_ms"], 20);
        assert_eq!(c["bottlenecks"]["queue"], 4);
        assert_eq!(c["adopted_projects"], json!(["p"]));
        assert!(c["expenditure_usd_micros"].is_null());
        assert_eq!(r["baseline"]["expenditure_usd_micros"], 40);
        assert_eq!(distribution((1..=20).rev().collect()), Some((10.5, 19)));
    }

    #[test]
    fn unmatched_or_sparse_batches_cannot_claim_savings() {
        for field in MATCH_FIELDS.into_iter().chain(["id", "required", "model"]) {
            let mut v = batch(3);
            v["rows"][1][field] = if field == "required" {
                json!(["unit"])
            } else {
                json!("different")
            };
            let r = report(&v);
            assert_eq!(r["candidate"]["tasks"], 2);
            assert_eq!(r["target_30_pct_met"], false);
            assert_eq!(r["insufficient_coverage"], true);
        }
        let mut v = batch(1);
        assert_eq!(report(&v)["insufficient_coverage"], true);
        v["rows"].as_array_mut().unwrap().pop();
        let r = report(&v);
        assert!(r["baseline"]["compute_ms_per_merge"].is_null());
        assert!(r["candidate"]["latency_p95_ms"].is_null());
    }

    #[test]
    fn evidence_isolation() {
        for kind in ["simulated", "projected"] {
            let mut v = batch(2);
            v["rows"][0]["kind"] = json!(kind);
            assert!(aggregate(&v.to_string()).is_err());
            for row in v["rows"].as_array_mut().unwrap() {
                row["kind"] = json!(kind);
            }
            let r = report(&v);
            assert_eq!(r["kind"], kind);
            assert_eq!(r["target_30_pct_met"], false);
        }
    }

    #[test]
    fn simulated_sol_vs_sonnet() {
        let mut v = batch(2);
        for row in v["rows"].as_array_mut().unwrap() {
            row["kind"] = json!("simulated");
            row["model"] = if row["side"] == "baseline" {
                json!("Sonnet")
            } else {
                json!("Sol")
            };
        }
        assert_eq!(report(&v)["matched_merges"], 0);
        v["compare_models"] = json!(true);
        let r = report(&v);
        assert_eq!(r["kind"], "simulated");
        assert_eq!(r["matched_merges"], 2);
        assert_eq!(r["target_30_pct_met"], false);
        let group = &r["cohorts"][0];
        assert_eq!(group["baseline_model"], "Sonnet");
        assert_eq!(group["candidate_model"], "Sol");
        assert_eq!(group["candidate"]["first_pass_count"], 2);
        assert_eq!(group["candidate"]["accepted_per_day"], 2880.);
        assert_eq!(group["candidate"]["merges_per_day"], 2880.);
        assert_eq!(group["candidate"]["idle_ms"], 10);
        assert_eq!(group["candidate"]["queue_ms"], 20);
        v["rows"][1]["concurrency"] = json!(3);
        assert_eq!(report(&v)["matched_merges"], 1);
    }

    #[test]
    fn unconfirmed_labels_do_not_establish_usage() {
        let mut v = batch(3);
        v["rows"][0]
            .as_object_mut()
            .unwrap()
            .remove("model_confirmed");
        v["rows"][1]["model_confirmed"] = json!(false);
        v["rows"][3]["model"] = Value::Null;
        let r = report(&v);
        assert_eq!(r["unconfirmed_models"].as_array().unwrap().len(), 3);
        assert!(r["pairs"][0]["baseline"]["model"].is_null());
        assert_eq!(r["candidate"]["tasks"], 1);
        assert_eq!(r["target_30_pct_met"], false);
    }

    #[test]
    fn cohort_review_and_correction_regressions() {
        let mut v = batch(4);
        for row in &mut v["rows"].as_array_mut().unwrap()[4..] {
            row["task"] = json!("test");
            row["concurrency"] = json!(3);
        }
        v["rows"][1]["corrections"] = json!(2);
        v["rows"][1]["review_escaped"] = json!(1);
        v["rows"][1]["idle_ms"] = json!(10);
        v["rows"][5]["idle_ms"] = json!(0);
        let r = report(&v);
        assert_eq!(r["cohorts"].as_array().unwrap().len(), 2);
        let fix = &r["cohorts"][0]["candidate"];
        assert_eq!(fix["corrections"], 2);
        assert_eq!(fix["first_pass_count"], 1);
        assert_eq!(fix["review_effectiveness"], 0.8);
        assert_eq!(r["target_30_pct_met"], false);
        assert_eq!(
            r["regressions"],
            json!([
                "corrections",
                "first_pass",
                "idle",
                "review_effectiveness",
                "review_escaped"
            ])
        );
        for field in ["corrections", "review_caught", "idle_ms"] {
            v["rows"][1][field] = Value::Null;
        }
        let r = report(&v);
        for field in [
            "corrections",
            "first_pass_count",
            "review_effectiveness",
            "idle_ms",
        ] {
            assert!(r["candidate"][field].is_null());
        }
    }

    #[test]
    fn bounds_and_determinism() {
        assert!(aggregate(&" ".repeat(1_048_577)).is_err());
        for attempts in [
            json!([]),
            json!([-1]),
            json!([100_000_000_001_u64]),
            json!(vec![1; 33]),
        ] {
            let mut v = batch(1);
            v["rows"][1]["attempt_ms"] = attempts;
            assert!(aggregate(&v.to_string()).is_err());
        }
        let mut v = batch(2);
        v["rows"][1]["side"] = json!("baseline");
        assert!(aggregate(&v.to_string()).is_err());
        let mut v = batch(256);
        let input = v.to_string();
        let start = std::time::Instant::now();
        let r = aggregate(&input).unwrap();
        eprintln!("512 rows, {} bytes, {:?}", input.len(), start.elapsed());
        assert_eq!(r["matched_merges"], 256);
        let rows = v["rows"].as_array_mut().unwrap();
        rows.reverse();
        assert_eq!(r, report(&v));
        v["rows"].as_array_mut().unwrap().push(Value::Null);
        assert_eq!(aggregate(&v.to_string()), Err("invalid row count"));
    }
}
