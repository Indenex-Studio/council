//! Observation adapter for T208 b0e71c48ea7da903ec8c363cd1afb5ce482511ef.
//! Store bindings verified against a9df37bc431aa19351099d81f505859add44f72c.
//! Input is a bounded projection of orchestration_runs.body (agents) and
//! orchestration_usage.body (usage, newest rowid first) from events.rs.
//! desktop_routing supplies current worker bindings, scoped account aliases
//! and independently listed IDs from the same authorized read.
//! The T208 TypeScript interface omits agent project_id and the optional
//! usage thread_id/generation. Preserve those fields from the store bodies.
//! Do not call orchestration_get or trust its project filter for usage.

use super::bridge::{
    snapshot_since, timestamp, MAX_ATTEMPTS, MAX_BATCH_BYTES, MAX_KEY, MAX_PROJECTS, MAX_RESOURCES,
};
use super::{Host, OptimizationSnapshot, Provider, ProviderSample};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Trusted current worker identities from the host, independent of the JSON.
/// The caller supplies all current runs for each account in the same read.
pub struct Account<'a> {
    pub id: &'a str,
    pub alias: u32,
    pub provider: Provider,
    pub public_models: &'a [&'a str],
    pub runs: &'a [CurrentRun<'a>],
}

pub struct CurrentRun<'a> {
    pub project: &'a str,
    pub thread: &'a str,
    pub generation: i64,
}

#[derive(Deserialize)]
struct Projection<'a> {
    #[serde(borrow)]
    agents: Vec<Agent<'a>>,
    #[serde(borrow)]
    usage: Vec<Usage<'a>>,
}

#[derive(Deserialize)]
struct Agent<'a> {
    project_id: Option<&'a str>,
    thread_id: &'a str,
    generation: i64,
    provider: &'a str,
    account_id: &'a str,
    confirmed_model: Option<&'a str>,
}

#[derive(Deserialize)]
struct Usage<'a> {
    provider: &'a str,
    account_id: &'a str,
    thread_id: Option<&'a str>,
    generation: Option<i64>,
    observed_at_ms: Option<u64>,
    remaining_pct: Option<f64>,
    reset_at_ms: Option<u64>,
}

/// Replace the optional provider section only. Omit the projection to roll
/// back. No requested model, policy, preview or scheduling result is evidence.
/// The host records start before reading and captured_at_ms after sampling.
/// Bound the projection to 64 KiB, 256 agents and 256 usage rows. Withhold
/// incomplete input instead of truncating it. Up to 32 accounts may bind a
/// total of 256 current workers across the authorized projects.
pub fn snapshot(
    host: Host<'_>,
    started_at_ms: Option<u64>,
    accounts: &[Account<'_>],
    projection: Option<&str>,
) -> Option<OptimizationSnapshot> {
    let observations = projection.and_then(|input| read(&host, started_at_ms?, accounts, input));
    let (providers, deadline) = observations.unzip();
    let mut result = snapshot_since(
        &Host {
            providers: providers.as_deref(),
            ..host
        },
        started_at_ms,
    )?;
    result.provider_expires_at_ms = deadline;
    Some(result)
}

fn key(id: &str) -> bool {
    id.len() <= MAX_KEY && !id.trim().is_empty()
}

fn read<'a>(
    host: &Host<'_>,
    start: u64,
    accounts: &'a [Account<'a>],
    input: &'a str,
) -> Option<(Vec<ProviderSample<'a>>, u64)> {
    let captured = timestamp(host, host.captured_at_ms)?;
    let start = timestamp(host, Some(start))?;
    // T208 confirmations have no event timestamp. Their validity is tied to
    // a fresh read of this exact live generation, never to the last usage.
    let ttl = host.fresh_for_ms.min(30_000);
    if host.now_ms - start > ttl
        || input.len() > MAX_BATCH_BYTES
        || host.projects.len() > MAX_PROJECTS
        || accounts.len() > MAX_RESOURCES
    {
        return None;
    }
    let data: Projection = serde_json::from_str(input).ok()?;
    if data.agents.len() > MAX_ATTEMPTS || data.usage.len() > MAX_ATTEMPTS {
        return None;
    }
    let mut agents = BTreeMap::new();
    for agent in data.agents {
        if agents.insert(agent.thread_id, agent).is_some() {
            return None; // T208 has one current row per thread.
        }
    }
    let mut deadline = start + ttl + 1;
    let mut ids = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    let mut threads = BTreeSet::new();
    let mut budget = MAX_ATTEMPTS;
    let mut providers = Vec::new();
    for account in accounts {
        budget = budget.checked_sub(account.runs.len())?;
        if !key(account.id) || !ids.insert(account.id) || !aliases.insert(account.alias) {
            return None;
        }
        let provider = match account.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        };
        let mut matched = BTreeMap::new();
        let mut models = BTreeSet::new();
        for run in account.runs {
            if !key(run.thread)
                || !key(run.project)
                || run.generation < 0
                || !threads.insert(run.thread)
            {
                return None;
            }
            if !host.projects.iter().any(|p| p.key == run.project) {
                continue;
            }
            let agent = agents.get(run.thread).filter(|a| {
                a.project_id == Some(run.project)
                    && a.generation == run.generation
                    && a.provider == provider
                    && a.account_id == account.id
            });
            models.insert(agent.and_then(|a| a.confirmed_model));
            if agent.is_some() {
                matched.insert(run.thread, run.generation);
            }
        }
        if matched.is_empty() {
            continue;
        }
        // T206 has one shared account row. Disagreement or an unconfirmed
        // current run means no single model can truthfully label that row.
        let confirmed_model = if models.len() == 1 {
            models.pop_first().flatten()
        } else {
            None
        };
        let observed_quota = short_window(&data.usage, provider, account.id, &matched, captured)
            .and_then(|(pct, at, reset)| {
                let expires = reset.min(at + ttl + 1);
                if expires <= host.now_ms {
                    return None;
                }
                deadline = deadline.min(expires);
                Some((pct, at))
            });
        providers.push(ProviderSample {
            provider: account.provider,
            account_alias: Some(account.alias),
            confirmed_model,
            public_models: account.public_models,
            observed_quota,
        });
    }
    Some((providers, deadline))
}

// T206 has one quota column. Use only five-hour account observations tied
// to an authorized run. Weekly, token-only and unscoped limits cannot fill it.
// Select the newest short-window event before requiring a percentage. A
// reset-only event invalidates the older balance. Preserve descending rowid
// order for equal timestamps.
fn short_window(
    usage: &[Usage<'_>],
    provider: &str,
    account: &str,
    matched: &BTreeMap<&str, i64>,
    captured: u64,
) -> Option<(f64, u64, u64)> {
    let (at, row) = usage
        .iter()
        .rev()
        .filter_map(|u| {
            let at = u.observed_at_ms?;
            (u.provider == provider
                && u.account_id == account
                && matched.get(u.thread_id?)? == &u.generation?
                && at > 0
                && at <= captured
                && (u.remaining_pct.is_some() || u.reset_at_ms.is_some()))
            .then_some((at, u))
        })
        .max_by_key(|(at, _)| *at)?;
    let remaining = row.remaining_pct.filter(|v| (0.0..=100.0).contains(v))?;
    Some((100.0 - remaining, at, row.reset_at_ms?))
}
