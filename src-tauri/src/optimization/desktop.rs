//! One read-only observation of the main desktop's project catalog. No
//! renderer-supplied identifiers, repository access, dispatch or remote IPC.
#[path = "desktop_attempts.rs"]
pub(crate) mod attempts;
#[path = "desktop_routing.rs"]
mod bindings;

use super::bridge::{snapshot_since, MAX_KEY, MAX_PROJECTS};
use super::{Host, OptimizationSnapshot, Project};
use rusqlite::{params, Connection};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

// Threads have no project/status index. Bound the input before joining or
// filtering, and withhold counts if the inventory could be incomplete.
const MAX_THREADS: usize = 8192;
const FRESH_MS: u64 = 30_000;

pub(crate) struct Counts {
    running: Option<u32>,
    queued: Option<u32>,
    comparison: Option<attempts::Comparison>,
}

pub(crate) struct Catalog {
    projects: BTreeMap<String, Counts>,
    routes: Option<bindings::Routes>,
}

/// Same project scope as projects_list. Keep the counts, current worker
/// generations, account identities and T208 records in one read snapshot.
/// The thread status set comes from projects::status::RUNNING.
pub(crate) fn metadata(db: &Connection, running: &[&str]) -> rusqlite::Result<Catalog> {
    // This store has no durable benchmark grants or historical meters.
    // A project listing alone never authorizes a benchmark comparison.
    metadata_with_attempts(db, running, &[])
}

/// For a trusted host with separately committed, explicitly authorized facts.
/// Keep roster validation inside the same read as counts and routing.
pub(crate) fn metadata_with_attempts(
    db: &Connection,
    running: &[&str],
    batches: &[attempts::Measurements<'_>],
) -> rusqlite::Result<Catalog> {
    // Also support callers already holding a transaction, without ever
    // committing or rolling back their work.
    let transaction = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()?;
    let catalog = read_catalog(db, running, batches)?;
    if let Some(read) = transaction {
        read.commit()?;
    }
    Ok(catalog)
}

fn read_catalog(
    db: &Connection,
    running: &[&str],
    batches: &[attempts::Measurements<'_>],
) -> rusqlite::Result<Catalog> {
    let mut query = db.prepare(
        "WITH catalog AS MATERIALIZED (
             SELECT id FROM projects ORDER BY id LIMIT ?1
         ), inventory AS MATERIALIZED (
             SELECT project_id, kind, status FROM threads ORDER BY rowid LIMIT ?2
         )
         SELECT CASE WHEN length(CAST(p.id AS BLOB)) <= ?3 THEN p.id END,
                CASE WHEN length(CAST(t.status AS BLOB)) <= 32 THEN t.status END,
                count(t.kind), (SELECT count(*) FROM inventory)
         FROM catalog p LEFT JOIN inventory t ON t.project_id=p.id AND t.kind='worker'
         GROUP BY p.id, t.status",
    )?;
    let mut rows = query.query(params![MAX_PROJECTS + 1, MAX_THREADS + 1, MAX_KEY])?;
    let mut projects = BTreeMap::new();
    let mut complete = true;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let status: Option<String> = row.get(1)?;
        let n: u32 = row.get(2)?;
        complete = row.get::<_, usize>(3)? <= MAX_THREADS;
        let counts = projects.entry(id).or_insert(Counts {
            running: complete.then_some(0),
            queued: complete.then_some(0),
            comparison: None,
        });
        match status.as_deref() {
            Some(s) if running.contains(&s) => counts.running = counts.running.map(|x| x + n),
            Some("queued") => counts.queued = counts.queued.map(|x| x + n),
            Some("cloud_pending") => counts.running = None,
            Some("idle" | "done" | "failed" | "stopped" | "usage_limit") => (),
            None if n == 0 => (), // Project with no workers.
            _ => {
                counts.running = None;
                counts.queued = None;
            }
        }
    }
    let routes = if complete && !projects.is_empty() && projects.len() <= MAX_PROJECTS {
        if batches.len() <= MAX_PROJECTS {
            for (id, counts) in &mut projects {
                let mut matching = batches.iter().filter(|b| b.project == id);
                if let (Some(batch), None) = (matching.next(), matching.next()) {
                    // A single opaque project token cannot authorize two
                    // different hosts to claim the same benchmark events.
                    if !batches.iter().any(|other| {
                        other.authorized
                            && other.project != id
                            && other.project_token == batch.project_token
                    }) {
                        counts.comparison = attempts::compare(db, batch);
                    }
                }
            }
        }
        bindings::read(db, running).ok()
    } else {
        None
    };
    Ok(Catalog { projects, routes })
}

// Stable across refreshes, renames and project insertion. The bridge rejects
// ambiguous aliases, including a collision, instead of merging two projects.
fn alias(id: &str) -> u32 {
    let digest = Sha256::digest(id.as_bytes());
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}

/// The window label is injected by Tauri. Defer *all* reads until after
/// authorization. The database guard is released before the one local sample.
pub(crate) fn capture(
    window: &str,
    read: impl FnOnce() -> rusqlite::Result<Catalog>,
    sample: impl FnOnce() -> Value,
    mut clock: impl FnMut() -> i64,
) -> Result<Option<OptimizationSnapshot>, String> {
    if window != "main" {
        return Err("Open Optimization in the main desktop window.".into());
    }
    let started_at_ms = u64::try_from(clock()).ok();
    let rows = read().map_err(|_| "Project observations unavailable.".to_string())?;
    if rows.projects.len() > MAX_PROJECTS {
        return Ok(None);
    }
    // A future database observation cannot become valid while sampling the device.
    let read_at_ms = u64::try_from(clock()).ok();
    let projects: Vec<_> = rows
        .projects
        .iter()
        .map(|(key, counts)| Project {
            key,
            alias: alias(key),
            running: counts.running,
            queued: counts.queued,
            ..Project::default()
        })
        .collect();
    let local = sample();
    let now_ms = clock().max(0) as u64;
    let host = Host {
        now_ms,
        captured_at_ms: Some(now_ms),
        fresh_for_ms: FRESH_MS,
        projects: &projects,
        local_resources: local.is_object().then_some(&local),
        devices: None,
        providers: None,
        verification: None,
        job_observations: None,
        simulation: None,
    };
    let Some((start, end)) = started_at_ms
        .zip(read_at_ms)
        .filter(|(a, b)| a <= b && *b <= now_ms)
    else {
        return Ok(snapshot_since(&host, started_at_ms));
    };
    let mut snapshot = match rows.routes {
        Some(routes) => routes.snapshot(host, start, end),
        None => snapshot_since(&host, started_at_ms),
    };
    if let Some(view) = &mut snapshot {
        for (key, counts) in &rows.projects {
            if let Some(pair) = &counts.comparison {
                view.measured_attempts(alias(key), &pair.baseline, &pair.candidate);
            }
        }
    }
    Ok(snapshot)
}

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod tests;
