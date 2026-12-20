// T225 1ef457e5. One explicitly enrolled synthetic scope and one exact target.
// Registry, journal and acknowledgement are independent fixture inputs.
use gate::{Change, Checkpoint, History, Unavailable};

fn checkpoint(value: &Value) -> Checkpoint<'_> {
    Checkpoint {
        scope: gate::Scope {
            project: value["project"].as_str().unwrap(),
            trust_domain: value["trust_domain"].as_str().unwrap(),
            repository: value["repository"].as_str().unwrap(),
        },
        epoch: value["epoch"].as_u64().unwrap(),
        revision: value["revision"].as_u64().unwrap(),
    }
}

struct Journal<'a> {
    target: gate::Target<'a>,
    registry: Option<Checkpoint<'a>>,
    journal: Option<Checkpoint<'a>>,
    ack: Option<Checkpoint<'a>>,
    sealed: History,
    row: History,
    pending_failure: bool,
    uncertain: bool,
    writes: usize,
}

impl<'a> Journal<'a> {
    fn enrolled(target: gate::Target<'a>, records: &'a Value) -> Self {
        Self {
            target,
            registry: Some(checkpoint(&records["host"])),
            journal: Some(checkpoint(&records["journal"])),
            ack: Some(checkpoint(&records["ack"])),
            sealed: History::Unseen,
            row: History::Unseen,
            pending_failure: false,
            uncertain: false,
            writes: 0,
        }
    }

    // Model an already acknowledged row without retaining the previous receipt,
    // approval, decision or any other input to a new evaluation.
    fn prior_prediction(&mut self) {
        self.registry.as_mut().unwrap().revision += 1;
        self.journal.as_mut().unwrap().revision += 1;
        self.sealed = History::Predicted;
        self.row = History::Predicted;
    }
}

impl gate::Storage for Journal<'_> {
    fn update<'a>(
        &'a mut self,
        target: &gate::Target<'a>,
        change: Change,
        transition: impl FnOnce(gate::Snapshot<'a>) -> Result<History, Unavailable>,
    ) -> Result<Checkpoint<'a>, Unavailable> {
        if self.target != *target {
            return Err(Unavailable);
        }
        if change == Change::ConfirmFailure {
            self.pending_failure = true;
        } else if self.pending_failure {
            return Err(Unavailable);
        }
        if self.uncertain || self.sealed != self.row {
            return Err(Unavailable);
        }

        // Missing history cannot enroll the scope. T225 validates the two proofs
        // and the checked increment before the mock transaction can commit.
        let host = self.registry.ok_or(Unavailable)?;
        let journal = self.journal.ok_or(Unavailable)?;
        let state = transition(gate::Snapshot { host, journal, history: self.row })?;
        let next = Checkpoint {
            revision: host.revision.checked_add(1).ok_or(Unavailable)?,
            ..host
        };
        self.registry = Some(next);
        self.journal = Some(Checkpoint { revision: next.revision, ..journal });
        self.sealed = state;
        self.row = state;
        self.writes += 1;

        // Simulate a write that can commit before its acknowledgement is lost.
        // Return a deliberately bad response in fault cases to test T225's check.
        let ack = self.ack.take();
        self.uncertain = ack != Some(next);
        if !self.uncertain {
            self.pending_failure = false;
        }
        ack.ok_or(Unavailable)
    }
}

fn records() -> Value {
    serde_json::from_str(include_str!("checkpoint.json")).unwrap()
}

// No projection of an initial aggregate, expired receipt, altered artifact
// or wrong approval may consult an old prediction to manufacture readiness.
fn observe(host: Snapshot<'_>, expected: Decision) {
    assert!(!matches!(host.evidence, gate::Evidence::Ready(..)));
    let data = records();
    let mut store = Journal::enrolled(host.live.target, &data);
    store.prior_prediction();
    assert_eq!(gate::evaluate(&host, &mut store, None), expected);
    assert_eq!(store.writes, 0);
}

// Each call creates a new T217 pilot, enters a single-use handoff and obtains
// the current T202 decision. No snapshot escapes that synchronous callback.
fn fresh(check: impl FnOnce(&Snapshot<'_>, &mut Journal<'_>)) {
    with_observation(Case::Match, |host| {
        let data = records();
        let mut store = Journal::enrolled(host.live.target, &data);
        check(&host, &mut store);
    });
}

#[test]
fn matching_checkpoints_require_next_ack() {
    for repeat in [false, true] {
        fresh(|host, store| {
            if repeat {
                store.prior_prediction();
                store.ack.as_mut().unwrap().revision += 1;
            }
            let ack = store.ack;
            assert_eq!(gate::evaluate(host, store, None), Decision::ShadowReady);
            assert!(store.registry == ack && store.journal == ack);
            assert_eq!(store.writes, 1);
            assert_eq!(store.row, History::Predicted);
            assert!(!store.uncertain);
        });
    }
}

#[test]
fn missing_or_divergent_history_blocks() {
    for fault in 0..9 {
        fresh(|host, store| {
            match fault {
                0 => store.registry = None,
                1 => store.journal = None,
                2 => store.journal.as_mut().unwrap().scope.repository = "other/project",
                3 => store.journal.as_mut().unwrap().epoch += 1,
                4 => store.registry.as_mut().unwrap().revision += 1,
                5 => store.sealed = History::Disabled,
                6 => store.pending_failure = true,
                7 => store.uncertain = true,
                _ => {
                    store.registry.as_mut().unwrap().scope.project = "foreign";
                    store.journal.as_mut().unwrap().scope.project = "foreign";
                }
            }
            assert_eq!(gate::evaluate(host, store, None), Decision::Blocked(Reason::Storage));
            assert_eq!(store.writes, 0);
        });
    }
}

#[test]
fn lost_or_stale_ack_cannot_predict() {
    for fault in 0..5 {
        fresh(|host, store| {
            match fault {
                0 => store.ack = None,
                1 => store.prior_prediction(), // The prior ack must not cover a repeat.
                2 => store.ack.as_mut().unwrap().revision += 1,
                3 => store.ack.as_mut().unwrap().epoch += 1,
                _ => store.ack.as_mut().unwrap().scope.trust_domain = "foreign",
            }
            assert_eq!(gate::evaluate(host, store, None), Decision::Blocked(Reason::Storage));
            assert_eq!(store.writes, 1);
            assert!(store.uncertain);
        });
    }
}

#[test]
fn previous_prediction_cannot_replace_fresh_evidence() {
    for case in [Case::Artifact, Case::Expiry, Case::Approval] {
        with_observation(case, |_| panic!("invalidated evidence reached prediction"));
    }
}
