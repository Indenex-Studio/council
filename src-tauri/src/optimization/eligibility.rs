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
//! Standalone: rustc --edition=2021 -O --test eligibility.rs -o <scratch>/eligibility
//! Then run the binary with --test-threads=1 --nocapture for simulated timings.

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
    /// its whole original result. Resolve executor_principal from the independent
    /// runner identity. Convert authenticated valid_until to Unix milliseconds
    /// without extending it and check the grant's expiry. After a wait or restart
    /// reauthenticate the entire batch or return None. Never replay a wire result.
    fn receipts(&self) -> Option<&[Receipt<'_>]>;

    /// T202 9860ec13 evaluate with those bytes, measured inputs, scoped artifacts,
    /// current plan, generation and time. Only project Ready from a final ready
    /// decision, complete reused IDs and Some(aggregate) with external Approval.
    /// The initial evaluation with no approval may also return Some(aggregate).
    /// Keep it RequiresVerification until re-evaluated with the real approval.
    fn evidence(&self) -> Evidence<'_>;

    /// Actual local read-only record_review verdicts on this assignment only.
    /// Require verify_review_sha, complete inspection and eligible_reviewer.
    /// Preserve critical_verdicts, including the stricter quorum and outstanding
    /// failures. Main's head-only timeline record alone cannot supply Record.
    fn reviews(&self) -> Reviews<'_>;

    /// Independently authorized and unrevoked. Neither proposal nor verdict
    /// supplies this authority. Pass record.binding.aggregate and the same
    /// valid_until_ms (Unix milliseconds) to T202 Trust.approval.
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

/// Unseen, Predicted and Failed are per exact Target. Disabled is a monotonic
/// latch on its entire Scope, across workers, branches, policies and restarts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    /// Proven absence of this target in an initialized, intact scope.
    Unseen,
    Predicted,
    Failed,
    Disabled,
}

#[derive(Debug)]
pub struct Unavailable;

/// The protected host registry enrolls a canonical scope exactly once, with
/// a nonzero, non-reusable epoch and revision 1. Enrollment requires independent
/// proof of first use. Neither evaluation nor recovery may initialize a scope.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint<'a> {
    pub scope: Scope<'a>,
    pub epoch: u64,
    pub revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Predict,
    ConfirmFailure,
}

pub struct Snapshot<'a> {
    pub host: Checkpoint<'a>,
    pub journal: Checkpoint<'a>,
    pub history: History,
}

/// Serialize by scope. Supply the current, independently authenticated host
/// checkpoint and the verified journal checkpoint. The registry must survive
/// loss or rollback of the journal. Verify integrity and complete coverage
/// (including the disable latch) before reporting even one absent row.
/// A missing, reset, expired or unverifiable source is Err. Never infer either
/// checkpoint from the other, from worker data or from a cached decision.
///
/// Durably queue ConfirmFailure against the original target before attempting
/// delivery. Block predictions for that scope while any failure is outstanding
/// or a write is uncertain, including across restart. Reconcile both sources
/// and redeliver pending failures before resuming. Never clear a disable latch.
///
/// Under the same lock read Disabled first, else the exact target history.
/// Abort on callback error. Commit the transition and host checkpoint together,
/// advancing the revision once per transaction, even for a repeat prediction.
/// Return the durable checkpoint only after acknowledgement. Ambiguous
/// outcomes always return Err.
pub trait Storage {
    fn update<'a>(
        &'a mut self,
        target: &Target<'a>,
        change: Change,
        transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable>;
}

