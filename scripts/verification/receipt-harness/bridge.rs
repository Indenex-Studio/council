//! Offline T214 observation boundary. Only Candidate is untrusted wire input.
//! Embed beside the pinned modules inside the trusted host. No process, file,
//! provider, status, review or approval operations occur here.

use crate::{eligibility as gate, evidence as ev, execution};
use std::collections::{btree_map, BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) struct Candidate<'a> {
    /// Bare T214 plan and separate T199 results. Never reserialize these bytes.
    pub plan: &'a [u8],
    pub results: &'a [&'a [u8]],
}

/// Independently resolved latest grant and measurements, keyed by check ID.
/// Pending is a one-use T217 capability. There is no wire constructor.
pub(crate) struct Run<'a> {
    pub pending: execution::Pending<'a>,
    pub executor: &'a str,
    pub run_id: &'a str,
    pub principal: &'a str,
    pub expires_ms: u64,
    pub inputs: ev::Inputs<'a>,
    pub cost: Option<ev::Cost>,
}

/// Trusted host memory only, under the same registry lock as the journal.
/// Never reconstruct this type from candidate files or persisted observations.
pub(crate) struct Observations<'a> {
    pub plan: &'a [u8],
    pub current: gate::Current<'a>,
    pub policy: gate::Policy<'a>,
    pub reviews: gate::Reviews<'a>,
    pub approval: Option<gate::Approval<'a>>,
    /// Unique, authoritative grants from the registry. Never collapse a
    /// conflicting grant list into this map. Queue outstanding failures
    /// independently in the T225 store before accepting any predictions.
    pub runs: BTreeMap<&'a str, Run<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[must_use]
pub(crate) enum Verdict {
    ExistingCiRequired,
    Blocked,
    ShadowReady,
}

#[derive(Clone, Copy)]
struct View<'a> {
    current: Option<gate::Current<'a>>,
    policy: Option<gate::Policy<'a>>,
    receipts: &'a [gate::Receipt<'a>],
    evidence: gate::Evidence<'a>,
    reviews: gate::Reviews<'a>,
    approval: Option<gate::Approval<'a>>,
}

impl gate::Host for View<'_> {
    fn current(&self) -> Option<gate::Current<'_>> { self.current }
    fn policy(&self) -> Option<gate::Policy<'_>> { self.policy }
    fn receipts(&self) -> Option<&[gate::Receipt<'_>]> { Some(self.receipts) }
    fn evidence(&self) -> gate::Evidence<'_> { self.evidence }
    fn reviews(&self) -> gate::Reviews<'_> { self.reviews }
    fn approval(&self) -> Option<gate::Approval<'_>> { self.approval }
}

impl View<'_> {
    fn decide(self, journal: &mut impl gate::Storage) -> Verdict {
        match gate::evaluate(&self, journal, None) {
            gate::Decision::ShadowReady => Verdict::ShadowReady,
            gate::Decision::Blocked(_) => Verdict::Blocked,
            gate::Decision::RequireExistingCi(_) => Verdict::ExistingCiRequired,
        }
    }
}

fn at(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

#[derive(Clone, Copy)]
struct Delivered<'a> {
    original: &'a [u8],
    receipt: gate::Receipt<'a>,
    inputs: ev::Inputs<'a>,
    cost: Option<ev::Cost>,
}

