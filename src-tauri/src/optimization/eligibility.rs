//! Observation only. Even ShadowReady leaves existing CI, publication, visual
//! signoff and owner decisions in force. No wire format, runner or status writer.
//!
//! Integration on Studio c3c98b56: call under a host snapshot/registry lock after
//! all waits. Re-read both refs, actual integration candidate, protected policy,
//! worker, review assignments, revocations, execution grants and clock. Advance
//! head_generation on *every* change (including a rewind), never reuse it after
//! restart. Missing tracking, an incomplete snapshot or unreliable time is unknown.
//! Do not cache the decision. Roll back by switching off shadow evaluation and
//! retaining the journal, including delivery of outstanding failures.
//!
//! Standalone: rustc --edition=2021 --test eligibility.rs -o <scratch>/eligibility

use std::collections::{BTreeMap, BTreeSet};

const MAX_CHECKS: usize = 4096;
const MAX_REVIEWS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scope<'a> {
    pub project: &'a str,
    pub trust_domain: &'a str,
    pub repository: &'a str,
}

/// Canonical host identities. plan_binding is T202 Scope::binding of the exact
/// independently selected plan bytes, including exclusions and dependency edges.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target<'a> {
    pub scope: Scope<'a>,
    pub branch: &'a str,
    pub base_branch: &'a str,
    pub source_revision: &'a str,
    pub base_revision: &'a str,
    pub integration_candidate: &'a str,
    pub policy_revision: &'a str,
    pub head_generation: u64,
    pub plan_binding: &'a str,
}

fn token(s: &str) -> bool {
    (1..=256).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}

fn hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && s.bytes().any(|b| b != b'0')
}

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|s| s.len() == 64 && hex(s))
}

impl Target<'_> {
    fn valid(&self) -> bool {
        let scope = self.scope;
        [scope.project, scope.trust_domain, scope.repository, self.branch, self.base_branch]
            .into_iter().all(token)
            && self.branch != self.base_branch
            // Council's verify_review_sha and T216 require full SHA-1 refs.
            && [self.source_revision, self.base_revision].into_iter().all(|s| s.len() == 40 && hex(s))
            && matches!(self.integration_candidate.len(), 40 | 64)
            && hex(self.integration_candidate)
            && digest(self.policy_revision)
            && digest(self.plan_binding)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Actor<'a> {
    pub principal: &'a str,
    pub account: &'a str,
    pub thread: &'a str,
    pub session: &'a str,
    pub generation: i64,
    pub provider: Provider,
}

impl Actor<'_> {
    fn valid(&self) -> bool {
        self.generation > 0
            && [self.principal, self.account, self.thread, self.session]
                .into_iter()
                .all(token)
    }

    fn independent(&self, other: &Self) -> bool {
        self.principal != other.principal
            && self.account != other.account
            && self.thread != other.thread
            && self.session != other.session
    }
}

/// Authenticated by the host against the original target, independently of
/// the current snapshot. Never construct from a proposal, exit code or error.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConfirmedFailure<'a>(pub Target<'a>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ci<'a> {
    /// The unchanged, authoritative CI path is available for this target.
    Existing,
    Unavailable,
    /// Authenticated, applicable required failure.
    Failed(ConfirmedFailure<'a>),
}

#[derive(Clone, Copy)]
pub struct Current<'a> {
    pub target: Target<'a>,
    pub worker: Actor<'a>,
    pub now_ms: u64,
    pub ci: Ci<'a>,
    pub shadow_enabled: bool,
}

/// From the protected host policy and independent planner. Never adopt a
/// candidate's changed policy, selection, exclusions or lower review threshold.
#[derive(Clone, Copy)]
pub struct Policy<'a> {
    pub revision: &'a str,
    pub plan_binding: &'a str,
    pub required: &'a [&'a str],
    pub minimum_reviews: usize,
    pub cross_provider: bool,
}

/// T217 Evidence fields consumed as T202 Trust.runs[check_id]. Dependencies
/// are the authenticated direct prerequisite component keys.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Attestation<'a> {
    pub check_id: &'a str,
    pub executor: &'a str,
    pub run_id: &'a str,
    pub result_binding: &'a str,
    pub dependencies: &'a BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
