//! Throughput-only projection of T203 exports. Mirrors importer.py's measured
//! comparison at 7593bb11 without manufacturing the extra task counters used
//! by metrics::aggregate. Nothing here authorizes a benchmark or writes a log.
//!
//! Only a trusted host may supply a closed roster, committed attempt snapshots
//! and independently recorded subscription dimensions. No renderer, event
//! text, account defaults, CLI output or repository files are input sources.
//! With T226 the store can corroborate the last dispatch and model, but cannot
//! reconstruct a previous generation, acceptance or a clock across restarts.
use super::super::{
    attempt_metrics,
    bridge::{public_model, MeasuredWindow, MAX_BATCH_BYTES, MAX_KEY},
};
use rusqlite::{params, Connection, Statement};
use serde_json::Value;
use std::collections::BTreeSet;

const MAX_PAIRS: usize = 32;
const MAX_REPLAYS: usize = 8;

/// One independently authorized roster for this read. Windows are the full
/// benchmark windows, including failures, never the sum of run durations.
pub(crate) struct Measurements<'a> {
    pub project: &'a str,
    pub project_token: &'a str,
    pub authorized: bool,
    pub baseline_ms: Option<u64>,
    pub candidate_ms: Option<u64>,
    pub pairs: &'a [Pair<'a>],
}

pub(crate) struct Pair<'a> {
    pub id: &'a str,
    pub baseline: Run<'a>,
    pub candidate: Run<'a>,
}

/// Private store keys and the host's immutable token mapping are independent
/// of the serialized T203 snapshots. Each snapshot is a complete final export
/// input, including committed predecessor links and per-generation evidence.
pub(crate) struct Run<'a> {
    pub thread: &'a str,
    pub worker_token: &'a str,
    pub account: &'a str,
    pub run_id: &'a str,
    pub subscription: Option<&'a str>,
    pub snapshots: &'a [&'a str],
}

pub(super) struct Comparison {
    pub baseline: MeasuredWindow,
    pub candidate: MeasuredWindow,
}

// T226 fa4cd811 replaces generation on a verified rebind. The attempt remains
// the original queue identity. A queue claim, receipt, or failed turn by
// itself does not prove a dispatch or terminal outcome. Query by indexed keys.
const LINK: &str = "
    SELECT d.revision, d.attempt, t.generation, q.starts, a.kind,
           CASE WHEN length(CAST(r.body AS BLOB)) <= 8192 THEN r.body END
    FROM projects p JOIN threads t ON t.project_id=p.id
    JOIN accounts a ON a.id=t.account_id AND a.kind=t.backend
    JOIN optimization_dispatch d ON d.id=t.id AND d.project=p.id AND d.generation=t.generation
    JOIN optimization_work_queue q ON q.id=d.id AND q.project=d.project
        AND q.generation=d.attempt AND q.phase='done' AND q.starts>0
        AND CASE WHEN length(CAST(q.definition AS BLOB))<=65536 THEN
            json_extract(q.definition,'$.input_revision')=d.revision
            AND json_extract(q.definition,'$.project')=p.id
            AND json_extract(q.definition,'$.id')=t.id
            AND json_extract(q.definition,'$.owner')=a.id END
    JOIN orchestration_runs r ON r.id=d.id AND r.generation=d.generation
        AND r.project=d.project AND r.account=a.id AND r.provider=a.kind
    WHERE p.id=?1 AND t.id=?2 AND a.id=?3 AND t.kind='worker' AND t.status='done'
      AND t.generation>0 AND d.attempt>0 AND length(CAST(d.revision AS BLOB))=64";

struct Link {
    revision: String,
    attempt: u64,
    generation: u64,
    starts: usize,
    provider: String,
    model: String,
}

fn link(query: &mut Statement<'_>, project: &str, run: &Run<'_>) -> Option<Link> {
    let mut rows = query
        .query(params![project, run.thread, run.account])
        .ok()?;
    let row = rows.next().ok()??;
    let revision: String = row.get(0).ok()?;
    if revision.bytes().all(|b| b == b'0')
        || !revision
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    let generation = row.get::<_, u64>(2).ok()?;
    let provider: String = row.get(4).ok()?;
    let agent: Value = serde_json::from_str(row.get_ref(5).ok()?.as_str().ok()?).ok()?;
    if agent["thread_id"] != run.thread
        || agent["project_id"] != project
        || agent["account_id"] != run.account
        || agent["provider"] != provider
        || agent["generation"].as_u64() != Some(generation)
    {
        return None;
    }
    Some(Link {
        revision,
        attempt: row.get(1).ok()?,
        generation,
        starts: row.get(3).ok()?,
        provider,
        model: agent["confirmed_model"]
            .as_str()
            .filter(|m| public_model(m))?
            .to_owned(),
    })
}

#[derive(PartialEq)]
struct Cohort {
    fixture: String,
    phase: String,
    category: String,
    provider: String,
    model: String,
}

