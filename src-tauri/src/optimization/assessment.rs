//! Project-local T202 replay. T203 batches, scheduling decisions and submitted
//! v1 decisions are deliberately absent from the evaluator's inputs.
use super::bridge::MAX_KEY;
use super::evidence::{self, BlobCache, BlobError, BlobStore, Evaluation, Scope, Trust};
use super::{EvidenceHealth, Project};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

/// Exact submitted bytes, including malformed and duplicate records. The
/// expected domain is supplied separately by the project's trusted host.
pub struct EvidenceReplay<'a> {
    pub trust_domain: &'a str,
    pub plan: &'a [u8],
    pub results: &'a [&'a [u8]],
    pub source: EvidenceSource<'a>,
}

/// Only observed executions can carry independent trust. The host derives the
/// current plan from trusted policy and current revisions, authenticates each
/// run with its direct prerequisite keys, and advances head_generation even
/// on rollback. Trust.now uses Host.now_ms. Never copy these from a submission.
pub enum EvidenceSource<'a> {
    Unknown,
    Simulated,
    Observed {
        trust: &'a Trust<'a>,
        /// Independently available bytes from this project and domain only.
        /// At most 64 blobs, 1 MiB total and 8 MiB of reads per evaluation.
        artifacts: &'a [&'a [u8]],
    },
}

const MAX_BLOBS: usize = 64;
const MAX_BYTES: usize = 1024 * 1024;

// A borrowed, read-only inventory for exactly one evaluation. Use a content
// index derived from the host's bytes. T202 checks the requested size and digest.
struct Artifacts<'a> {
    scope: Scope<'a>,
    entries: BTreeMap<String, &'a [u8]>,
    remaining: usize,
}

impl BlobStore for Artifacts<'_> {
    fn read(
        &mut self,
        scope: Scope<'_>,
        digest: &str,
        size: u64,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        if scope != self.scope {
            return Err(BlobError::Unavailable);
        }
        let Some(bytes) = self.entries.get(digest) else {
            return Ok(None);
        };
        if bytes.len() as u64 != size {
            return Err(BlobError::Invalid);
        }
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or(BlobError::Limit)?;
        Ok(Some(bytes.to_vec()))
    }

    fn inventory(&mut self, _: Scope<'_>, _: usize) -> Result<Vec<(String, u64)>, BlobError> {
        Err(BlobError::Unavailable)
    }

    fn replace(&mut self, _: Scope<'_>, _: &str, _: &[u8], _: &[&str]) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

// No fallback to untrusted plan fields, result identities or a previous run.
// Keep all submitted results in one batch so a bad sibling or an uneconomical
// prerequisite cannot conceal an authenticated, applicable downstream failure.
pub(super) fn evaluate(key: &str, now_ms: u64, replay: &EvidenceReplay<'_>) -> Option<Evaluation> {
    let EvidenceSource::Observed { trust, artifacts } = &replay.source else {
        return None;
    };
    let domain = replay.trust_domain;
    if key != trust.scope.project
        || domain.len() > MAX_KEY
        || domain.is_empty()
        || domain.trim() != domain
        || domain.chars().any(char::is_control)
        || domain != trust.scope.trust_domain
        || trust.current_plan.is_none()
        || now_ms == 0
        || UNIX_EPOCH.checked_add(Duration::from_millis(now_ms)) != Some(trust.now)
        || artifacts.len() > MAX_BLOBS
    {
        return None;
    }
    artifacts
        .iter()
        .try_fold(MAX_BYTES, |left, bytes| left.checked_sub(bytes.len()))?;
    let store = Artifacts {
        scope: trust.scope,
        entries: artifacts
            .iter()
            .map(|&bytes| (evidence::sha256(bytes), bytes))
            .collect(),
        remaining: 8 * MAX_BYTES,
    };
    let mut cache = BlobCache::new(store, MAX_BLOBS, MAX_BYTES as u64);
    evidence::evaluate(replay.plan, replay.results, trust, &mut cache).ok()
}

#[derive(Serialize)]
pub(super) struct Evidence {
    health: EvidenceHealth,
    // Never echo wire reasons, failure text, check names, keys or approvals.
    detail: Option<&'static str>,
}

pub(super) fn observe(project: &Project<'_>, now_ms: u64, freshness: &str) -> Option<Evidence> {
    use EvidenceHealth::*;
    const STALE: &str = "Stale evidence · Verification required";
    // Use the snapshot's validated capture time for both sources. Only a
    // fresh capture can support a positive indicator.
    let capture_issue = match freshness {
        "fresh" => None,
        "stale" => Some((Stale, STALE)),
        _ => Some((Unknown, "Capture time unknown · Verification required")),
    };
    let Some(replay) = &project.evidence_replay else {
        return project.evidence.map(|health| Evidence {
            health: match (health, capture_issue) {
                (Healthy, Some((status, _))) => status,
                _ => health,
            },
            detail: None,
        });
    };
    let assessment = |health, detail| {
        Some(Evidence {
            health,
            detail: Some(detail),
        })
    };
    if matches!(replay.source, EvidenceSource::Simulated) {
        return assessment(Unknown, "Simulation only · Verification required");
    }
    let Some(result) = evaluate(project.key, now_ms, replay) else {
        return assessment(Unknown, "Unknown evidence or trust · Verification required");
    };
    let decision = result.decision;
    let has_reason = |reason: &str| {
        decision["reasons"]
            .as_array()
            .is_some_and(|items| items.iter().any(|v| v == reason))
    };
    // An aggregate is a review key, never an approval. Only T202's exact
    // decision with independent approval can display a fresh ready observation.
    match (decision["status"].as_str(), capture_issue) {
        (Some("blocked"), _)
            if has_reason("Authenticated required check failed")
                || has_reason("Authenticated required check failed in invalid batch") =>
        {
            assessment(Partial, "Blocked · Authenticated required check failed")
        }
        (Some("blocked"), _) => assessment(Partial, "Blocked · Verification conflict"),
        (_, Some((health, detail))) => assessment(health, detail),
        (Some("ready"), None) => assessment(Healthy, "Ready · Observation only"),
        _ if has_reason("Revision moved, recompute the plan")
            || has_reason("Result belongs to a different plan revision")
            || has_reason("Result outside validity interval") =>
        {
            assessment(Stale, STALE)
        }
        _ if has_reason("No current independent aggregate approval") => assessment(
            Partial,
            "Verification required · No current independent approval",
        ),
        _ => assessment(Unknown, "Verification required"),
    }
}