pub struct Receipt<'a> {
    pub project: &'a str,
    pub trust_domain: &'a str,
    pub head_generation: u64,
    pub plan_binding: &'a str,
    pub run: Attestation<'a>,
    pub executor_principal: &'a str,
    pub exit_code: i32,
    pub completed_ms: u64,
    pub checked_ms: u64,
    pub valid_until_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding<'a> {
    pub target: Target<'a>,
    pub aggregate: &'a str,
}

#[derive(Clone, Copy)]
pub enum Evidence<'a> {
    Ready(Binding<'a>, &'a [Attestation<'a>]),
    RequiresVerification,
    /// Graph, policy or other conflict. A block alone does not prove failure.
    Blocked,
    /// Authenticated applicable failure, even in an otherwise invalid batch.
    Failed(ConfirmedFailure<'a>),
}

/// T216 19132d61. Borrow only inside ReviewSlot::with_proposal. Map the
/// proposal's id, expected_sha and passed alongside the rechecked handoff
/// assignment and its host pins. Never copy the summary or count this as a vote.
#[derive(Clone, Copy)]
pub struct Proposal<'a> {
    pub target: Target<'a>,
    pub id: &'a str,
    pub expected_sha: &'a str,
    pub passed: bool,
}

/// The host must have authenticated the entire record at issue, including
/// these pins. Never backfill missing pins on an older head-only review.
#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub binding: Binding<'a>,
    pub worker: Actor<'a>,
    pub issued_ms: u64,
    pub valid_until_ms: u64,
}

impl Record<'_> {
    fn current(&self, live: &Current<'_>, binding: Binding<'_>, completed_ms: u64) -> bool {
        self.binding == binding
            && self.worker == live.worker
            && completed_ms <= self.issued_ms
            && self.issued_ms <= live.now_ms
            && live.now_ms < self.valid_until_ms
    }
}

#[derive(Clone, Copy)]
pub struct FormalReview<'a> {
    pub record: Record<'a>,
    pub reviewer: Actor<'a>,
}

#[derive(Clone, Copy)]
pub enum Reviews<'a> {
    Passes(&'a [FormalReview<'a>]),
    OutstandingFailure(ConfirmedFailure<'a>),
    Unknown,
}

/// Separate external approval of precisely the T202 aggregate. This pilot
/// requires a principal independent of the worker, executors and reviewers.
#[derive(Clone, Copy)]
pub struct Approval<'a> {
    pub record: Record<'a>,
    pub principal: &'a str,
}

/// Trusted, synchronous, consistent host view. No implementation from worker
/// JSON, account labels, repository files, echoed IDs or previous decisions.
/// Resolve aliases to canonical principals across roles. Return None/Unknown
/// on unverified provenance, revocation, Stop, supersession or lookup failure.
pub trait Host {
    fn current(&self) -> Option<Current<'_>>;
    fn policy(&self) -> Option<Policy<'_>>;

    /// T217 9c767368 Pending::handoff only. Authenticate each latest grant and
    /// its whole original result, including expiry. Revalidate before evaluation.
    fn receipts(&self) -> Option<&[Receipt<'_>]>;

    /// T202 9860ec13 evaluate with those bytes, measured inputs, scoped artifacts,
    /// current plan, generation and time. Only project Ready from a final ready
    /// decision, complete reused IDs and Some(aggregate) with external Approval.
    /// The initial evaluation with no approval may also return Some(aggregate).
    fn evidence(&self) -> Evidence<'_>;

    /// Actual local read-only record_review verdicts on this assignment only.
    /// Require verify_review_sha, complete inspection and eligible_reviewer.
    /// Supply all latest independent verdicts, preserving outstanding failures.
    fn reviews(&self) -> Reviews<'_>;

    /// Independently authorized and unrevoked. Neither proposal nor verdict
    /// supplies this authority. Use this same record for T202 Trust.approval.
    fn approval(&self) -> Option<Approval<'_>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    UnknownTarget,
    NoCi,
    Rollback,
    Policy,
    Evidence,
    Receipts,
    Proposal,
    Review,
    Approval,
    Failed,
    Disabled,
    Storage,
}

#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub enum Decision {
    ShadowReady,
    RequireExistingCi(Reason),
    Blocked(Reason),
}