// Nest the bounded set of T217 callbacks. No borrowed proof, receipt or
// attestation survives the call. A lost grant cannot hide another failure.
fn handoffs<'a>(
    remaining: &mut btree_map::IntoIter<&'a str, Run<'a>>,
    current: gate::Current<'_>,
    accepted: &[Delivered<'_>],
    finish: &mut impl FnMut(&[Delivered<'_>]) -> Verdict,
) -> Verdict {
    let Some((id, run)) = remaining.next() else {
        return finish(accepted);
    };
    // Revalidate the host original even if a worker omitted or altered it.
    // The entire submitted batch must also match before projecting Ready.
    let original = run.pending.result().to_vec();
    let result = run.pending.handoff(&original, |bytes, p| {
        let target = current.target;
        let scope = ev::Scope {
            project: target.scope.project, trust_domain: target.scope.trust_domain,
        };
        if (p.project, p.trust_domain) != (scope.project, scope.trust_domain)
            || p.head_generation != target.head_generation
            || p.plan_binding != target.plan_binding
            || (p.check_id, p.executor, p.run_id) != (id, run.executor, run.run_id)
            || run.principal.is_empty()
            || p.checked_ms > current.now_ms
            || p.result_binding != scope.binding(bytes)
            || ev::bridge_window(bytes, scope) != Some((at(p.completed_ms), at(run.expires_ms)))
        {
            return handoffs(remaining, current, accepted, finish);
        }

        let receipt = gate::Receipt {
            project: p.project, trust_domain: p.trust_domain,
            head_generation: p.head_generation, plan_binding: p.plan_binding,
            executor_principal: run.principal, exit_code: p.exit_code,
            completed_ms: p.completed_ms, checked_ms: p.checked_ms, valid_until_ms: run.expires_ms,
            run: gate::Attestation {
                check_id: p.check_id, executor: p.executor, run_id: p.run_id,
                result_binding: p.result_binding, dependencies: p.dependencies,
            },
        };
        let mut next = accepted.to_vec();
        next.push(Delivered { original: bytes, receipt, inputs: run.inputs, cost: run.cost });
        handoffs(remaining, current, &next, finish)
    });
    result.unwrap_or_else(|_| handoffs(remaining, current, accepted, finish))
}

fn matches_batch(candidate: &Candidate<'_>, plan: &[u8], originals: &[&[u8]]) -> bool {
    if candidate.plan != plan || candidate.results.len() != originals.len()
        || candidate.results.iter().any(|result| result.len() > 1 << 20)
    {
        return false;
    }
    // Compare multisets, preserving duplicates, order independence and whitespace.
    let mut proposed = candidate.results.to_vec();
    let mut actual = originals.to_vec();
    proposed.sort_unstable();
    actual.sort_unstable();
    proposed == actual
}

fn project<'a>(
    eval: &'a ev::Evaluation,
    target: gate::Target<'a>,
    runs: &'a [gate::Attestation<'a>],
    complete: bool,
) -> gate::Evidence<'a> {
    use gate::Evidence::*;
    let d = &eval.decision;
    if d["repository"] != target.scope.repository
        || d["source_revision"] != target.source_revision
        || d["base_revision"] != target.base_revision
        || d["integration_candidate"] != target.integration_candidate
        || d["policy_revision"] != target.policy_revision
    {
        return RequiresVerification;
    }
    match (d["status"].as_str(), eval.aggregate.as_deref()) {
        (Some("blocked"), _) => {
            // Only T202's explicit authenticated-failure diagnostics can
            // produce a failure event. Graph conflicts are not such events.
            let failed = d["reasons"].as_array().is_some_and(|reasons| {
                reasons.iter().any(|reason| matches!(reason.as_str(),
                    Some("Authenticated required check failed")
                    | Some("Authenticated required check failed in invalid batch")))
            });
            if failed { Failed(gate::ConfirmedFailure(target)) } else { Blocked }
        }
        (Some("ready"), Some(aggregate)) if complete && !runs.is_empty() => {
            let expected: BTreeSet<_> = runs.iter().map(|run| run.check_id).collect();
            let reused = d["reused"].as_array();
            if reused.is_some_and(|ids| ids.len() == runs.len()
                && ids.iter().filter_map(|v| v.as_str()).collect::<BTreeSet<_>>() == expected)
                && eval.components.keys().map(String::as_str).eq(expected.iter().copied())
            {
                Ready(gate::Binding { target, aggregate }, runs)
            } else {
                RequiresVerification
            }
        }
        _ => RequiresVerification,
    }
}