fn export(
    batch: &Measurements<'_>,
    run: &Run<'_>,
    link: &Link,
    pair: &str,
    side: &str,
    raw: &str,
) -> Option<Value> {
    let mut event: Value = serde_json::from_str(raw).ok()?;
    if event["kind"] != "observed"
        || event["project"] != batch.project_token
        || event["id"] != run.worker_token
        || event["run_id"] != run.run_id
        || event["pair_id"] != pair
        || event["side"] != side
        || event["revision"] != link.revision
        || event["terminal"]["attempt"] != link.attempt
        || event["terminal"]["generation"] != link.generation
    {
        return None;
    }
    // Only the last generation still has a durable orchestration_runs row.
    // Earlier segments must already have their own saved confirmations.
    for attempt in event["attempts"].as_array_mut()? {
        if attempt["attempt"] != link.attempt {
            continue;
        }
        for segment in attempt["segments"].as_array_mut()? {
            if segment["generation"] != link.generation {
                continue;
            }
            for (field, expected) in [
                ("provider", &link.provider),
                ("confirmed_model", &link.model),
            ] {
                if !segment[field].is_null() && segment[field] != *expected {
                    return None;
                }
                segment[field] = Value::String(expected.clone());
            }
        }
    }
    attempt_metrics::export(batch.authorized, &event.to_string()).ok()
}

fn measure(
    query: &mut Statement<'_>,
    batch: &Measurements<'_>,
    run: &Run<'_>,
    pair: &str,
    side: &str,
    window: u64,
) -> Option<(Cohort, bool)> {
    let link = link(query, batch.project, run)?;
    let mut unique = None;
    for raw in run.snapshots {
        let envelope = export(batch, run, &link, pair, side, raw)?;
        if unique.as_ref().is_some_and(|old| old != &envelope) {
            return None;
        }
        unique = Some(envelope);
    }
    let data = unique?;
    let row = &data["runs"][0];
    let accepted = match row["status"].as_str()? {
        "verified" => true,
        "failed" => false,
        _ => return None,
    };
    let meters = data["roster"][0]["meters"].as_array()?;
    let agents = data["agents"].as_array()?;
    if row["elapsed_ms"].as_u64()? > window || meters.len() != link.starts {
        return None;
    }
    // The exporter validates the generation chain and collapses identical
    // segments. Require a separate confirmation for every surviving segment.
    // Retry and correction meters are evidence for one result, never new tasks.
    let mut segments = 0;
    for meter in meters {
        meter["verification_ms"].as_u64()?;
        meter["correction_ids"].as_array()?;
        meter["busy_intervals"].as_array()?;
        for interval in meter["intervals"].as_array()? {
            interval["elapsed_ms"].as_u64()?;
            segments += 1;
        }
    }
    if agents.len() != segments
        || agents
            .iter()
            .any(|a| a["provider"] != link.provider || a["confirmed_model"] != link.model)
    {
        return None;
    }
    Some((
        Cohort {
            fixture: row["fixture"].as_str()?.to_owned(),
            phase: row["phase"].as_str()?.to_owned(),
            category: row["category"].as_str()?.to_owned(),
            provider: link.provider,
            model: link.model,
        },
        accepted,
    ))
}

fn known(s: &str) -> bool {
    s.len() <= MAX_KEY && !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("unknown")
}

/// One invalid, missing or censored member withholds the whole comparison for
/// this project. Never silently shrink a denominator or count a replay twice.
pub(super) fn compare(db: &Connection, batch: &Measurements<'_>) -> Option<Comparison> {
    if !batch.authorized
        || !known(batch.project)
        || batch.project_token.len() != 32
        || !(1..=MAX_PAIRS).contains(&batch.pairs.len())
    {
        return None;
    }
    let mut baseline = MeasuredWindow::new(batch.baseline_ms?)?;
    let mut candidate = MeasuredWindow::new(batch.candidate_ms?)?;
    let mut pairs = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut threads = BTreeSet::new();
    let mut tokens = BTreeSet::new();
    let mut budget = MAX_BATCH_BYTES;
    let mut query = db.prepare(LINK).ok()?;
    for pair in batch.pairs {
        let subscription = pair.baseline.subscription?;
        if !known(subscription)
            || pair.candidate.subscription? != subscription
            || pair.id.len() != 32
            || !pairs.insert(pair.id)
        {
            return None;
        }
        for run in [&pair.baseline, &pair.candidate] {
            if !known(run.account)
                || !known(run.thread)
                || run.run_id.len() != 32
                || !ids.insert(run.run_id)
                || run.worker_token.len() != 32
                || !tokens.insert(run.worker_token)
                || !threads.insert(run.thread)
                || !(1..=MAX_REPLAYS).contains(&run.snapshots.len())
            {
                return None;
            }
            for raw in run.snapshots {
                budget = budget.checked_sub(raw.len())?;
            }
        }
        let (a, before) = measure(
            &mut query,
            batch,
            &pair.baseline,
            pair.id,
            "baseline",
            baseline.ms,
        )?;
        let (b, after) = measure(
            &mut query,
            batch,
            &pair.candidate,
            pair.id,
            "candidate",
            candidate.ms,
        )?;
        if a != b {
            return None;
        }
        baseline.accepted += u64::from(before);
        candidate.accepted += u64::from(after);
    }
    Some(Comparison {
        baseline,
        candidate,
    })
}