/// Empty, Predicted and Failed are per exact Target. Disabled is a monotonic
/// latch on its entire Scope, across workers, branches, policies and restarts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    Empty,
    Predicted,
    Failed,
    Disabled,
}

#[derive(Debug)]
pub struct Unavailable;

/// Serialize by Scope. Read the latch first, otherwise read the exact Target
/// history. Apply the transition once and durably commit before returning its
/// result. No stale reads, eviction of unresolved predictions or automatic reset.
/// Missing/corrupt storage, rollback, capacity limits and uncertain commits must
/// return Err, never Empty. Retain failed deliveries for retry and quarantine
/// that scope until reconciled. Rollback of the pilot cannot erase the latch.
pub trait Storage {
    fn update(
        &mut self,
        target: &Target<'_>,
        transition: impl FnOnce(History) -> History,
    ) -> Result<History, Unavailable>;
}

/// Call even after Stop, rollback or ref movement for an independently
/// authenticated contradiction to the ORIGINAL target. Authoritative CI can
/// have a different run (and no aggregate), so correlate by target, not run.
/// Unverified reports and stale failures for other targets cannot disable it.
pub fn record_failure(
    store: &mut impl Storage,
    ConfirmedFailure(target): ConfirmedFailure<'_>,
) -> Result<History, Unavailable> {
    if !target.valid() {
        return Err(Unavailable);
    }
    store.update(&target, |state| match state {
        History::Predicted | History::Disabled => History::Disabled,
        History::Empty | History::Failed => History::Failed,
    })
}

fn coverage<'a>(
    live: &Current<'_>,
    policy: &Policy<'_>,
    runs: &[Attestation<'_>],
    receipts: &'a [Receipt<'_>],
) -> Result<BTreeSet<&'a str>, Reason> {
    let target = live.target;
    let n = policy.required.len();
    if !(1..=MAX_CHECKS).contains(&n)
        || policy.revision != target.policy_revision
        || policy.plan_binding != target.plan_binding
        || !(1..=MAX_REVIEWS).contains(&policy.minimum_reviews)
    {
        return Err(Reason::Policy);
    }
    if runs.len() != n || receipts.len() != n {
        return Err(Reason::Receipts);
    }
    let mut required = BTreeSet::new();
    for &id in policy.required {
        if !token(id) || !required.insert(id) {
            return Err(Reason::Policy);
        }
    }
    let mut expected = BTreeMap::new();
    for run in runs {
        if !token(run.check_id)
            || !required.remove(run.check_id)
            || !token(run.executor)
            || !token(run.run_id)
            || !digest(run.result_binding)
            || run.dependencies.len() > n
        {
            return Err(Reason::Evidence);
        }
        expected.insert(run.check_id, run);
    }
    let mut ids = BTreeSet::new();
    let mut executors = BTreeSet::new();
    for receipt in receipts {
        let run = &receipt.run;
        if receipt.project != target.scope.project
            || receipt.trust_domain != target.scope.trust_domain
            || receipt.head_generation != target.head_generation
            || receipt.plan_binding != target.plan_binding
            || !token(receipt.executor_principal)
            || receipt.executor_principal == live.worker.principal
            || receipt.exit_code != 0
            || receipt.completed_ms > receipt.checked_ms
            || receipt.checked_ms > live.now_ms
            || live.now_ms >= receipt.valid_until_ms
            || !token(run.check_id)
            || expected.remove(run.check_id) != Some(run)
            || !ids.insert(run.run_id)
        {
            return Err(Reason::Receipts);
        }
        executors.insert(receipt.executor_principal);
    }
    Ok(executors)
}

