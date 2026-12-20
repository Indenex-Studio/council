// Each observation has its own in-memory cell. No durable storage is implied.
struct Cell<'a>(gate::Target<'a>, gate::History);

impl gate::Storage for Cell<'_> {
    fn update(
        &mut self,
        target: &gate::Target<'_>,
        transition: impl FnOnce(gate::History) -> gate::History,
    ) -> Result<gate::History, gate::Unavailable> {
        assert!(self.0 == *target);
        self.1 = transition(self.1);
        Ok(self.1)
    }
}

fn observe(host: Snapshot<'_>, expected: Decision) {
    let mut cell = Cell(host.live.target, gate::History::Empty);
    assert_eq!(gate::evaluate(&host, &mut cell, None), expected);
    assert_eq!(cell.1, if expected == Decision::ShadowReady {
        gate::History::Predicted
    } else {
        gate::History::Empty
    });
}

fn exercise(case: Case) {
    with_observation(case, |host| {
        observe(host, Decision::ShadowReady);
        controls(host);
    });
}

fn controls(host: Snapshot<'_>) {
    // Change just one independently supplied field in each fresh observation.
    let mut other = host;
    other.live.target.scope.repository = "other/project";
    observe(other, Decision::RequireExistingCi(Reason::Evidence));
    other = host;
    other.policy.revision = host.live.target.plan_binding;
    observe(other, Decision::Blocked(Reason::Policy));
    other = host;
    other.receipt.run.result_binding = host.live.target.policy_revision;
    observe(other, Decision::RequireExistingCi(Reason::Receipts));
    other = host;
    other.receipt.executor_principal = host.live.worker.principal;
    observe(other, Decision::RequireExistingCi(Reason::Receipts));
    other = host;
    other.receipt.valid_until_ms = host.live.now_ms;
    observe(other, Decision::RequireExistingCi(Reason::Receipts));
    other = host;
    other.receipt.checked_ms += 1;
    observe(other, Decision::RequireExistingCi(Reason::Receipts));
    other = host;
    other.approval = None;
    observe(other, Decision::RequireExistingCi(Reason::Approval));
}

#[test]
fn complete_mock_chain_and_target_controls() { exercise(Case::Match); }

#[test]
fn artifact_drift() { exercise(Case::Artifact); }

#[test]
fn exclusive_expiry() { exercise(Case::Expiry); }

#[test]
fn different_approval_aggregate() { exercise(Case::Approval); }
