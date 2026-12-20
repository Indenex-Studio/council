//! Disconnected shadow command. No provider, issuer, assignment or durable state.
mod bridge;
mod cloud_review;
mod eligibility;
mod evidence;
mod execution;

use cloud_review as review;
use eligibility as gate;
use evidence as ev;
use rusqlite::Connection;
use std::fs;
use uuid::Uuid;

// This process has neither trusted artifacts nor an enrolled scope. Reject
// any attempted write instead of initializing history from a new database.
struct Unavailable;

impl gate::Storage for Unavailable {
    fn update<'a>(
        &'a mut self, _: &gate::Target<'a>, _: gate::Change,
        _: impl FnOnce(gate::Snapshot<'a>) -> Result<gate::History, gate::Unavailable>,
    ) -> Result<gate::Checkpoint<'a>, gate::Unavailable> {
        Err(gate::Unavailable)
    }
}

impl ev::BlobStore for Unavailable {
    fn read(&mut self, _: ev::Scope<'_>, _: &str, _: u64)
        -> Result<Option<Vec<u8>>, ev::BlobError> { Ok(None) }
    fn inventory(&mut self, _: ev::Scope<'_>, _: usize)
        -> Result<Vec<(String, u64)>, ev::BlobError> { Ok(Vec::new()) }
    fn replace(&mut self, _: ev::Scope<'_>, _: &str, _: &[u8], _: &[&str])
        -> Result<(), ev::BlobError> { Err(ev::BlobError::Unavailable) }
}

fn advisory_only() -> Result<(), review::Reject> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(review::JOURNAL_V1)?;
    // A private, empty slot only. Never deserialize a run, handoff or review.
    let scope = review::Scope {
        project: Uuid::from_u128(1), worker: Uuid::from_u128(2),
        trust_domain: "unverified".into(), repository: "offline/fixture".into(),
    };
    let mut slot = review::ReviewHost::recover(&mut db, scope)?;
    slot.receive(None, review::Event::Advisory)
}

fn inspect() -> Option<serde_json::Value> {
    // Files are bounded, privately staged by the parent, and never paths from JSON.
    let count: usize = std::env::args().nth(1)?.parse().ok()?;
    if count > 10 {
        return None;
    }
    let plan = fs::read("plan.raw").ok()?;
    let data: Vec<_> = (0..count).map(|i| fs::read(format!("result-{i}.raw")))
        .collect::<Result<_, _>>().ok()?;
    let results: Vec<_> = data.iter().map(Vec::as_slice).collect();
    let candidate = bridge::Candidate { plan: &plan, results: &results };

    // Pilot::default has no private Host. It can only report Unavailable.
    // No submitted recipe, selector or executor label may trigger execution.
    let mut pilot = execution::Pilot::default();
    let request = execution::Request {
        project: "offline", trust_domain: "unverified", head_generation: 0,
        plan: candidate.plan, check_id: "unbound",
    };
    if !matches!(pilot.execute(request), Err(execution::Error::Unavailable))
        || !matches!(advisory_only(), Err(review::Reject::FormalReviewRequired))
    {
        return None;
    }
    let mut cache = ev::BlobCache::new(Unavailable, 1, 1);
    let (decision, diagnostic) = bridge::disconnected(candidate, &mut cache, &mut Unavailable);
    if decision != bridge::Verdict::Blocked {
        // T225 must reject the unknown target. No unexpected verdict leaves this process.
        return None;
    }
    Some(serde_json::json!({
        "t217": "executor_unavailable", "t216": "formal_review_required",
        "t202": diagnostic, "t225": decision,
    }))
}

fn main() {
    match inspect() {
        Some(observation) => println!("{observation}"),
        None => std::process::exit(1),
    }
}