fn verify(
    host: &impl Host,
    live: &Current<'_>,
    evidence: Evidence<'_>,
    reviews: Reviews<'_>,
    proposal: Option<Proposal<'_>>,
) -> Result<(), Reason> {
    let policy = host.policy().ok_or(Reason::Policy)?;
    let Evidence::Ready(binding, runs) = evidence else {
        return Err(Reason::Evidence);
    };
    if binding.target != live.target || !digest(binding.aggregate) {
        return Err(Reason::Evidence);
    }
    let receipts = host.receipts().ok_or(Reason::Receipts)?;
    let executors = coverage(live, &policy, runs, receipts)?;
    let completed_ms = receipts
        .iter()
        .map(|r| r.completed_ms)
        .max()
        .ok_or(Reason::Receipts)?;

    // An advisory conflict warrants a fresh check. An advisory pass grants nothing.
    if let Some(p) = proposal {
        if p.target != live.target
            || p.id != live.worker.thread
            || p.expected_sha != live.target.source_revision
            || !p.passed
        {
            return Err(Reason::Proposal);
        }
    }

    let Reviews::Passes(passes) = reviews else {
        return Err(Reason::Review);
    };
    if !(policy.minimum_reviews..=MAX_REVIEWS).contains(&passes.len()) {
        return Err(Reason::Review);
    }
    for (i, pass) in passes.iter().enumerate() {
        let actor = &pass.reviewer;
        if !pass.record.current(live, binding, completed_ms)
            || !actor.valid()
            || !actor.independent(&live.worker)
            || executors.contains(actor.principal)
            || (policy.cross_provider && actor.provider == live.worker.provider)
            || passes[..i]
                .iter()
                .any(|other| !actor.independent(&other.reviewer))
        {
            return Err(Reason::Review);
        }
    }
    let approval = host.approval().ok_or(Reason::Approval)?;
    if !approval.record.current(live, binding, completed_ms)
        || !token(approval.principal)
        || approval.principal == live.worker.principal
        || passes
            .iter()
            .any(|p| p.reviewer.principal == approval.principal)
        || executors.contains(approval.principal)
    {
        return Err(Reason::Approval);
    }
    Ok(())
}

/// Evaluate one observation under the host lock. Only a durable prediction can
/// produce ShadowReady. Never let a missing approval mask a late failure.
pub fn evaluate(
    host: &impl Host,
    store: &mut impl Storage,
    proposal: Option<Proposal<'_>>,
) -> Decision {
    use Decision::*;
    let Some(live) = host.current().filter(|c| c.target.valid()) else {
        return Blocked(Reason::UnknownTarget);
    };
    let evidence = host.evidence();
    let reviews = host.reviews();
    // Process every negative before any fallback. A delayed failure must
    // neither poison the new target nor be lost behind another failure.
    let mut failure = None;
    let mut observe = |event: ConfirmedFailure<'_>| {
        failure = Some(match record_failure(store, event) {
            Err(_) => Reason::Storage,
            Ok(_) if failure == Some(Reason::Storage) => Reason::Storage,
            Ok(_) if event.0 == live.target => Reason::Failed,
            Ok(_) => failure.unwrap_or(Reason::UnknownTarget),
        });
    };
    if let Ci::Failed(event) = live.ci {
        observe(event);
    }
    if let Evidence::Failed(event) = evidence {
        observe(event);
    }
    if let Reviews::OutstandingFailure(event) = reviews {
        observe(event);
    }
    if let Some(reason) = failure {
        return Blocked(reason);
    }
    if live.ci != Ci::Existing {
        return Blocked(Reason::NoCi);
    }
    if !live.shadow_enabled {
        return RequireExistingCi(Reason::Rollback);
    }
    if !live.worker.valid() {
        return Blocked(Reason::UnknownTarget);
    }
    if matches!(evidence, Evidence::Blocked) {
        return Blocked(Reason::Evidence);
    }
    match verify(host, &live, evidence, reviews, proposal) {
        Err(Reason::Policy) => return Blocked(Reason::Policy),
        Err(reason) => return RequireExistingCi(reason),
        Ok(()) => {}
    }
    match store.update(&live.target, |state| match state {
        History::Empty => History::Predicted,
        other => other,
    }) {
        Ok(History::Predicted) => ShadowReady,
        Ok(History::Failed) => Blocked(Reason::Failed),
        Ok(History::Disabled) => RequireExistingCi(Reason::Disabled),
        _ => Blocked(Reason::Storage),
    }
}
