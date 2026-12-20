//! Read-only verification shadow report. Call once per evidence kind and comparable
//! window. Example request (one side only returns insufficient coverage):
//! ```json
//! {"baseline_window_ms":60000,"candidate_window_ms":60000,"rows":[
//!   {"kind":"simulated","side":"candidate","id":"a","project":"p","cohort":"small",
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
//! Use unique JSON keys. Windows cover the whole batch, including failed work.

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

struct Row<'a> {
    raw: &'a Value,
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

const MATCH_FIELDS: [&str; 5] = ["project", "cohort", "provider", "model", "subscription"];

impl<'a> Row<'a> {
    fn parse(v: &'a Value) -> Result<Self> {
        for field in MATCH_FIELDS {
            label(&v[field])?;
        }
        label(&v["bottleneck"])?;
        v["adopted"].as_bool().ok_or("expected adoption flag")?;
        let names = v["required"]
            .as_array()
            .filter(|a| a.len() <= 64)
            .ok_or("invalid requirements")?;
        let required = names.iter().map(label).collect::<Result<BTreeSet<_>>>()?;
        if required.len() != names.len() {
            return Err("duplicate requirement");
        }
        let checks = v["checks"]
            .as_object()
            .filter(|m| m.len() <= 64)
            .ok_or("invalid checks")?;
        let omissions = required
            .iter()
            .copied()
            .filter(|name| !checks.contains_key(*name) || checks[*name] == "skipped")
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
        if queue > latency {
            return Err("queue exceeds latency");
        }
        let outcome = v["outcome"].as_str();
        Ok(Self {
            raw: v,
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
            cost: if v["expenditure_usd_micros"].is_null() {
                None
            } else {
                Some(number(&v["expenditure_usd_micros"])?)
            },
        })
    }

    fn incomplete(&self) -> bool {
        self.required.is_empty()
            || self.unknown_outcome
            || !self.unknown.is_empty()
            || !self.omissions.is_empty()
    }

    fn first_pass(&self) -> bool {
        self.accepted && self.retries == 0 && self.failed.is_empty() && !self.incomplete()
    }

    fn audit(&self) -> Value {
        json!({"required":self.required,"checks":self.raw["checks"],"false_omissions":self.omissions,
            "failed_checks":self.failed,"unknown_checks":self.unknown,"unknown_outcome":self.unknown_outcome,
            "insufficient_coverage":self.incomplete(),"outcome":self.raw["outcome"],"retries":self.retries,
            "compute_ms":self.compute,"project":self.raw["project"],"cohort":self.raw["cohort"],
            "model":self.raw["model"],"provider":self.raw["provider"],"subscription":self.raw["subscription"]})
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
        self.cost = if self.latency.is_empty() {
            r.cost
        } else {
            self.cost.zip(r.cost).map(|(a, b)| a + b)
        };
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
            "interventions":self.interventions,"first_pass_rate":ratio(self.first as u64,n),
            "accepted_per_hour":(n>0).then(||self.accepted as f64*3600000./window as f64),
            "merges_per_hour":(n>0).then(||self.merges as f64*3600000./window as f64),
            "expenditure_usd_micros":self.cost,"projects":self.projects.len(),"adopted_projects":self.adopted,
            "duplicates":self.duplicates,"artifact_hits":self.hits,"restore_ms":self.restore,
            "bottlenecks":self.bottlenecks
        })
    }
}

/// Aggregate up to 512 rows in 1 MiB. Each ID pairs one baseline with one
/// candidate, with identical dimensions and requirements. Only matched pairs
/// enter totals. A complete batch with at least two matched merges is the
/// minimum descriptive comparison. Only observed evidence can meet the target.
/// Results never authorize changing checks or policy.
pub fn aggregate(input: &str) -> Result<Value> {
    if input.len() > 1_048_576 {
        return Err("batch too large");
    }
    let request: Value = serde_json::from_str(input).map_err(|_| "invalid JSON")?;
    let bw = number(&request["baseline_window_ms"])?;
    let cw = number(&request["candidate_window_ms"])?;
    if bw == 0 || cw == 0 {
        return Err("empty window");
    }
    let rows = request["rows"]
        .as_array()
        .filter(|a| (1..=512).contains(&a.len()))
        .ok_or("invalid row count")?;
    let kind = label(&rows[0]["kind"])?;
    if !matches!(kind, "observed" | "projected" | "simulated") {
        return Err("invalid evidence kind");
    }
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
    let mut audits = Vec::new();
    let mut insufficient = false;
    let mut regressions = BTreeSet::new();
    let mut matched_merges = 0;
    for (id, (base, candidate)) in pairs {
        let matched = base.as_ref().zip(candidate.as_ref()).filter(|(x, y)| {
            x.required == y.required && MATCH_FIELDS.iter().all(|&f| x.raw[f] == y.raw[f])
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
        insufficient |= x.incomplete() || y.incomplete();
        if x.accepted && !y.accepted && !y.unknown_outcome {
            regressions.insert("lost_acceptance");
        }
        if x.merged && !y.merged && !y.unknown_outcome {
            regressions.insert("lost_merge");
        }
        if x.first_pass() && !y.first_pass() && !y.incomplete() {
            regressions.insert("first_pass");
        }
        matched_merges += (x.merged && y.merged) as usize;
        b.add(x);
        c.add(y);
    }
    insufficient |= matched_merges < 2 || b.compute == 0;
    for (name, worse) in [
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
    // Cross multiply for an exact inclusive 30% threshold.
    let old = b.compute as u128 * c.merges as u128;
    let new = c.compute as u128 * b.merges as u128;
    let saving = (!insufficient).then(|| 100. * (1. - new as f64 / old as f64));
    let met = kind == "observed" && !insufficient && regressions.is_empty() && 10 * new <= 7 * old;
    Ok(
        json!({"kind":kind,"pairs":audits,"matched_merges":matched_merges,
        "baseline":b.report(bw),"candidate":c.report(cw),"insufficient_coverage":insufficient,
        "regressions":regressions,"compute_per_merge_savings_pct":saving,"target_30_pct_met":met}),
    )
}
