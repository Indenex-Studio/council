//! Presentation only. T201 owns the order, counts and proposed placement.
//! Serialize only the T206 fields with report-local aliases for private keys.

use super::bridge::{block_labels, MAX_ATTEMPTS, MAX_KEY};
use super::scheduler::{Action, Report, State};
use super::{Host, JobObservation, JobStatus};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct SchedulingReport {
    ready: usize,
    queued: usize,
    decisions: Vec<SchedulingDecision>,
    reconcile: Vec<String>,
}

#[derive(Serialize)]
struct SchedulingDecision {
    project: String,
    id: String,
    wait_ms: u64,
    action: Option<SchedulingAction>,
    request: Placement,
    actual: Option<Actual>,
}

// Serde's external tags match T206. Never serialize the original Action,
// which can contain a private leader attempt ID.
#[derive(Serialize)]
enum SchedulingAction {
    Admit,
    WaitFor(String),
    Defer(&'static str),
    Skip(&'static str),
}

#[derive(Serialize)]
struct Placement {
    device: String,
    provider: Option<String>,
    needs: Needs,
}

#[derive(Serialize)]
struct Needs {
    compile_slots: Option<u64>,
}

#[derive(Serialize)]
struct Actual {
    status: Option<JobStatus>,
    device: Option<String>,
}

#[derive(Default)]
struct Aliases<'a>(BTreeMap<&'a str, usize>);

impl<'a> Aliases<'a> {
    fn number(&mut self, key: &'a str) -> usize {
        let next = self.0.len() + 1;
        *self.0.entry(key).or_insert(next)
    }

    fn label(&mut self, prefix: &str, key: &'a str) -> String {
        format!("{prefix} {}", self.number(key))
    }

    fn device(&mut self, key: &'a str) -> String {
        if key.is_empty() {
            String::new() // T206 displays the empty device ID as Local.
        } else {
            self.label("Remote", key)
        }
    }
}

// Duplicate observations are ambiguous. Never pick one by array order or
// fall back to another project, a request, a lease or an eligibility state.
fn observations<'a>(host: &Host<'a>) -> BTreeMap<(&'a str, &'a str), Option<JobObservation<'a>>> {
    let mut index = BTreeMap::new();
    let Some(rows) = host
        .job_observations
        .filter(|rows| rows.len() <= MAX_ATTEMPTS)
    else {
        return index;
    };
    for row in rows {
        if row.project.len() > MAX_KEY || row.id.len() > MAX_KEY {
            continue;
        }
        let entry = index.entry((row.project, row.id));
        entry.and_modify(|v| *v = None).or_insert(Some(*row));
    }
    index
}

pub(super) fn present(host: &Host<'_>, report: &Report<'_>) -> SchedulingReport {
    let projects: BTreeMap<_, _> = host.projects.iter().map(|p| (p.key, p.alias)).collect();
    let observed = observations(host);
    let mut jobs = Aliases::default();
    let mut devices = Aliases::default();
    let mut providers = Aliases::default();

    // Assign all requested device aliases before considering observations.
    // Changing actual placement must never renumber the advice.
    for d in &report.decisions {
        if !d.request.device.is_empty() {
            devices.number(d.request.device);
        }
    }
    let decisions = report
        .decisions
        .iter()
        .map(|d| {
            let action = match d.action {
                Action::Admit => Some(SchedulingAction::Admit),
                Action::WaitFor(id) => Some(SchedulingAction::WaitFor(jobs.label("Job", id))),
                Action::Defer(block) => Some(SchedulingAction::Defer(block_labels(block).0)),
                Action::Skip(state) => match state {
                    State::Held => Some("Held"),
                    State::Unauthorized => Some("Unauthorized"),
                    State::Cancelled => Some("Cancelled"),
                    State::Superseded => Some("Superseded"),
                    State::Interrupted => Some("Interrupted"),
                    State::Eligible => None, // No such T206 skip reason.
                }
                .map(SchedulingAction::Skip),
            };
            let actual = observed
                .get(&(d.project, d.id))
                .copied()
                .flatten()
                .map(|row| Actual {
                    status: row.status,
                    device: row
                        .device
                        .filter(|key| key.len() <= MAX_KEY)
                        .map(|key| devices.device(key)),
                });
            let slots = d.request.needs.compile_slots;
            SchedulingDecision {
                project: format!("Project {}", projects[d.project]),
                id: jobs.label("Job", d.id),
                wait_ms: d.wait_ms,
                action,
                request: Placement {
                    device: devices.device(d.request.device),
                    provider: d.request.provider.map(|p| providers.label("Provider", p)),
                    needs: Needs {
                        // Avoid rounding an unrepresentable JavaScript integer.
                        compile_slots: (slots < (1 << 53)).then_some(slots),
                    },
                },
                actual,
            }
        })
        .collect();

    SchedulingReport {
        ready: report.ready,
        queued: report.queued,
        decisions,
        reconcile: report
            .reconcile
            .iter()
            .map(|id| jobs.label("Job", id))
            .collect(),
    }
}
