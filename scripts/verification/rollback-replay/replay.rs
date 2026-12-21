//! Replays one scope's life across real process restarts: a shadow-ready
//! prediction that authoritative CI later contradicts (a false accept), a
//! rollback, and attempts to reactivate on the same and on changed revisions.
//!
//! Every numbered step runs in a fresh child process (this test binary started
//! again), so nothing but the two SQLite files carries state between steps.
//! Decisions come from eligibility::evaluate over eligibility_store's
//! EligibilityStore. The host view is synthetic: it stands in for a host that
//! authenticated its inputs, which these tests do not establish.

use super::eligibility::{
    evaluate, record_failure, Actor, Approval, Attestation, Binding, Change, Checkpoint, Ci,
    ConfirmedFailure, Current, Evidence, FormalReview, Host, Policy, Provider, Receipt, Record,
    Reviews, Scope, Storage, Target,
};
use super::eligibility_store::{EligibilityStore, SCHEMA};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const STEP: &str = "ROLLBACK_REPLAY_STEP";
const DIR: &str = "ROLLBACK_REPLAY_DIR";
const SCRATCH: &str = "ROLLBACK_REPLAY_SCRATCH";
const MARK: &str = "replay> ";

const POLICY: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PLAN: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const AGG: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const RESULT: &str = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const OTHER: &str = "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

const SCOPE: Scope<'static> = Scope {
    project: "one",
    trust_domain: "local",
    repository: "studio/council",
};
/// A second enrolled project: the control that must stay unaffected.
const ELSEWHERE: Scope<'static> = Scope {
    project: "two",
    ..SCOPE
};
/// The revision that was predicted ready and then failed authoritative CI.
const ACCEPTED: Target<'static> = Target {
    scope: SCOPE,
    branch: "feature",
    base_branch: "main",
    source_revision: "1111111111111111111111111111111111111111",
    base_revision: "2222222222222222222222222222222222222222",
    integration_candidate: "3333333333333333333333333333333333333333",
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
static DEPS: BTreeMap<String, String> = BTreeMap::new();

fn target(name: &str) -> Target<'static> {
    match name {
        "accepted" => ACCEPTED,
        // A new commit on the same branch.
        "amended" => Target {
            source_revision: "5555555555555555555555555555555555555555",
            integration_candidate: "6666666666666666666666666666666666666666",
            head_generation: 8,
            ..ACCEPTED
        },
        // The same commit against a moved base.
        "rebased" => Target {
            base_revision: "7777777777777777777777777777777777777777",
            integration_candidate: "8888888888888888888888888888888888888888",
            head_generation: 9,
            ..ACCEPTED
        },
        // The same refs under a new protected policy and plan.
        "repoliced" => Target {
            policy_revision: OTHER,
            plan_binding: RESULT,
            head_generation: 10,
            ..ACCEPTED
        },
        // Another branch of the same repository.
        "sibling" => Target {
            branch: "other-feature",
            source_revision: "9999999999999999999999999999999999999999",
            integration_candidate: "abababababababababababababababababababab",
            head_generation: 11,
            ..ACCEPTED
        },
        "elsewhere" => Target {
            scope: ELSEWHERE,
            ..ACCEPTED
        },
        other => panic!("unknown target {other}"),
    }
}

/// Complete, mutually consistent evidence for one target, as the T225 fixture
/// builds it. Only `shadow` and `ci` vary between observations.
struct View {
    live: Current<'static>,
    policy: Policy<'static>,
    binding: Binding<'static>,
    runs: Vec<Attestation<'static>>,
    receipts: Vec<Receipt<'static>>,
    passes: Vec<FormalReview<'static>>,
    approval: Approval<'static>,
}

impl Host for View {
    fn current(&self) -> Option<Current<'_>> {
        Some(self.live)
    }
    fn policy(&self) -> Option<Policy<'_>> {
        Some(self.policy)
    }
    fn receipts(&self) -> Option<&[Receipt<'_>]> {
        Some(&self.receipts)
    }
    fn evidence(&self) -> Evidence<'_> {
        Evidence::Ready(self.binding, &self.runs)
    }
    fn reviews(&self) -> Reviews<'_> {
        Reviews::Passes(&self.passes)
    }
    fn approval(&self) -> Option<Approval<'_>> {
        Some(self.approval)
    }
}