fn update_history(
    store: &mut impl Storage,
    target: &Target<'_>,
    change: Change,
) -> Result<History, Unavailable> {
    let mut expected = None;
    let committed = store.update(target, change, |snapshot| {
        let host = snapshot.host;
        if host.scope != target.scope
            || host.epoch == 0
            || host.revision == 0
            || host != snapshot.journal
        {
            return Err(Unavailable);
        }
        let state = match (change, snapshot.history) {
            (Change::Predict, History::Unseen) => History::Predicted,
            (Change::ConfirmFailure, History::Predicted) => History::Disabled,
            (Change::ConfirmFailure, History::Unseen) => History::Failed,
            _ => snapshot.history,
        };
        let revision = host.revision.checked_add(1).ok_or(Unavailable)?;
        expected = Some((host.epoch, revision, state));
        Ok(state)
    })?;
    let (epoch, revision, state) = expected.ok_or(Unavailable)?;
    if committed.scope != target.scope
        || committed.epoch != epoch
        || committed.revision != revision
    {
        return Err(Unavailable);
    }
    Ok(state)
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
    update_history(store, &target, Change::ConfirmFailure)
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
    let current = host.current();
    let evidence = host.evidence();
    let reviews = host.reviews();
    // Process every negative before any fallback. A delayed failure must
    // neither poison the new target nor be lost behind another failure.
    let mut failure = None;
    let mut observe = |event: ConfirmedFailure<'_>| {
        failure = Some(match record_failure(store, event) {
            Err(_) => Reason::Storage,
            Ok(_) if failure == Some(Reason::Storage) => Reason::Storage,
            Ok(_) if current.is_some_and(|c| event.0 == c.target) => Reason::Failed,
            Ok(_) => failure.unwrap_or(Reason::UnknownTarget),
        });
    };
    if let Some(Ci::Failed(event)) = current.map(|c| c.ci) {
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
    let Some(live) = current.filter(|c| c.target.valid()) else {
        return Blocked(Reason::UnknownTarget);
    };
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
    match update_history(store, &live.target, Change::Predict) {
        Ok(History::Predicted) => ShadowReady,
        Ok(History::Failed) => Blocked(Reason::Failed),
        Ok(History::Disabled) => RequireExistingCi(Reason::Disabled),
        _ => Blocked(Reason::Storage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;

    const HEAD: &str = "1111111111111111111111111111111111111111";
    const BASE: &str = "2222222222222222222222222222222222222222";
    const MERGE: &str = "3333333333333333333333333333333333333333";
    const OLD: &str = "4444444444444444444444444444444444444444";
    const POLICY: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const PLAN: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const AGG: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    const RESULT: &str = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    const OTHER: &str = "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const TARGET: Target<'static> = Target {
        scope: Scope {
            project: "one",
            trust_domain: "local",
            repository: "studio/council",
        },
        branch: "feature",
        base_branch: "main",
        source_revision: HEAD,
        base_revision: BASE,
        integration_candidate: MERGE,
        policy_revision: POLICY,
        head_generation: 7,
        plan_binding: PLAN,
    };
    const WORKER: Actor<'static> = Actor {
        principal: "author",
        account: "account1",
        thread: "worker",
        session: "s1",
        generation: 1,
        provider: Provider::Codex,
    };
    const REVIEWER: Actor<'static> = Actor {
        principal: "reviewer",
        account: "account2",
        thread: "reader",
        session: "s2",
        generation: 2,
        provider: Provider::Claude,
    };
    const PROPOSAL: Proposal<'static> = Proposal {
        target: TARGET,
        id: WORKER.thread,
        expected_sha: HEAD,
        passed: true,
    };
    static DEPS: BTreeMap<String, String> = BTreeMap::new();

    // Simulated trusted registry and independently restorable journal pages.
    type Namespace = [String; 3];
    type Row = ([String; 7], u64);

    fn namespace(scope: Scope<'_>) -> Namespace {
        [scope.project, scope.trust_domain, scope.repository].map(str::to_owned)
    }

    #[derive(Clone, PartialEq, Eq)]
    struct Page {
        checkpoint: Checkpoint<'static>,
        rows: BTreeMap<Row, History>,
        disabled: bool,
    }

    #[derive(Default, Clone)]
    struct Durable {
        // A separate full copy models the registry's authenticated seal over
        // the complete scope, including the absence of a particular target.
        registry: BTreeMap<Namespace, Page>,
        pages: BTreeMap<Namespace, Page>,
        pending: BTreeSet<(Namespace, Row)>,
        uncertain: BTreeSet<Namespace>,
    }

    #[derive(Clone, Copy)]
    enum Fault {
        LostAck,
        StaleAck,
    }

    #[derive(Default)]
    struct Journal {
        disk: Durable,
        unavailable: bool,
        fault: Option<Fault>,
    }

    impl Journal {
        fn initialized() -> Self {
            let mut journal = Self::default();
            journal.enroll(TARGET.scope);
            journal
        }

        // Explicit fixture-only first use. Never called by open or update.
        fn enroll(&mut self, scope: Scope<'static>) {
            let key = namespace(scope);
            let checkpoint = Checkpoint {
                scope,
                epoch: 17,
                revision: 1,
            };
            let page = Page {
                checkpoint,
                rows: BTreeMap::new(),
                disabled: false,
            };
            assert!(self.disk.registry.insert(key.clone(), page.clone()).is_none());
            assert!(self.disk.pages.insert(key, page).is_none());
        }

        fn reopen(&self) -> Self {
            Self {
                disk: self.disk.clone(),
                ..Self::default()
            }
        }

        fn primary(&self) -> &Page {
            &self.disk.pages[&namespace(TARGET.scope)]
        }

        // Simulate trusted recovery after independently verifying the exact
        // committed snapshot. Pending failures still require redelivery.
        fn reconcile(&mut self, scope: Scope<'_>) {
            let key = namespace(scope);
            let anchor = &self.disk.registry[&key];
            assert!(anchor.checkpoint.scope == scope && anchor == &self.disk.pages[&key]);
            assert!(self.disk.uncertain.remove(&key));
        }
    }

    impl Storage for Journal {
        fn update<'a>(
            &'a mut self,
            t: &Target<'a>,
            change: Change,
            transition: impl FnOnce(Snapshot<'a>) -> Result<History, Unavailable>,
        ) -> Result<Checkpoint<'a>, Unavailable> {
            let scope = namespace(t.scope);
            let pins = [
                t.branch,
                t.base_branch,
                t.source_revision,
                t.base_revision,
                t.integration_candidate,
                t.policy_revision,
                t.plan_binding,
            ]
            .map(str::to_owned);
            let row = (pins, t.head_generation);
            let event = (scope.clone(), row.clone());
            if change == Change::ConfirmFailure {
                self.disk.pending.insert(event.clone());
            } else if self.disk.pending.iter().any(|(key, _)| key == &scope) {
                return Err(Unavailable);
            }
            if self.unavailable || self.disk.uncertain.contains(&scope) {
                return Err(Unavailable);
            }
            let anchor = self.disk.registry.get_mut(&scope).ok_or(Unavailable)?;
            let page = self.disk.pages.get_mut(&scope).ok_or(Unavailable)?;
            if anchor.rows != page.rows || anchor.disabled != page.disabled {
                return Err(Unavailable);
            }
            let prior = if page.disabled {
                History::Disabled
            } else {
                page.rows.get(&row).copied().unwrap_or(History::Unseen)
            };
            let before = anchor.checkpoint;
            let state = transition(Snapshot {
                host: before,
                journal: page.checkpoint,
                history: prior,
            })?;
            page.checkpoint.revision = before.revision.checked_add(1).ok_or(Unavailable)?;
            if state != prior {
                if state == History::Disabled {
                    page.disabled = true;
                } else {
                    page.rows.insert(row, state);
                }
            }
            *anchor = page.clone();
            if let Some(fault) = self.fault {
                self.disk.uncertain.insert(scope);
                return match fault {
                    Fault::LostAck => Err(Unavailable),
                    Fault::StaleAck => Ok(before),
                };
            }
            self.disk.pending.remove(&event);
            Ok(anchor.checkpoint)
        }
    }

    struct Fixture {
        tracked: bool,
        live: Current<'static>,
        policy: Policy<'static>,
        binding: Binding<'static>,
        runs: Vec<Attestation<'static>>,
        receipts: Option<Vec<Receipt<'static>>>,
        passes: Vec<FormalReview<'static>>,
        approval: Option<Approval<'static>>,
        evidence: Option<Evidence<'static>>,
        reviews: Option<Reviews<'static>>,
    }

    impl Host for Fixture {
        fn current(&self) -> Option<Current<'_>> {
            self.tracked.then_some(self.live)
        }
        fn policy(&self) -> Option<Policy<'_>> {
            Some(self.policy)
        }
        fn receipts(&self) -> Option<&[Receipt<'_>]> {
            self.receipts.as_deref()
        }
        fn evidence(&self) -> Evidence<'_> {
            self.evidence
                .unwrap_or(Evidence::Ready(self.binding, &self.runs))
        }
        fn reviews(&self) -> Reviews<'_> {
            self.reviews.unwrap_or(Reviews::Passes(&self.passes))
        }
        fn approval(&self) -> Option<Approval<'_>> {
            self.approval
        }
    }

    fn fixture(target: Target<'static>) -> Fixture {
        let binding = Binding {
            target,
            aggregate: AGG,
        };
        let record = Record {
            binding,
            worker: WORKER,
            issued_ms: 90,
            valid_until_ms: 120,
        };
        let runs = vec![
            Attestation {
                check_id: "lint",
                executor: "host",
                run_id: "1",
                result_binding: RESULT,
                dependencies: &DEPS,
            },
            Attestation {
                check_id: "test",
                executor: "host",
                run_id: "2",
                result_binding: OTHER,
                dependencies: &DEPS,
            },
        ];
        let receipts = runs
            .iter()
            .rev()
            .map(|&run| Receipt {
                project: target.scope.project,
                trust_domain: target.scope.trust_domain,
                head_generation: target.head_generation,
                plan_binding: target.plan_binding,
                run,
                executor_principal: "runner",
                exit_code: 0,
                completed_ms: 80,
                checked_ms: 100,
                valid_until_ms: 110,
            })
            .collect();
        Fixture {
            tracked: true,
            live: Current {
                target,
                worker: WORKER,
                now_ms: 100,
                ci: Ci::Existing,
                shadow_enabled: true,
            },
            policy: Policy {
                revision: target.policy_revision,
                plan_binding: target.plan_binding,
                required: &["lint", "test"],
                minimum_reviews: 1,
                cross_provider: true,
            },
            binding,
            runs,
            receipts: Some(receipts),
            passes: vec![FormalReview {
                record,
                reviewer: REVIEWER,
            }],
            approval: Some(Approval {
                record,
                principal: "owner",
            }),
            evidence: None,
            reviews: None,
        }
    }

    impl Fixture {
        fn decide(&self) -> Decision {
            evaluate(self, &mut Journal::initialized(), Some(PROPOSAL))
        }
    }

    #[test]
    fn a_proposal_grants_neither_formal_review_nor_aggregate_approval() {
        let mut host = fixture(TARGET);
        let mut journal = Journal::initialized();
        assert_eq!(evaluate(&host, &mut journal, None), ShadowReady);
        assert_eq!(host.decide(), ShadowReady);
        for proposal in [
            Proposal {
                passed: false,
                ..PROPOSAL
            },
            Proposal {
                id: "someone-else",
                ..PROPOSAL
            },
            Proposal {
                expected_sha: OLD,
                ..PROPOSAL
            },
            Proposal {
                target: Target {
                    base_revision: OLD,
                    ..TARGET
                },
                ..PROPOSAL
            },
        ] {
            assert_eq!(
                evaluate(&host, &mut journal, Some(proposal)),
                RequireExistingCi(Reason::Proposal)
            );
        }
        host.reviews = Some(Reviews::Unknown);
        assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
        host.reviews = None;
        host.approval = None;
        assert_eq!(host.decide(), RequireExistingCi(Reason::Approval));
        host.passes.clear();
        assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
    }

    #[test]
    fn self_review_aliases_and_self_approval_are_rejected() {
        let mut host = fixture(TARGET);
        for reviewer in [
            Actor {
                principal: WORKER.principal,
                ..REVIEWER
            },
            Actor {
                account: WORKER.account,
                ..REVIEWER
            },
            Actor {
                thread: WORKER.thread,
                ..REVIEWER
            },
            Actor {
                session: WORKER.session,
                ..REVIEWER
            },
            Actor {
                provider: WORKER.provider,
                ..REVIEWER
            },
            Actor {
                principal: "runner",
                ..REVIEWER
            },
            Actor {
                principal: "",
                ..REVIEWER
            },
        ] {
            host.passes[0].reviewer = reviewer;
            assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
        }
        host.passes[0].reviewer = REVIEWER;
        for principal in [WORKER.principal, REVIEWER.principal, "runner", ""] {
            host.approval.as_mut().unwrap().principal = principal;
            assert_eq!(host.decide(), RequireExistingCi(Reason::Approval));
        }
    }

    #[test]
    fn stale_head_changed_base_candidate_policy_or_rewind_invalidates_every_record() {
        for old in [
            Target {
                source_revision: OLD,
                ..TARGET
            },
            Target {
                base_revision: OLD,
                ..TARGET
            },
            Target {
                integration_candidate: OLD,
                ..TARGET
            },
            Target {
                policy_revision: OTHER,
                ..TARGET
            },
            Target {
                head_generation: 6,
                ..TARGET
            },
            Target {
                plan_binding: OTHER,
                ..TARGET
            },
            Target {
                base_branch: "release",
                ..TARGET
            },
            Target {
                scope: Scope {
                    project: "foreign",
                    ..TARGET.scope
                },
                ..TARGET
            },
        ] {
            let mut host = fixture(TARGET);
            host.binding.target = old;
            assert_eq!(host.decide(), RequireExistingCi(Reason::Evidence));
            host.binding.target = TARGET;
            host.passes[0].record.binding.target = old;
            assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
            host.passes[0].record.binding.target = TARGET;
            host.approval.as_mut().unwrap().record.binding.target = old;
            assert_eq!(host.decide(), RequireExistingCi(Reason::Approval));
        }
        let mut host = fixture(TARGET);
        host.live.target.source_revision = "11111111";
        assert_eq!(host.decide(), Blocked(Reason::UnknownTarget));
    }

    #[test]
    fn a_new_run_or_worker_invalidates_prior_approval() {
        let mut host = fixture(TARGET);
        host.binding.aggregate = OTHER;
        assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
        host.passes[0].record.binding = host.binding;
        assert_eq!(host.decide(), RequireExistingCi(Reason::Approval));
        host.live.worker.generation += 1;
        assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
    }

    #[test]
    fn missing_or_untrusted_provenance_and_ambiguous_evidence_never_pass() {
        let mut host = fixture(TARGET);
        host.live.ci = Ci::Unavailable;
        assert_eq!(host.decide(), Blocked(Reason::NoCi));
        host.live.ci = Ci::Existing;
        host.evidence = Some(Evidence::RequiresVerification);
        assert_eq!(host.decide(), RequireExistingCi(Reason::Evidence));
        host.evidence = Some(Evidence::Blocked);
        assert_eq!(host.decide(), Blocked(Reason::Evidence));
        host.evidence = None;
        host.receipts = None;
        assert_eq!(host.decide(), RequireExistingCi(Reason::Receipts));
        host.live.ci = Ci::Unavailable;
        assert_eq!(host.decide(), Blocked(Reason::NoCi));
    }

    #[test]
    fn every_receipt_must_match_the_exact_authenticated_run_once() {
        static CHANGED: std::sync::LazyLock<BTreeMap<String, String>> =
            std::sync::LazyLock::new(|| BTreeMap::from([("lint".into(), OTHER.into())]));
        let mut host = fixture(TARGET);
        let receipt = host.receipts.as_ref().unwrap()[0];
        let run = receipt.run;
        for bad in [
            Receipt {
                project: "other",
                ..receipt
            },
            Receipt {
                trust_domain: "foreign",
                ..receipt
            },
            Receipt {
                plan_binding: OTHER,
                ..receipt
            },
            Receipt {
                head_generation: 6,
                ..receipt
            },
            Receipt {
                executor_principal: WORKER.principal,
                ..receipt
            },
            Receipt {
                executor_principal: "",
                ..receipt
            },
            Receipt {
                exit_code: 1,
                ..receipt
            },
            Receipt {
                valid_until_ms: 100,
                ..receipt
            },
            Receipt {
                completed_ms: 101,
                ..receipt
            },
            Receipt {
                checked_ms: 101,
                ..receipt
            },
            Receipt {
                run: Attestation {
                    run_id: "retry",
                    ..run
                },
                ..receipt
            },
            Receipt {
                run: Attestation {
                    result_binding: RESULT,
                    ..run
                },
                ..receipt
            },
            Receipt {
                run: Attestation {
                    executor: "different",
                    ..run
                },
                ..receipt
            },
            Receipt {
                run: Attestation {
                    dependencies: &CHANGED,
                    ..run
                },
                ..receipt
            },
            host.receipts.as_ref().unwrap()[1],
        ] {
            host.receipts.as_mut().unwrap()[0] = bad;
            assert_eq!(host.decide(), RequireExistingCi(Reason::Receipts));
        }
        // Even matching receipts may not recycle a run ID across checks.
        host.runs[1].run_id = "1";
        host.receipts.as_mut().unwrap()[0] = Receipt {
            run: host.runs[1],
            ..receipt
        };
        assert_eq!(host.decide(), RequireExistingCi(Reason::Receipts));
        host.runs[1] = host.runs[0];
        assert_eq!(host.decide(), RequireExistingCi(Reason::Evidence));
    }

    #[test]
    fn weakening_the_selected_plan_or_review_policy_has_no_authority() {
        let mut host = fixture(TARGET);
        let protected = host.policy;
        for policy in [
            Policy {
                revision: OTHER,
                ..protected
            },
            Policy {
                plan_binding: OTHER,
                ..protected
            },
            Policy {
                required: &[],
                ..protected
            },
            Policy {
                required: &["lint", "lint"],
                ..protected
            },
            Policy {
                minimum_reviews: 0,
                ..protected
            },
            Policy {
                minimum_reviews: MAX_REVIEWS + 1,
                ..protected
            },
        ] {
            host.policy = policy;
            assert_eq!(host.decide(), Blocked(Reason::Policy));
        }
        host.policy = protected;
        host.policy.minimum_reviews = 2;
        assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
        host.passes.push(host.passes[0]);
        assert_eq!(host.decide(), RequireExistingCi(Reason::Review));
        host.passes[1].reviewer = Actor {
            principal: "third",
            account: "account3",
            thread: "reader2",
            session: "s3",
            ..REVIEWER
        };
        assert_eq!(host.decide(), ShadowReady);
        // The candidate drops one required check from both apparently green inputs.
        host.runs.pop();
        host.receipts.as_mut().unwrap().remove(0);
        assert_eq!(host.decide(), RequireExistingCi(Reason::Receipts));
    }

    #[test]
    fn revocation_and_lease_boundaries_cannot_reuse_an_old_prediction() {
        let mut host = fixture(TARGET);
        let mut journal = Journal::initialized();
        assert_eq!(evaluate(&host, &mut journal, None), ShadowReady);
        let original = host.approval.take().unwrap();
        assert_eq!(
            evaluate(&host, &mut journal, None),
            RequireExistingCi(Reason::Approval)
        );
        for (issued_ms, valid_until_ms) in [(79, 120), (101, 120), (90, 100)] {
            let record = Record {
                issued_ms,
                valid_until_ms,
                ..original.record
            };
            host.approval = Some(Approval { record, ..original });
            assert_eq!(
                evaluate(&host, &mut journal, None),
                RequireExistingCi(Reason::Approval)
            );
            host.approval = Some(original);
            host.passes[0].record = record;
            assert_eq!(
                evaluate(&host, &mut journal, None),
                RequireExistingCi(Reason::Review)
            );
            host.passes[0].record = original.record;
        }
        host.reviews = Some(Reviews::Unknown);
        assert_eq!(
            evaluate(&host, &mut journal, None),
            RequireExistingCi(Reason::Review)
        );
    }

    #[test]
    fn late_failure_survives_reopen_ref_and_policy_changes_without_crossing_scope() {
        let next = Target {
            source_revision: OLD,
            head_generation: 8,
            policy_revision: OTHER,
            ..TARGET
        };
        let mut journal = Journal::initialized();
        assert_eq!(evaluate(&fixture(TARGET), &mut journal, None), ShadowReady);
        let mut host = fixture(next);
        host.live.ci = Ci::Failed(ConfirmedFailure(TARGET));
        host.approval = None;
        assert_eq!(
            evaluate(&host, &mut journal, None),
            Blocked(Reason::UnknownTarget)
        );
        let mut reopened = journal.reopen();
        assert_eq!(
            evaluate(&fixture(next), &mut reopened, None),
            RequireExistingCi(Reason::Disabled)
        );
        assert_eq!(
            record_failure(&mut reopened, ConfirmedFailure(TARGET)).unwrap(),
            History::Disabled
        );
        for target in [TARGET, next] {
            assert_eq!(
                evaluate(&fixture(target), &mut reopened, None),
                RequireExistingCi(Reason::Disabled)
            );
        }
        for scope in [
            Scope {
                project: "two",
                ..TARGET.scope
            },
            Scope {
                trust_domain: "other",
                ..TARGET.scope
            },
            Scope {
                repository: "studio/other",
                ..TARGET.scope
            },
        ] {
            reopened.enroll(scope);
            assert_eq!(
                evaluate(&fixture(Target { scope, ..TARGET }), &mut reopened, None),
                ShadowReady
            );
        }
    }

    #[test]
    fn no_false_green_for_an_unpredicted_target_or_an_advisory_conflict() {
        let mut journal = Journal::initialized();
        let old = Target {
            base_revision: OLD,
            ..TARGET
        };
        assert_eq!(evaluate(&fixture(TARGET), &mut journal, None), ShadowReady);
        let fail = ConfirmedFailure(old);
        assert_eq!(record_failure(&mut journal, fail).unwrap(), History::Failed);
        assert_eq!(
            evaluate(&fixture(old), &mut journal, None),
            Blocked(Reason::Failed)
        );
        let advisory = Proposal {
            passed: false,
            ..PROPOSAL
        };
        assert_eq!(
            evaluate(&fixture(TARGET), &mut journal, Some(advisory)),
            RequireExistingCi(Reason::Proposal)
        );
        assert_eq!(evaluate(&fixture(TARGET), &mut journal, None), ShadowReady);
        assert!(!journal.primary().disabled);
    }

    #[test]
    fn rollback_preserves_ci_and_cannot_clear_a_contradiction() {
        let mut host = fixture(TARGET);
        let mut journal = Journal::initialized();
        host.live.shadow_enabled = false;
        assert_eq!(
            evaluate(&host, &mut journal, None),
            RequireExistingCi(Reason::Rollback)
        );
        assert!(journal.primary().rows.is_empty());
        host.live.ci = Ci::Unavailable;
        assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::NoCi));
        assert_eq!(evaluate(&fixture(TARGET), &mut journal, None), ShadowReady);
        host.evidence = Some(Evidence::Failed(ConfirmedFailure(TARGET)));
        assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::Failed));
        assert_eq!(
            evaluate(&fixture(TARGET), &mut journal, None),
            RequireExistingCi(Reason::Disabled)
        );
    }

    #[test]
    fn first_use_requires_explicit_scope_initialization() {
        let host = fixture(TARGET);
        let mut journal = Journal::default();
        assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::Storage));
        assert!(journal.disk.registry.is_empty() && journal.disk.pages.is_empty());
        journal.enroll(TARGET.scope);
        for (epoch, revision) in [(0, 1), (17, 0), (17, u64::MAX)] {
            let mut invalid = journal.reopen();
            let key = namespace(TARGET.scope);
            let mut page = invalid.primary().clone();
            page.checkpoint.epoch = epoch;
            page.checkpoint.revision = revision;
            invalid.disk.registry.insert(key.clone(), page.clone());
            invalid.disk.pages.insert(key, page);
            assert_eq!(evaluate(&host, &mut invalid, None), Blocked(Reason::Storage));
        }
        assert_eq!(evaluate(&host, &mut journal, None), ShadowReady);
        assert_eq!(journal.primary().checkpoint.revision, 2);
        let mut restart = journal.reopen();
        restart.disk.registry.clear();
        assert_eq!(evaluate(&host, &mut restart, None), Blocked(Reason::Storage));
    }

    #[test]
    fn restart_rejects_missing_reset_and_rolled_back_history() {
        let host = fixture(TARGET);
        let key = namespace(TARGET.scope);
        let mut journal = Journal::initialized();
        let empty = journal.primary().clone();
        assert_eq!(evaluate(&host, &mut journal, None), ShadowReady);
        let predicted = journal.primary().clone();
        assert_eq!(
            record_failure(&mut journal, ConfirmedFailure(TARGET)).unwrap(),
            History::Disabled
        );
        // Preserve the independent registry while losing or reverting the journal.
        let mut restart = journal.reopen();
        restart.disk.pages.clear();
        assert_eq!(evaluate(&host, &mut restart, None), Blocked(Reason::Storage));
        let mut reset = journal.primary().clone();
        reset.checkpoint.epoch += 1;
        let mut stale = journal.primary().clone();
        stale.checkpoint.revision -= 1;
        let mut lost_latch = journal.primary().clone();
        lost_latch.disabled = false;
        let mut lost_rows = journal.primary().clone();
        lost_rows.rows.clear();
        for page in [empty, predicted, reset, stale, lost_latch, lost_rows] {
            restart.disk.pages.insert(key.clone(), page);
            assert_eq!(evaluate(&host, &mut restart, None), Blocked(Reason::Storage));
        }
        restart.disk.pages.insert(key, journal.primary().clone());
        assert_eq!(
            evaluate(&host, &mut restart, None),
            RequireExistingCi(Reason::Disabled)
        );
    }

    #[test]
    fn uncertain_failure_write_quarantines_only_the_original_scope() {
        let next = Target {
            head_generation: 8,
            integration_candidate: OLD,
            ..TARGET
        };
        let other = Scope {
            project: "two",
            ..TARGET.scope
        };
        let mut journal = Journal::initialized();
        journal.enroll(other);
        assert_eq!(evaluate(&fixture(TARGET), &mut journal, None), ShadowReady);
        journal.fault = Some(Fault::LostAck);
        let failure = ConfirmedFailure(TARGET);
        assert!(record_failure(&mut journal, failure).is_err());
        let mut restart = journal.reopen();
        for target in [TARGET, next] {
            assert_eq!(
                evaluate(&fixture(target), &mut restart, None),
                Blocked(Reason::Storage)
            );
        }
        assert_eq!(
            evaluate(&fixture(Target { scope: other, ..TARGET }), &mut restart, None),
            ShadowReady
        );
        restart.reconcile(TARGET.scope);
        assert_eq!(
            evaluate(&fixture(next), &mut restart, None),
            Blocked(Reason::Storage)
        );
        assert_eq!(record_failure(&mut restart, failure).unwrap(), History::Disabled);
        assert_eq!(
            evaluate(&fixture(next), &mut restart.reopen(), None),
            RequireExistingCi(Reason::Disabled)
        );
    }

    #[test]
    fn prediction_recovery_requires_matching_durable_acknowledgement() {
        let host = fixture(TARGET);
        for fault in [Fault::LostAck, Fault::StaleAck] {
            let mut journal = Journal::initialized();
            journal.fault = Some(fault);
            assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::Storage));
            let mut restart = journal.reopen();
            assert_eq!(evaluate(&host, &mut restart, None), Blocked(Reason::Storage));
            restart.reconcile(TARGET.scope);
            assert_eq!(evaluate(&host, &mut restart, None), ShadowReady);
            assert_eq!(restart.primary().rows.len(), 1);
            // An unchanged prediction must not accept an earlier acknowledgement.
            restart.fault = Some(fault);
            assert_eq!(evaluate(&host, &mut restart, None), Blocked(Reason::Storage));
        }
    }

    #[test]
    fn cross_scope_checkpoint_replay_cannot_initialize_or_predict() {
        let other = Scope {
            trust_domain: "foreign",
            ..TARGET.scope
        };
        let mut journal = Journal::initialized();
        journal.enroll(other);
        let key = namespace(other);
        let host = fixture(Target { scope: other, ..TARGET });
        // Epoch and revision match. Transplant first the page, then both proofs.
        let foreign = journal.primary().clone();
        journal.disk.pages.insert(key.clone(), foreign.clone());
        assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::Storage));
        journal.disk.registry.insert(key, foreign);
        assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::Storage));
        assert_eq!(evaluate(&fixture(TARGET), &mut journal, None), ShadowReady);
    }

    #[test]
    fn confirmed_failure_survives_loss_of_live_tracking() {
        let mut host = fixture(TARGET);
        let mut journal = Journal::initialized();
        assert_eq!(evaluate(&host, &mut journal, None), ShadowReady);
        host.tracked = false;
        host.evidence = Some(Evidence::Failed(ConfirmedFailure(TARGET)));
        assert_eq!(
            evaluate(&host, &mut journal, None),
            Blocked(Reason::UnknownTarget)
        );
        assert_eq!(
            evaluate(&fixture(TARGET), &mut journal.reopen(), None),
            RequireExistingCi(Reason::Disabled)
        );
    }

    #[test]
    fn unavailable_storage_blocks_predictions_and_requires_failure_redelivery() {
        let mut host = fixture(TARGET);
        let mut journal = Journal {
            unavailable: true,
            ..Journal::initialized()
        };
        assert_eq!(
            evaluate(&host, &mut journal, None),
            Blocked(Reason::Storage)
        );
        journal.unavailable = false;
        assert_eq!(evaluate(&host, &mut journal, None), ShadowReady);
        host.reviews = Some(Reviews::OutstandingFailure(ConfirmedFailure(TARGET)));
        host.evidence = Some(Evidence::RequiresVerification);
        journal.unavailable = true;
        assert_eq!(
            evaluate(&host, &mut journal, None),
            Blocked(Reason::Storage)
        );
        let mut journal = journal.reopen();
        assert_eq!(
            evaluate(&fixture(TARGET), &mut journal, None),
            Blocked(Reason::Storage)
        );
        assert_eq!(evaluate(&host, &mut journal, None), Blocked(Reason::Failed));
        assert_eq!(
            evaluate(&fixture(TARGET), &mut journal, None),
            RequireExistingCi(Reason::Disabled)
        );
    }

    #[test]
    fn repeated_observations_keep_one_prediction_and_never_reopen_after_failure() {
        let host = fixture(TARGET);
        let mut journal = Journal::initialized();
        for expected in [ShadowReady, RequireExistingCi(Reason::Disabled)] {
            let mut samples = [0u128; 256];
            for ns in &mut samples {
                let start = std::time::Instant::now();
                let decision = evaluate(&host, &mut journal, Some(PROPOSAL));
                *ns = start.elapsed().as_nanos();
                assert_eq!(decision, expected);
            }
            samples.sort_unstable();
            eprintln!(
                "256 simulated two-check {expected:?} decisions, median {} ns, p95 {} ns",
                (samples[127] + samples[128]) / 2,
                samples[243]
            );
            assert_eq!(journal.primary().rows.len(), 1);
            assert_eq!(
                record_failure(&mut journal, ConfirmedFailure(TARGET)).unwrap(),
                History::Disabled
            );
        }
    }
}
