//! Shadow-only T216 -> T225 adapter. Compile as a sibling of the unmodified
//! cloud_review.rs at c0110adb78f91c03802d4dcd7e27e3bae02203df and
//! eligibility.rs at 1ef457e53618244563b11cb239f9a64f2848966b.
//!
//! Hold the coordinator's registry lock throughout evaluate, after all external
//! waits. Use the exclusive ReviewHost for this worker and the independent T225
//! Storage for its scope. Never recreate a lost journal. Reconcile uncertain
//! writes, redeliver Stops and retire changed heads before admitting work.
//! On rollback, stop forwarding proposals and retain both journals. Continue
//! delivery of authenticated failures to T225. The host must revoke on loss of
//! tracking even when the current scope is unavailable to this bridge.

use super::{cloud_review as review, eligibility as gate};
use gate::{Decision, Reason};

/// Protected, synchronous host reads. Neither source may be derived from the
/// callback, the requested handoff, worker text or a previous shadow decision.
pub trait Registry: gate::Host {
    /// Latest unrevoked registration, including its original nonce. Verify T216
    /// journal continuity independently. Missing history, an uncertain write,
    /// Stop or supersession (even a failed replacement) must return None.
    fn registered(&self) -> Option<&review::Handoff>;

    /// Rebuild both runs, effective review policy, refs, plan and complete
    /// verified artifact manifest from live state. Require the actual branch
    /// reservation and independent, currently eligible read-only reviewer.
    fn assignment(&self) -> Option<&review::Assignment>;
}

// Compare a projection of the registered target, never relabel an old review
// with a freshly observed head or plan. UUIDs use Council's canonical text.
fn matches_current(
    a: &review::Assignment,
    current: gate::Current<'_>,
    policy: gate::Policy<'_>,
) -> bool {
    let project = a.worker.project_id.to_string();
    let worker = a.worker.thread_id.to_string();
    let target = gate::Target {
        scope: gate::Scope {
            project: &project,
            trust_domain: &a.trust_domain,
            repository: &a.repository,
        },
        branch: &a.branch,
        base_branch: &a.base_branch,
        source_revision: &a.source_revision,
        base_revision: &a.base_revision,
        integration_candidate: &a.integration_candidate,
        policy_revision: &a.policy_revision,
        head_generation: a.head_generation,
        plan_binding: &a.plan_binding,
    };
    let actor = gate::Actor {
        principal: &a.worker.principal,
        account: &a.worker.account_id,
        thread: &worker,
        session: &a.worker.session_id,
        generation: a.worker.generation,
        provider: match a.worker.provider {
            review::Provider::Claude => gate::Provider::Claude,
            review::Provider::Codex => gate::Provider::Codex,
        },
    };
    target == current.target
        && actor == current.worker
        && a.reviewer.project_id == a.worker.project_id
        && a.review_of == a.worker.thread_id
        && a.reviewer_profile == "read_only"
        && policy.revision == target.policy_revision
        && policy.plan_binding == target.plan_binding
        && policy.cross_provider == a.require_cross_provider
        && (!policy.cross_provider || a.worker.provider != a.reviewer.provider)
}

fn live<'a>(
    host: &'a impl Registry,
    requested: &review::Handoff,
    current: Option<gate::Current<'_>>,
    policy: Option<gate::Policy<'_>>,
) -> Option<&'a review::Assignment> {
    let assignment = host.assignment()?;
    (host.registered()? == requested
        && assignment == &requested.assignment
        && matches_current(assignment, current?, policy?))
    .then_some(assignment)
}

/// Pin the readings used for projection through the T225 evaluation. The host
/// remains the only source of formal reviews, evidence and separate approval.
struct View<'a, H> {
    host: &'a H,
    current: Option<gate::Current<'a>>,
    policy: Option<gate::Policy<'a>>,
}

impl<H: Registry> gate::Host for View<'_, H> {
    fn current(&self) -> Option<gate::Current<'_>> {
        self.current
    }

    fn policy(&self) -> Option<gate::Policy<'_>> {
        self.policy
    }

    fn evidence(&self) -> gate::Evidence<'_> {
        self.host.evidence()
    }

    fn receipts(&self) -> Option<&[gate::Receipt<'_>]> {
        self.host.receipts()
    }

    fn reviews(&self) -> gate::Reviews<'_> {
        self.host.reviews()
    }

    fn approval(&self) -> Option<gate::Approval<'_>> {
        self.host.approval()
    }
}

// Private because Advisory has public fields. The only production caller
// supplying one runs inside T216's post-commit, one-use callback.
fn decide(
    host: &impl Registry,
    store: &mut impl gate::Storage,
    requested: &review::Handoff,
    delivery: Result<review::Advisory<'_>, review::Reject>,
) -> Decision {
    let mut view = View {
        host,
        current: host.current(),
        policy: host.policy(),
    };
    if let (Ok(advisory), Some(current)) = (&delivery, view.current) {
        if live(host, requested, view.current, view.policy) == Some(advisory.target)
            && advisory.id == current.worker.thread
            && advisory.expected_sha == current.target.source_revision
        {
            let proposal = gate::Proposal {
                target: current.target,
                id: advisory.id,
                expected_sha: advisory.expected_sha,
                passed: advisory.passed,
            };
            return gate::evaluate(&view, store, Some(proposal));
        }
    }

    // T225 can predict without any proposal. Suppress predictions on rejection
    // while still delivering every independently authenticated failure, even
    // one for an older target. Never convert an advisory failure into one.
    if let Some(current) = &mut view.current {
        current.shadow_enabled = false;
    }
    match gate::evaluate(&view, store, None) {
        Decision::Blocked(reason) => Decision::Blocked(reason),
        _ if matches!(delivery, Err(review::Reject::Storage)) => Decision::Blocked(Reason::Storage),
        _ => Decision::RequireExistingCi(Reason::Proposal),
    }
}

/// Evaluate a specific registered handoff, never a raw verdict. On a mismatch
/// T216 checks the nonce before acting on None, so a late delivery cannot
/// invalidate the next registration. Recheck after the consume transaction.
pub fn evaluate(
    host: &impl Registry,
    store: &mut impl gate::Storage,
    journal: Option<&mut review::ReviewHost<'_>>,
    requested: &review::Handoff,
) -> Decision {
    let Some(journal) = journal else {
        return decide(host, store, requested, Err(review::Reject::Storage));
    };
    let Some(current) = host.current() else {
        return decide(host, store, requested, Err(review::Reject::InvalidTarget));
    };
    let a = &requested.assignment;
    if current.target.scope.project != a.worker.project_id.to_string()
        || current.target.scope.trust_domain != a.trust_domain
        || current.target.scope.repository != a.repository
        || current.worker.thread != a.worker.thread_id.to_string()
    {
        // Never consume or retire a different worker's journal entry.
        return decide(host, store, requested, Err(review::Reject::WrongHandoff));
    }
    let assignment = live(host, requested, Some(current), host.policy());
    let mut decision = None;
    let result = journal.with_eligibility(assignment, requested, |advisory| {
        decision = Some(decide(host, store, requested, Ok(advisory)));
    });
    match (result, decision) {
        (Ok(()), Some(decision)) => decision,
        (Err(reason), _) => decide(host, store, requested, Err(reason)),
        (Ok(()), None) => Decision::Blocked(Reason::Storage),
    }
}
