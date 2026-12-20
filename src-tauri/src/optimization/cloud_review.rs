//! Shadow-only coordinator handoff. No registration, transport, grant, store or
//! publication side effects. Dropping the slot discards all state on restart.
//!
//! Adapter seam (Studio 6100034d, T191 a4448d45, Verification v1 8190d326)
//!
//! * Keep one slot per (project, target worker) under the coordinator's lock.
//!   Build Assignment from fresh Council state. Check Store::check_worker_target,
//!   branch ownership, require_cloud_session for a cloud target, both accounts,
//!   canonical principals and live runs. Apply T191 dispatch::facts and
//!   review_mode for both parties. Unknown means None.
//! * Resolve both exact refs with T183 github_branch_head. Require complete
//!   github_compare / github_file_at_commit coverage at immutable revisions.
//!   Take the actual candidate, policy and required artifacts from an independent
//!   v1 observation. Defer on missing evidence. This separate challenge neither
//!   changes v1 documents nor decides check reuse.
//! * Authenticate outside the lock. Re-read both refs, runs and evidence after
//!   async work, then recheck the reservation under the lock at receipt and
//!   proposal. Call stop at Stop request (even if remote cancellation fails),
//!   observe on every change and revoke on loss of tracking or a newer review.
//!   A rewind between observations needs an authoritative change notification.
//! * Only a separately eligible local reviewer may use mcp::tools::call's
//!   record_review path after its own review. The coordinator has no such
//!   grant. Preserve verify_review_sha, T191 eligible_reviewer / critical_verdicts
//!   (including outstanding failures), publication::review_gate, visual signoff
//!   and CI. A proposal counts as zero formal reviews.

use sha2::{Digest, Sha256};
use std::time::Instant;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
}

/// Principal is an independently resolved identity across account aliases.
/// A provider name, account label or session receipt alone cannot establish it.
#[derive(Clone, PartialEq, Eq)]
pub struct Run {
    pub project_id: Uuid,
    pub thread_id: Uuid,
    pub account_id: String,
    pub principal: String,
    pub provider: Provider,
    pub generation: i64,
    pub session_id: String,
}

impl Run {
    fn valid(&self) -> bool {
        !self.project_id.is_nil()
            && !self.thread_id.is_nil()
            && self.generation > 0
            && token(&self.account_id)
            && token(&self.principal)
            && token(&self.session_id)
    }
}

/// Check-scoped v1 artifact. Construct the host's copy from independent bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Artifact {
    check_id: String,
    id: String,
    digest: String,
    size_bytes: u64,
}

impl Artifact {
    pub fn verify(
        check_id: &str,
        id: &str,
        digest: &str,
        size_bytes: u64,
        bytes: &[u8],
    ) -> Result<Self, Reject> {
        if !token(check_id)
            || !token(id)
            || size_bytes != bytes.len() as u64
            || !valid_digest(digest)
            || digest != format!("sha256:{:x}", Sha256::digest(bytes))
        {
            return Err(Reject::InvalidArtifact);
        }
        Ok(Self {
            check_id: check_id.into(),
            id: id.into(),
            digest: digest.into(),
            size_bytes,
        })
    }

    fn key(&self) -> (&str, &str) {
        (&self.check_id, &self.id)
    }
}

/// Complete host snapshot. An empty manifest is valid only for a plan with
/// no required artifacts. Order artifacts by (check_id, id) at each read.
#[derive(Clone, PartialEq, Eq)]
pub struct Assignment {
    pub worker: Run,
    pub reviewer: Run,
    pub review_of: Uuid,
    pub reviewer_profile: String,
    pub require_cross_provider: bool,
    pub repository: String,
    pub branch: String,
    pub base_branch: String,
    pub source_revision: String,
    pub base_revision: String,
    pub integration_candidate: String,
    pub policy_revision: String,
    pub artifacts: Vec<Artifact>,
}

fn token(s: &str) -> bool {
    (1..=256).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}

fn lower_hex(s: &str, size: usize) -> bool {
    s.len() == size
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|b| b != b'0')
}

fn valid_digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|hex| lower_hex(hex, 64))
}

fn component(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn branch(s: &str) -> bool {
    s.len() <= 255
        && !s.starts_with('-')
        && !s.contains("..")
        && s.split('/').all(|part| {
            component(part)
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
        })
}

impl Assignment {
    fn validate(&self) -> Result<(), Reject> {
        let (w, r) = (&self.worker, &self.reviewer);
        if !w.valid()
            || !r.valid()
            || w.project_id != r.project_id
            || self.review_of != w.thread_id
            || self.reviewer_profile != "read_only"
            || w.thread_id == r.thread_id
            || w.account_id == r.account_id
            || w.principal == r.principal
            || w.session_id == r.session_id
            || (self.require_cross_provider && w.provider == r.provider)
        {
            return Err(Reject::Ineligible);
        }
        // T183 branch reads and record_review require SHA-1 even though v1
        // also represents SHA-256 Git IDs. Never truncate a longer head.
        if self.repository.len() > 140
            || self.repository.ends_with(".git")
            || self.repository.split('/').count() != 2
            || !self.repository.split('/').all(|part| {
                component(part) && !part.starts_with('-') && !matches!(part, "." | "..")
            })
            || !branch(&self.branch)
            || !branch(&self.base_branch)
            || self.branch == self.base_branch
            || !lower_hex(&self.source_revision, 40)
            || !lower_hex(&self.base_revision, 40)
            || !(lower_hex(&self.integration_candidate, 40)
                || lower_hex(&self.integration_candidate, 64))
            || !valid_digest(&self.policy_revision)
        {
            return Err(Reject::InvalidTarget);
        }
        if self.artifacts.len() > 256
            || self.artifacts.windows(2).any(|pair| pair[0].key() >= pair[1].key())
        {
            return Err(Reject::InvalidArtifact);
        }
        Ok(())
    }
}

/// Correlation only. Knowing or echoing the entire challenge proves nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Handoff {
    pub assignment: Assignment,
    pub nonce: Uuid,
}