/// Single runtime entrypoint. Hold the host snapshot through T225's durable
/// acknowledgement. Never use even ShadowReady to skip a check or authorize work.
pub(crate) fn evaluate(
    candidate: Candidate<'_>,
    host: Option<Observations<'_>>,
    cache: &mut ev::BlobCache<impl ev::BlobStore>,
    journal: &mut impl gate::Storage,
) -> Verdict {
    let Some(Observations { plan, current, policy, reviews, approval, runs }) = host else {
        return Verdict::ExistingCiRequired;
    };
    let target = current.target;
    let scope = ev::Scope {
        project: target.scope.project, trust_domain: target.scope.trust_domain,
    };
    let fallback = View {
        current: Some(current), policy: Some(policy), reviews, approval,
        receipts: &[], evidence: gate::Evidence::RequiresVerification,
    };
    // T214 has ten recipes. These bounds apply to the trusted plan and
    // registry only. Never let a wire size or parse error suppress a failure.
    let count = runs.len();
    if count > 10 || plan.len() > 1 << 20 || scope.binding(plan) != target.plan_binding {
        return fallback.decide(journal);
    }
    handoffs(&mut runs.into_iter(), current, &[], &mut |batch| {
        let mut trust = ev::Trust {
            scope, current_plan: scope.plan_binding(plan).ok(), now: at(current.now_ms),
            head_generation: target.head_generation, inputs: BTreeMap::new(),
            runs: BTreeMap::new(), costs: BTreeMap::new(),
            approval: approval.map(|a| ev::Approval {
                aggregate: a.record.binding.aggregate.to_owned(),
                valid_until: at(a.record.valid_until_ms),
            }),
        };
        let mut originals = Vec::new();
        let mut receipts = Vec::new();
        let mut attestations = Vec::new();
        for delivery in batch {
            let run = delivery.receipt.run;
            trust.inputs.insert(run.check_id, delivery.inputs);
            if let Some(cost) = delivery.cost {
                trust.costs.insert(run.check_id, cost);
            }
            trust.runs.insert(run.check_id, ev::Attestation {
                executor: run.executor, run_id: run.run_id,
                result_binding: run.result_binding.to_owned(),
                dependencies: run.dependencies.clone(),
            });
            originals.push(delivery.original);
            receipts.push(delivery.receipt);
            attestations.push(run);
        }

        let Ok(result) = ev::evaluate(plan, &originals, &trust, cache) else {
            return fallback.decide(journal);
        };
        let complete = batch.len() == count && approval.is_some()
            && matches_batch(&candidate, plan, &originals);
        View {
            current: Some(current), policy: Some(policy), reviews, approval, receipts: &receipts,
            evidence: project(&result, target, &attestations, complete),
        }.decide(journal)
    })
}

/// Diagnostic-only path for the disconnected CLI. Submitted documents must
/// never populate the host snapshot or enter the authenticated handoff.
pub(crate) fn disconnected(
    candidate: Candidate<'_>,
    cache: &mut ev::BlobCache<impl ev::BlobStore>,
    journal: &mut impl gate::Storage,
) -> (Verdict, &'static str) {
    let trust = ev::Trust {
        scope: ev::Scope { project: "offline", trust_domain: "unverified" },
        now: UNIX_EPOCH, current_plan: None, head_generation: 0,
        inputs: BTreeMap::new(), runs: BTreeMap::new(), costs: BTreeMap::new(),
        approval: None,
    };
    let (evidence, diagnostic) = if candidate.plan.is_empty() {
        (gate::Evidence::RequiresVerification, "missing_plan")
    } else {
        match ev::evaluate(candidate.plan, candidate.results, &trust, cache) {
            Ok(e) if e.decision["status"] == "requires_verification"
                && e.aggregate.is_none() && e.components.is_empty() =>
                (gate::Evidence::RequiresVerification, "missing_evidence"),
            Ok(_) => (gate::Evidence::Blocked, "blocked"),
            Err(_) => (gate::Evidence::Blocked, "invalid_plan"),
        }
    };
    // An unauthenticated negative cannot become a durable ConfirmedFailure.
    let view = View {
        current: None, policy: None, receipts: &[], evidence,
        reviews: gate::Reviews::Unknown, approval: None,
    };
    (view.decide(journal), diagnostic)
}