fn view(target: Target<'static>, worker: Actor<'static>, shadow: bool, ci: Ci<'static>) -> View {
    let binding = Binding {
        target,
        aggregate: AGG,
    };
    let record = Record {
        binding,
        worker,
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
    View {
        live: Current {
            target,
            worker,
            now_ms: 100,
            ci,
            shadow_enabled: shadow,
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
        receipts,
        passes: vec![FormalReview {
            record,
            reviewer: REVIEWER,
        }],
        approval: Approval {
            record,
            principal: "owner",
        },
    }
}

fn paths(dir: &Path) -> (PathBuf, PathBuf) {
    (dir.join("registry.db"), dir.join("journal.db"))
}

fn scope_key(scope: Scope<'_>) -> String {
    json!([scope.project, scope.trust_domain, scope.repository]).to_string()
}

/// One operation inside a child process. The store is opened from the paths
/// alone each time; no handle, cache or decision is inherited.
fn perform(dir: &Path, op: &str) -> String {
    let (registry, journal) = paths(dir);
    let words: Vec<&str> = op.split_whitespace().collect();
    if words == ["provision"] {
        // What the trusted host does once: two new private files, the published
        // layout, and explicit first enrollment of each scope.
        fs::File::create_new(&registry).unwrap();
        fs::File::create_new(&journal).unwrap();
        let db = Connection::open(&registry).unwrap();
        db.execute("ATTACH DATABASE ?1 AS book", [journal.to_str().unwrap()])
            .unwrap();
        db.execute_batch(SCHEMA).unwrap();
        drop(db);
        let mut store = EligibilityStore::new(&registry, &journal).unwrap();
        for scope in [SCOPE, ELSEWHERE] {
            let first = Checkpoint {
                scope,
                epoch: 17,
                revision: 1,
            };
            store.enroll(first).unwrap();
        }
        return "provisioned".into();
    }
    let mut store = EligibilityStore::new(&registry, &journal).unwrap();
    match words[..] {
        // observe <shadow on|off> <target> <ci> [by-other-worker]
        ["observe", shadow, name, ci, ref rest @ ..] => {
            let ci = match ci.split_once(':') {
                None if ci == "ci-existing" => Ci::Existing,
                None if ci == "ci-unavailable" => Ci::Unavailable,
                Some(("ci-failed", failed)) => Ci::Failed(ConfirmedFailure(target(failed))),
                _ => panic!("unknown ci {ci}"),
            };
            let worker = match rest {
                [] => WORKER,
                ["by-other-worker"] => Actor {
                    principal: "author2",
                    account: "account3",
                    thread: "worker2",
                    session: "s3",
                    generation: 3,
                    provider: Provider::Codex,
                },
                _ => panic!("unknown worker in {op}"),
            };
            let shadow = match shadow {
                "on" => true,
                "off" => false,
                _ => panic!("unknown switch in {op}"),
            };
            let host = view(target(name), worker, shadow, ci);
            format!("{:?}", evaluate(&host, &mut store, None))
        }
        // The host redelivers an authenticated failure outside any evaluation.
        ["redeliver", name] => match record_failure(&mut store, ConfirmedFailure(target(name))) {
            Ok(history) => format!("{history:?}"),
            Err(_) => "Unavailable".into(),
        },
        // The process dies after the failure is durably queued and before the
        // transition commits. Nothing after the abort runs.
        ["die-confirming", name] => {
            let _ = store.update(&target(name), Change::ConfirmFailure, |_| {
                std::process::abort()
            });
            unreachable!("the store must call the transition")
        }
        _ => panic!("unknown operation {op}"),
    }
}

/// Entry point of every child process. Skipped in a normal run.
#[test]
#[ignore = "child process of the replay tests; needs ROLLBACK_REPLAY_STEP"]
fn child() {
    let (Ok(step), Ok(dir)) = (std::env::var(STEP), std::env::var(DIR)) else {
        println!("\nnot started by a replay test; nothing to do");
        return;
    };
    for op in step.split(';') {
        println!("\n{MARK}{}", perform(Path::new(&dir), op.trim()));
    }
    println!("\n{MARK}end");
}

/// What the two files hold for one scope, read directly and read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Disk {
    registry_revision: u64,
    journal_revision: u64,
    registry_disabled: bool,
    journal_disabled: bool,
    uncertain: bool,
    sealed: BTreeSet<(String, String)>,
    history: BTreeSet<(String, String)>,
    pending: usize,
}

impl Disk {
    fn states(&self) -> Vec<&str> {
        assert_eq!(
            self.sealed, self.history,
            "registry seal and journal differ"
        );
        self.sealed
            .iter()
            .map(|(_, state)| state.as_str())
            .collect()
    }
}

struct Replay {
    dir: PathBuf,
    /// Every evaluator decision so far for SCOPE, in order.
    transcript: Vec<String>,
}

impl Replay {
    fn start(name: &str) -> Self {
        let base = std::env::var_os(SCRATCH)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/dev/shm"));
        let dir = base.join(format!("rollback-replay-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let mut replay = Self {
            dir,
            transcript: Vec::new(),
        };
        assert_eq!(replay.process(&["provision"]), ["provisioned"]);
        replay
    }

    fn spawn(&self, ops: &[&str]) -> (std::process::ExitStatus, Vec<String>) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "replay::child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(STEP, ops.join(";"))
            .env(DIR, &self.dir)
            .output()
            .unwrap();
        let lines = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once(MARK).map(|(_, rest)| rest.to_owned()))
            .collect();
        (output.status, lines)
    }

    /// Run the operations in one new process that exits normally.
    fn process(&mut self, ops: &[&str]) -> Vec<String> {
        let (status, mut lines) = self.spawn(ops);
        assert!(status.success(), "{ops:?} exited with {status}: {lines:?}");
        assert_eq!(
            lines.pop().as_deref(),
            Some("end"),
            "{ops:?} did not finish"
        );
        assert_eq!(lines.len(), ops.len(), "{ops:?} produced {lines:?}");
        for (op, line) in ops.iter().zip(&lines) {
            if op.starts_with("observe ") && !op.contains(" elsewhere ") {
                self.transcript.push(line.clone());
            }
        }
        lines
    }

    /// Run one operation in a new process that must be killed by its own abort.
    fn crash(&self, op: &str) {
        let (status, lines) = self.spawn(&[op]);
        assert_eq!(status.signal(), Some(6), "{op} ended with {status}");
        assert!(
            lines.is_empty(),
            "{op} continued after the abort: {lines:?}"
        );
    }

    fn disk(&self, scope: Scope<'_>) -> Disk {
        let (registry, journal) = paths(&self.dir);
        let db = Connection::open_with_flags(
            &registry,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        let uri = format!("file:{}?mode=ro", journal.to_str().unwrap());
        db.execute("ATTACH DATABASE ?1 AS book", [uri]).unwrap();
        let key = scope_key(scope);
        let rows = |table: &str| -> BTreeSet<(String, String)> {
            let sql = format!("SELECT target, state FROM {table} WHERE scope=?1");
            let mut query = db.prepare(&sql).unwrap();
            let found = query
                .query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            found
        };
        let (registry_revision, registry_disabled, uncertain) = db
            .query_row(
                "SELECT revision, disabled, uncertain FROM main.registry WHERE scope=?1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let (journal_revision, journal_disabled) = db
            .query_row(
                "SELECT revision, disabled FROM book.journal WHERE scope=?1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        Disk {
            registry_revision,
            journal_revision,
            registry_disabled,
            journal_disabled,
            uncertain,
            sealed: rows("main.sealed"),
            history: rows("book.history"),
            pending: db
                .query_row(
                    "SELECT count(*) FROM main.pending WHERE scope=?1",
                    [&key],
                    |r| r.get(0),
                )
                .unwrap(),
        }
    }

    fn bytes(&self) -> (Vec<u8>, Vec<u8>) {
        let (registry, journal) = paths(&self.dir);
        (fs::read(registry).unwrap(), fs::read(journal).unwrap())
    }

    /// Leftover rollback journals would mean a process left a write half done.
    fn files(&self) -> BTreeSet<String> {
        fs::read_dir(&self.dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const SAME: &str = "observe on accepted ci-existing";
const CHANGED: [&str; 5] = [
    "observe on amended ci-existing",
    "observe on rebased ci-existing",
    "observe on repoliced ci-existing",
    "observe on sibling ci-existing",
    "observe on amended ci-existing by-other-worker",
];
const ROLLED_BACK: [&str; 2] = [
    "observe off accepted ci-existing",
    "observe off amended ci-existing",
];
const DISABLED: &str = "RequireExistingCi(Disabled)";
const ROLLBACK: &str = "RequireExistingCi(Rollback)";

/// The retained-CI property: once a failure is confirmed, no later decision
/// in that scope may be ShadowReady. Each one keeps or demands existing CI.
fn assert_ci_retained(decisions: &[String]) {
    for decision in decisions {
        assert!(
            decision.starts_with("RequireExistingCi(") || decision.starts_with("Blocked("),
            "existing CI was not retained: {decisions:?}"
        );
    }
}

#[test]
fn false_accept_stays_latched_through_rollback_restart_and_reactivation() {
    let mut replay = Replay::start("latched");
    let fresh = replay.disk(SCOPE);
    assert_eq!((fresh.registry_revision, fresh.pending), (1, 0));
    assert!(fresh.states().is_empty() && !fresh.registry_disabled);

    // 1. The false accept. A repeat observation in the same process and one
    // after a restart keep the single prediction.
    assert_eq!(
        replay.process(&[SAME, SAME]),
        ["ShadowReady", "ShadowReady"]
    );
    assert_eq!(replay.process(&[SAME]), ["ShadowReady"]);
    let predicted = replay.disk(SCOPE);
    assert_eq!(predicted.states(), ["predicted"]);
    assert!(!predicted.registry_disabled && !predicted.uncertain);

    // 2. Authoritative CI fails the accepted revision. A new process learns
    // of it only through the host view.
    let after = replay.transcript.len();
    assert_eq!(
        replay.process(&["observe on accepted ci-failed:accepted"]),
        ["Blocked(Failed)"]
    );
    let latched = replay.disk(SCOPE);
    assert!(latched.registry_disabled && latched.journal_disabled);
    assert_eq!((latched.pending, latched.uncertain), (0, false));
    // The contradicted prediction stays on record beside the latch.
    assert_eq!(latched.states(), ["predicted"]);
    assert!(latched.registry_revision > predicted.registry_revision);

    // 3. Rollback: shadow evaluation is switched off. Existing CI decides,
    // losing CI is still a block, and neither file is written.
    let before = replay.bytes();
    assert_eq!(replay.process(&ROLLED_BACK), [ROLLBACK, ROLLBACK]);
    assert_eq!(
        replay.process(&["observe off accepted ci-unavailable"]),
        ["Blocked(NoCi)"]
    );
    assert!(replay.bytes() == before, "rollback rewrote the journal");

    // 4. Reactivation on the same revision, in its own process.
    assert_eq!(replay.process(&[SAME]), [DISABLED]);

    // 5. Reactivation on changed revisions: a new commit, a moved base, a new
    // policy and plan, another branch, and another worker.
    assert_eq!(replay.process(&CHANGED), [DISABLED; 5]);

    // 6. Redelivering the same failure, alone or beside a newer target, and
    // toggling the switch again change nothing.
    assert_eq!(replay.process(&["redeliver accepted"]), ["Disabled"]);
    assert_eq!(
        replay.process(&[
            "observe on amended ci-failed:accepted",
            ROLLED_BACK[1],
            SAME
        ]),
        ["Blocked(UnknownTarget)", ROLLBACK, DISABLED]
    );
    assert_eq!(replay.process(&CHANGED), [DISABLED; 5]);
    assert_ci_retained(&replay.transcript[after..]);

    let end = replay.disk(SCOPE);
    assert!(end.registry_disabled && end.journal_disabled);
    assert_eq!((end.pending, end.uncertain), (0, false));
    assert_eq!(end.states(), ["predicted"]);
    assert_eq!(end.registry_revision, end.journal_revision);
    assert!(end.registry_revision > latched.registry_revision);

    // Control: the latch belongs to one scope. The same pins in another
    // enrolled project can still be predicted, so the blocks above are not an
    // artefact of a broken fixture or an unusable store.
    assert_eq!(
        replay.process(&["observe on elsewhere ci-existing"]),
        ["ShadowReady"]
    );
    assert_eq!(replay.disk(SCOPE), end);
    assert_eq!(
        replay.files(),
        BTreeSet::from(["journal.db".to_owned(), "registry.db".to_owned()])
    );
}

#[test]
fn failure_confirmed_while_rolled_back_survives_restart_and_blocks_reactivation() {
    let mut replay = Replay::start("late");
    assert_eq!(replay.process(&[SAME]), ["ShadowReady"]);

    // Rolled back first. The prediction is retained, not cleared.
    let before = replay.bytes();
    assert_eq!(replay.process(&ROLLED_BACK), [ROLLBACK, ROLLBACK]);
    assert!(replay.bytes() == before, "rollback rewrote the journal");

    // The contradiction arrives while shadow evaluation is off and the branch
    // has already moved on. It is recorded against the original target.
    let after = replay.transcript.len();
    assert_eq!(
        replay.process(&["observe off amended ci-failed:accepted"]),
        ["Blocked(UnknownTarget)"]
    );
    let latched = replay.disk(SCOPE);
    assert!(latched.registry_disabled && latched.journal_disabled);
    assert_eq!((latched.pending, latched.uncertain), (0, false));

    // Still rolled back after a restart: existing CI, no journal write.
    let before = replay.bytes();
    assert_eq!(replay.process(&ROLLED_BACK), [ROLLBACK, ROLLBACK]);
    assert!(replay.bytes() == before, "rollback rewrote the journal");

    // Switching back on cannot reactivate the same or any changed revision.
    assert_eq!(replay.process(&[SAME]), [DISABLED]);
    assert_eq!(replay.process(&CHANGED), [DISABLED; 5]);
    assert_ci_retained(&replay.transcript[after..]);
    assert_eq!(replay.disk(SCOPE).states(), ["predicted"]);
}

#[test]
fn failure_cut_short_by_a_crash_blocks_reactivation_until_redelivered() {
    let mut replay = Replay::start("crash");
    assert_eq!(replay.process(&[SAME]), ["ShadowReady"]);
    let predicted = replay.disk(SCOPE);

    // The process confirming the failure is killed mid-write. Only the queued
    // failure reached disk: no latch yet, and the revision did not move.
    replay.crash("die-confirming accepted");
    let queued = replay.disk(SCOPE);
    assert_eq!(queued.pending, 1);
    assert!(!queued.registry_disabled && !queued.journal_disabled && !queued.uncertain);
    assert_eq!(queued.registry_revision, predicted.registry_revision);
    assert_eq!(queued.states(), ["predicted"]);

    // After the restart the host has not redelivered yet. Neither the same
    // nor a changed revision may be predicted, before or after a rollback.
    let after = replay.transcript.len();
    let blocked = "Blocked(Storage)";
    assert_eq!(replay.process(&[SAME]), [blocked]);
    assert_eq!(replay.process(&CHANGED), [blocked; 5]);
    assert_eq!(replay.process(&ROLLED_BACK), [ROLLBACK, ROLLBACK]);
    assert_eq!(replay.process(&[SAME, CHANGED[0]]), [blocked, blocked]);
    assert_eq!(replay.disk(SCOPE), queued);

    // The other project is not held up by this scope's pending failure.
    assert_eq!(
        replay.process(&["observe on elsewhere ci-existing"]),
        ["ShadowReady"]
    );

    // Redelivery completes the interrupted transition and latches the scope.
    assert_eq!(replay.process(&["redeliver accepted"]), ["Disabled"]);
    let latched = replay.disk(SCOPE);
    assert!(latched.registry_disabled && latched.journal_disabled);
    assert_eq!((latched.pending, latched.uncertain), (0, false));
    assert_eq!(replay.process(&[SAME]), [DISABLED]);
    assert_eq!(replay.process(&CHANGED), [DISABLED; 5]);
    assert_ci_retained(&replay.transcript[after..]);
    assert_eq!(
        replay.files(),
        BTreeSet::from(["journal.db".to_owned(), "registry.db".to_owned()])
    );
}

#[test]
fn failure_without_a_prior_accept_blocks_only_its_own_revision_until_a_false_accept() {
    let mut replay = Replay::start("contrast");

    // Rolled back from the start. A revision nobody predicted fails CI.
    assert_eq!(replay.process(&ROLLED_BACK), [ROLLBACK, ROLLBACK]);
    assert_eq!(
        replay.process(&["observe off accepted ci-failed:accepted"]),
        ["Blocked(Failed)"]
    );
    let failed = replay.disk(SCOPE);
    assert_eq!(failed.states(), ["failed"]);
    assert!(!failed.registry_disabled && !failed.journal_disabled);

    // Switched on after a restart: the failed revision stays blocked, with or
    // without the failure in view. There was no false accept, so the scope is
    // not latched and a changed revision is judged on its own evidence.
    assert_eq!(
        replay.process(&[SAME, "observe on accepted ci-failed:accepted"]),
        ["Blocked(Failed)", "Blocked(Failed)"]
    );
    assert_eq!(replay.process(&[CHANGED[0]]), ["ShadowReady"]);

    // That prediction is then contradicted: now the whole scope latches, and
    // the earlier failed revision reports the latch too.
    let after = replay.transcript.len();
    assert_eq!(
        replay.process(&["observe on amended ci-failed:amended"]),
        ["Blocked(Failed)"]
    );
    assert_eq!(replay.process(&[SAME]), [DISABLED]);
    assert_eq!(replay.process(&CHANGED), [DISABLED; 5]);
    assert_ci_retained(&replay.transcript[after..]);
    let end = replay.disk(SCOPE);
    assert!(end.registry_disabled && end.journal_disabled);
    assert_eq!(end.states().len(), 2);
}

impl Replay {
    /// Queued failures, read from the registry alone (the journal may be gone).
    fn queued(&self) -> usize {
        let db = Connection::open_with_flags(paths(&self.dir).0, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
        db.query_row(
            "SELECT count(*) FROM pending WHERE scope=?1",
            [scope_key(SCOPE)],
            |r| r.get(0),
        )
        .unwrap()
    }
}

/// The journal is deliberately absent when the process reopens: first simply
/// missing, then replaced by an empty file, then by a correctly laid out
/// journal with no rows. Absent history must never read as "never seen".
#[test]
fn missing_journal_at_reopen_yields_no_prediction_and_keeps_a_new_failure() {
    let mut replay = Replay::start("missing");
    assert_eq!(replay.process(&[SAME]), ["ShadowReady"]);
    let predicted = replay.disk(SCOPE);
    let (registry, journal) = paths(&replay.dir);
    let kept = replay.dir.join("kept.db");
    let registry_before = fs::read(&registry).unwrap();
    let blocked = "Blocked(Storage)";
    let other = "observe on elsewhere ci-existing";

    // 1. Missing. The already predicted revision, every changed revision and
    // the other enrolled project are all refused, in separate processes, and
    // the store does not create a replacement file.
    let after = replay.transcript.len();
    fs::rename(&journal, &kept).unwrap();
    assert_eq!(replay.process(&[SAME]), [blocked]);
    assert_eq!(replay.process(&CHANGED), [blocked; 5]);
    assert_eq!(replay.process(&[other]), [blocked]);
    assert!(!journal.exists(), "a missing journal was recreated");

    // Rolling back still defers to existing CI and still writes nothing.
    assert_eq!(replay.process(&ROLLED_BACK), [ROLLBACK, ROLLBACK]);
    assert!(!journal.exists(), "a missing journal was recreated");
    assert!(fs::read(&registry).unwrap() == registry_before);

    // 2. An empty file where the journal was: the same revision, all five
    // changed revisions and the other project.
    fs::File::create_new(&journal).unwrap();
    assert_eq!(replay.process(&[SAME, other]), [blocked; 2]);
    assert_eq!(replay.process(&CHANGED), [blocked; 5]);
    assert_eq!(fs::metadata(&journal).unwrap().len(), 0);
    fs::remove_file(&journal).unwrap();

    // 3. A journal with the right layout and no history at all.
    let spare = replay.dir.join("spare.db");
    let db = Connection::open(&spare).unwrap();
    db.execute("ATTACH DATABASE ?1 AS book", [journal.to_str().unwrap()])
        .unwrap();
    db.execute_batch(SCHEMA).unwrap();
    drop(db);
    fs::remove_file(&spare).unwrap();
    assert_eq!(replay.process(&[SAME, CHANGED[0], other]), [blocked; 3]);
    assert_eq!(replay.process(&CHANGED), [blocked; 5]);
    fs::remove_file(&journal).unwrap();
    assert!(fs::read(&registry).unwrap() == registry_before);

    // 4. CI fails the accepted revision while the journal is missing. The
    // write cannot complete, but that first observation alone must leave the
    // failure queued in the registry. Nothing was queued before it, and it is
    // checked before any redelivery could queue the failure a second time.
    assert_eq!(replay.queued(), 0);
    assert_eq!(
        replay.process(&["observe on accepted ci-failed:accepted"]),
        [blocked]
    );
    assert_eq!(replay.queued(), 1, "the first observation lost the failure");
    assert!(!journal.exists(), "a missing journal was recreated");
    // A redelivery while still missing fails too and queues no duplicate.
    assert_eq!(replay.process(&["redeliver accepted"]), ["Unavailable"]);
    assert_eq!(replay.queued(), 1);
    assert!(!journal.exists(), "a missing journal was recreated");

    // 5. The intact journal returns. The queued failure still fences every
    // prediction until the host redelivers it; then the scope latches.
    fs::rename(&kept, &journal).unwrap();
    let returned = replay.disk(SCOPE);
    assert_eq!(returned.pending, 1);
    assert_eq!(returned.registry_revision, predicted.registry_revision);
    assert_eq!(replay.process(&[SAME, CHANGED[0]]), [blocked, blocked]);
    assert_eq!(replay.process(&["redeliver accepted"]), ["Disabled"]);
    assert_eq!(replay.process(&[SAME]), [DISABLED]);
    assert_eq!(replay.process(&CHANGED), [DISABLED; 5]);
    assert_ci_retained(&replay.transcript[after..]);
    assert!(!replay.transcript[after..]
        .iter()
        .any(|d| d == "ShadowReady"));
    let end = replay.disk(SCOPE);
    assert!(end.registry_disabled && end.journal_disabled);
    assert_eq!((end.pending, end.uncertain), (0, false));
    assert_eq!(end.states(), ["predicted"]);
}

/// Every locked dependency is one the desktop app already locks, at the same
/// version and checksum.
#[test]
fn dependencies_match_the_desktop_lockfile() {
    fn packages(lock: &str) -> BTreeSet<String> {
        lock.split("[[package]]")
            .skip(1)
            .filter(|entry| entry.contains("\nsource = "))
            .map(|entry| {
                entry
                    .lines()
                    .filter(|line| {
                        ["name = ", "version = ", "source = ", "checksum = "]
                            .iter()
                            .any(|field| line.starts_with(field))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect()
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ours = packages(&fs::read_to_string(here.join("Cargo.lock")).unwrap());
    let desktop =
        packages(&fs::read_to_string(here.join("../../../src-tauri/Cargo.lock")).unwrap());
    assert!(ours.len() > 10);
    assert!(ours.iter().all(|entry| entry.contains("\nchecksum = ")));
    let extra: Vec<_> = ours.difference(&desktop).collect();
    assert!(extra.is_empty(), "not in src-tauri/Cargo.lock: {extra:#?}");
}