/// Intentionally no public constructor, deserializer, trust bit or production
/// issuer. A future provider adapter inside this module must authenticate the
/// complete terminal event (including scope, nonce, decision and summary),
/// independently resolve its sender from the channel and attest read-only
/// execution and complete inspection. Never fill the sender from the echo.
pub struct AuthenticatedReview {
    sender: Run,
    echo: Handoff,
    verdict: Verdict,
}

#[derive(Clone, PartialEq, Eq)]
struct Verdict {
    passed: bool,
    summary: String,
}

/// Codex worker::cloud_turn (including TurnDone and assistant JSON) and
/// claude_cloud receipts / delivery are always Advisory. Neither provider
/// authenticates a review. cloud::check_profile rejects read_only for both.
pub enum Event<'a> {
    Advisory,
    Authenticated(&'a AuthenticatedReview),
}

/// The exact four tool arguments. Summary remains untrusted display text.
pub struct Proposal<'a> {
    pub id: String,
    pub expected_sha: &'a str,
    pub passed: bool,
    pub summary: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    FormalReviewRequired,
    Ineligible,
    InvalidTarget,
    InvalidArtifact,
    Revoked,
    WrongHandoff,
    InvalidEvent,
    Replay,
    Conflict,
    Pending,
}

struct Active {
    handoff: Handoff,
    expires_at: Instant,
    verdict: Option<Verdict>,
}

/// Serialize transitions with the host's worker registry. No replay cache is
/// needed. At most one challenge and one verified result survive per slot.
#[derive(Default)]
pub struct ReviewSlot {
    active: Option<Active>,
}

impl ReviewSlot {
    /// Retire the previous result even if the replacement is invalid or is
    /// for the very same commit. Only the host starts a new assignment.
    pub fn replace(
        &mut self,
        assignment: Assignment,
        expires_at: Instant,
    ) -> Result<Handoff, Reject> {
        self.revoke();
        assignment.validate()?;
        if expires_at <= Instant::now() {
            return Err(Reject::Revoked);
        }
        let handoff = Handoff {
            assignment,
            nonce: Uuid::new_v4(),
        };
        self.active = Some(Active {
            handoff: handoff.clone(),
            expires_at,
            verdict: None,
        });
        Ok(handoff)
    }

    pub fn revoke(&mut self) {
        self.active = None;
    }

    /// Ignore late notifications for a different run of this thread.
    pub fn stop(&mut self, thread_id: Uuid, generation: i64) {
        if let Some(active) = &self.active {
            let a = &active.handoff.assignment;
            if [&a.worker, &a.reviewer]
                .iter()
                .any(|run| run.thread_id == thread_id && run.generation == generation)
            {
                self.revoke();
            }
        }
    }

    /// Supply None on an unavailable or incomplete observation. An observed
    /// head change consumes the challenge permanently, even after a rewind.
    pub fn observe(&mut self, live: Option<&Assignment>) -> Result<(), Reject> {
        let active = self.active.as_ref().ok_or(Reject::Revoked)?;
        if live != Some(&active.handoff.assignment) || Instant::now() >= active.expires_at {
            self.revoke();
            return Err(Reject::Revoked);
        }
        Ok(())
    }

    pub fn receive(&mut self, live: Option<&Assignment>, event: Event<'_>) -> Result<(), Reject> {
        self.observe(live)?;
        let Event::Authenticated(review) = event else {
            return Err(Reject::FormalReviewRequired);
        };
        let active = self.active.as_mut().ok_or(Reject::Revoked)?;
        if review.echo.nonce != active.handoff.nonce {
            return Err(Reject::WrongHandoff);
        }
        let summary = &review.verdict.summary;
        if review.sender != active.handoff.assignment.reviewer
            || review.echo != active.handoff
            || summary.len() > 4096
            || summary.trim().is_empty()
            || summary.chars().any(|c| c.is_control() && c != '\n')
        {
            self.revoke();
            return Err(Reject::InvalidEvent);
        }
        if let Some(first) = &active.verdict {
            if first == &review.verdict {
                return Err(Reject::Replay);
            }
            self.revoke();
            return Err(Reject::Conflict);
        }
        active.verdict = Some(review.verdict.clone());
        Ok(())
    }

    /// Final synchronous recheck. Consume before the callback, so even a failed
    /// delivery cannot be retried with this nonce. Do not queue the borrowed
    /// proposal, attribute it to a local reviewer or execute a tool here.
    pub fn with_proposal(
        &mut self,
        live: Option<&Assignment>,
        handoff: &Handoff,
        inspect: impl FnOnce(Proposal<'_>),
    ) -> Result<(), Reject> {
        self.observe(live)?;
        let active = self.active.as_mut().ok_or(Reject::Revoked)?;
        if &active.handoff != handoff {
            return Err(Reject::WrongHandoff);
        }
        let verdict = active.verdict.take().ok_or(Reject::Pending)?;
        self.revoke();
        let a = &handoff.assignment;
        inspect(Proposal {
            id: a.worker.thread_id.to_string(),
            expected_sha: &a.source_revision,
            passed: verdict.passed,
            summary: &verdict.summary,
        });
        Ok(())
    }
}
