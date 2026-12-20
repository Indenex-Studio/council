//! Read-only answer to "which prerequisites hold this queued task?".
//!
//! Follows T222's durable edges within one project. Nothing here claims,
//! retries or reorders work. A `Done` row alone never satisfies a prerequisite:
//! the host must also show the completion that admission would accept. Absent
//! evidence is reported as [Cause::Unconfirmed].
//!
//! An empty, untruncated result means every *enrolled* prerequisite is verified.
//! Do not present it as "unblocked" or ready. Owner, approval, capacity and
//! ready-but-idle questions belong to [queue::inspect] and T244.
//!
//! [queue::enqueue] rejects missing parents and cycles, so finding one means
//! the saved rows were altered. Parents that were never enrolled in the queue
//! have no durable edge and are not visible here, though admission checks them.

use super::work_queue::{self as queue, Entry, Phase, MAX_CONTEXT};
use crate::orchestration::planner;
use anyhow::{Context, Result};
use rusqlite::Transaction;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

/// What the host can establish about one prerequisite. The default is unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    /// Freshly computed input revision. None when it could not be established.
    pub current_revision: Option<String>,
    /// None when the worker or its result could not be read.
    pub worker: Option<Worker>,
}

/// Current facts about the worker thread, as `completion::satisfied` reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worker {
    /// The thread itself is still marked done. Resuming it clears this.
    pub done: bool,
    pub owner: String,
    pub generation: i64,
    /// Queue attempt from `notices::identity`, 0 without a matching dispatch.
    pub attempt: i64,
    /// Positively absent when None. Use `Evidence::worker` None if unreadable.
    pub receipt: Option<Receipt>,
}

/// The saved `optimization_result` row. Copy it verbatim, never reconstruct it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub project: String,
    pub id: String,
    pub owner: String,
    /// The worker's generation, not the queue attempt.
    pub generation: i64,
    pub revision: String,
    pub attempt: i64,
}

enum Completion {
    Verified,
    Unverified(&'static str),
    Unknown(&'static str),
}

/// Admission's completion check. A known mismatch outranks missing evidence.
fn completion(entry: &Entry, evidence: &Evidence) -> Completion {
    let Some(worker) = &evidence.worker else {
        return Completion::Unknown("its completion could not be checked");
    };
    if !worker.done {
        return Completion::Unverified("its worker is no longer done");
    }
    let Some(receipt) = &worker.receipt else {
        return Completion::Unverified("it has no verified result");
    };
    let expected = Receipt {
        project: entry.task.project.clone(),
        id: entry.task.id.clone(),
        owner: worker.owner.clone(),
        generation: worker.generation,
        revision: entry.task.input_revision.clone(),
        attempt: entry.generation,
    };
    if *receipt != expected || worker.attempt != entry.generation {
        return Completion::Unverified("its verified result is for a different attempt");
    }
    match &evidence.current_revision {
        None => Completion::Unknown("its current input could not be checked"),
        Some(r) if *r != entry.task.input_revision => {
            Completion::Unverified("its input has changed")
        }
        Some(_) => Completion::Verified,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    /// No row with this ID in the same project.
    Missing,
    /// The input changed. T222 rejects a completion for the old revision. A
    /// finished parent stays `Done` there, but admission holds its consumers
    /// because the verified result no longer matches.
    Stale { expected: String, current: String },
    /// Confirmed termination without a verified result.
    Failed,
    /// The queue row is `Done`, but admission would reject the completion.
    Unverified(&'static str),
    /// The queue row is `Done`, but the host could not establish whether the
    /// completion still holds. Neither satisfied nor known to be blocking.
    Unconfirmed(&'static str),
    /// Lost contact. Neither a failure nor a success has been established.
    Unresolved(Phase),
    /// Not finished, with no prerequisite problem of its own.
    Outstanding(Phase),
    /// Sorted members of one dependency cycle, as reported by T193.
    Cycle(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocker {
    pub id: String,
    /// A shortest chain from a direct prerequisite through `id`. Empty when
    /// the explained task is itself part of a cycle.
    pub path: Vec<String>,
    pub cause: Cause,
}

impl fmt::Display for Blocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = &self.id;
        match &self.cause {
            Cause::Missing => write!(f, "{id} is missing from this project's queue"),
            Cause::Stale { expected, current } => {
                write!(f, "{id} was queued for input {expected}, now {current}")
            }
            Cause::Failed => write!(f, "{id} stopped without a verified result"),
            Cause::Unverified(why) | Cause::Unconfirmed(why) => {
                write!(f, "{id} finished, but {why}")
            }
            Cause::Unresolved(_) => write!(f, "{id} has an unknown outcome"),
            Cause::Outstanding(Phase::Queued) => write!(f, "{id} has not started"),
            Cause::Outstanding(_) => write!(f, "{id} has not finished"),
            Cause::Cycle(ids) => write!(f, "Circular prerequisites: {}", ids.join(", ")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explanation {
    /// Root causes, nearest first. Tasks merely waiting on them are omitted.
    pub blockers: Vec<Blocker>,
    /// Distinct IDs looked up, including the explained task.
    pub examined: usize,
    /// More prerequisites exist than the limit allows. Reported blockers are
    /// real, but others may be missing. Never read this as unblocked.
    pub truncated: bool,
}

struct Node {
    id: String,
    /// The consumer that first reached this node.
    parent: usize,
    causes: Vec<Cause>,
    /// Only queued work is still held by its own edges.
    deps: Vec<String>,
    phase: Option<Phase>,
    waiting: bool,
    edges: Vec<usize>,
}

impl Node {
    fn new(id: String, parent: usize, found: Option<Entry>, evidence: Evidence) -> Self {
        let phase = found.as_ref().map(|e| e.phase);
        let mut causes = Vec::new();
        let mut deps = Vec::new();
        if let Some(entry) = found {
            let proof = completion(&entry, &evidence);
            let current = evidence.current_revision;
            if let Some(current) = current.filter(|c| *c != entry.task.input_revision) {
                causes.push(Cause::Stale {
                    expected: entry.task.input_revision,
                    current,
                });
            }
            match entry.phase {
                Phase::WorkerDied => causes.push(Cause::Failed),
                Phase::LaunchUnknown | Phase::WorkerMissing => {
                    causes.push(Cause::Unresolved(entry.phase))
                }
                Phase::Queued => deps = entry.task.dependencies,
                // A changed input already explains the invalid result.
                Phase::Done if causes.is_empty() => match proof {
                    Completion::Verified => {}
                    Completion::Unverified(why) => causes.push(Cause::Unverified(why)),
                    Completion::Unknown(why) => causes.push(Cause::Unconfirmed(why)),
                },
                Phase::Unsent | Phase::Uncertain | Phase::Running | Phase::Done => {}
            }
        } else {
            causes.push(Cause::Missing);
        }
        Self {
            id,
            parent,
            causes,
            deps,
            phase,
            waiting: false,
            edges: Vec::new(),
        }
    }

    fn satisfied(&self) -> bool {
        self.phase == Some(Phase::Done) && self.causes.is_empty()
    }
}

/// Explain one queued task, or return None if this project has no such queued
/// task. The transaction keeps every lookup on the same snapshot.
///
/// `evidence` supplies the host's fresh facts about an entry. An unknown
/// revision is never reported as stale, but leaves a `Done` row unconfirmed.
/// It runs inside the transaction, so read through `tx`. Do not re-enter the
/// store or perform other I/O.
///
/// Reads at most [MAX_CONTEXT] rows by key, breadth first and without recursion.
pub fn explain(
    tx: &Transaction<'_>,
    project: &str,
    id: &str,
    evidence: impl Fn(&Entry) -> Evidence,
) -> Result<Option<Explanation>> {
    let Some(target) = queue::lookup(tx, project, id)?.filter(|e| e.phase == Phase::Queued) else {
        return Ok(None);
    };
    // The target's own revision is a host gate, not a prerequisite.
    let mut nodes = vec![Node::new(id.to_owned(), 0, Some(target), Evidence::default())];
    let mut index = HashMap::from([(id.to_owned(), 0)]);
    let mut truncated = false;
    let mut next = 0;
    while next < nodes.len() {
        for dep in std::mem::take(&mut nodes[next].deps) {
            let at = if let Some(&at) = index.get(&dep) {
                at
            } else if nodes.len() == MAX_CONTEXT {
                // Keep going: a remaining edge can still close a known cycle.
                truncated = true;
                nodes[next].waiting = true;
                continue;
            } else {
                let found = queue::lookup(tx, project, &dep)?;
                let facts = found.as_ref().map(&evidence).unwrap_or_default();
                index.insert(dep.clone(), nodes.len());
                nodes.push(Node::new(dep, next, found, facts));
                nodes.len() - 1
            };
            if !nodes[at].satisfied() {
                nodes[next].waiting = true;
                nodes[next].edges.push(at);
            }
        }
        next += 1;
    }

    let mut cycles = cycles(&nodes, &index)?;
    let mut blockers = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        let mut causes = node.causes.clone();
        causes.extend(cycles.remove(&i).map(Cause::Cycle));
        if i > 0 && causes.is_empty() && !node.waiting {
            causes.extend(
                node.phase
                    .filter(|&p| p != Phase::Done)
                    .map(Cause::Outstanding),
            );
        }
        if causes.is_empty() {
            continue;
        }
        let mut path = Vec::new();
        let mut at = i;
        while at != 0 {
            path.push(nodes[at].id.clone());
            at = nodes[at].parent;
        }
        path.reverse();
        blockers.extend(causes.into_iter().map(|cause| Blocker {
            id: node.id.clone(),
            path: path.clone(),
            cause,
        }));
    }
    Ok(Some(Explanation {
        blockers,
        examined: nodes.len(),
        truncated,
    }))
}

/// Ask T193 for cycles so both agree on what one is. Keyed by the member
/// nearest to the explained task.
fn cycles(nodes: &[Node], index: &HashMap<String, usize>) -> Result<BTreeMap<usize, Vec<String>>> {
    let rows: Vec<Value> = nodes
        .iter()
        .map(|n| {
            let deps: Vec<_> = n.edges.iter().map(|&i| &nodes[i].id).collect();
            json!({"id": n.id, "dependencies": deps})
        })
        .collect();
    let plan = planner::plan(&json!({ "tasks": rows }));
    let found: Vec<Vec<String>> = serde_json::from_value(plan["cycles"].clone())
        .context("Could not check prerequisites for cycles")?;
    found
        .into_iter()
        .map(|ids| {
            let nearest = ids.iter().filter_map(|id| index.get(id)).min();
            Ok((*nearest.context("Unknown cycle member")?, ids))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use queue::{Eligibility, Host, Observation, Status, Task};
    use rusqlite::{params, Connection};

    const REV: &str = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34";
    const NEW: &str = "e0b7e26ce052aa9b2d7f851da0631935e83846dd";

    fn task(project: &str, id: &str, deps: &[&str]) -> Task {
        Task {
            project: project.into(),
            id: id.into(),
            owner: "owner".into(),
            next_action: "Review the input".into(),
            input_revision: REV.into(),
            dependencies: deps.iter().map(|s| s.to_string()).collect(),
            facts: json!({"provider":"codex","task_kind":"review"}),
        }
    }

    fn db() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        queue::init(&db)?;
        Ok(db)
    }

    /// Bypass enqueue to reproduce rows it would have rejected.
    fn raw(db: &Connection, project: &str, id: &str, deps: &[&str], phase: &str) -> Result<()> {
        db.execute(
            "INSERT INTO optimization_work_queue(project,id,definition,phase,generation)
             VALUES(?,?,?,?,1)",
            params![
                project,
                id,
                serde_json::to_string(&task(project, id, deps))?,
                phase
            ],
        )?;
        Ok(())
    }

    fn view_with(
        db: &mut Connection,
        project: &str,
        id: &str,
        evidence: impl Fn(&Entry) -> Evidence,
    ) -> Result<Option<Explanation>> {
        let tx = db.transaction()?;
        explain(&tx, project, id, evidence)
    }

    /// Worker generation 7 is deliberately unlike any queue attempt.
    fn verified(e: &Entry) -> Evidence {
        Evidence {
            current_revision: Some(REV.into()),
            worker: Some(Worker {
                done: true,
                owner: "owner".into(),
                generation: 7,
                attempt: e.generation,
                receipt: Some(Receipt {
                    project: e.task.project.clone(),
                    id: e.task.id.clone(),
                    owner: "owner".into(),
                    generation: 7,
                    revision: REV.into(),
                    attempt: e.generation,
                }),
            }),
        }
    }

    fn view(db: &mut Connection, project: &str, id: &str) -> Result<Explanation> {
        Ok(view_with(db, project, id, verified)?.expect("queued task"))
    }

    fn blocker(path: &[&str], cause: Cause) -> Blocker {
        Blocker {
            id: path.last().unwrap().to_string(),
            path: path.iter().map(|s| s.to_string()).collect(),
            cause,
        }
    }

    struct Open;
    impl Host for Open {
        fn known_owner(&self, _: &str, _: &str) -> bool {
            true
        }
        fn eligibility(&self, work: &Entry, _: &[Entry]) -> Option<Eligibility> {
            Some(Eligibility {
                owner: work.task.owner.clone(),
                input_revision: REV.into(),
                capable: true,
                approved: true,
                resources: true,
            })
        }
        fn plan(&self, _: &str, tasks: Vec<Value>) -> Value {
            planner::plan(&json!({"tasks":tasks,"max_parallel":8}))
        }
    }

    #[test]
    fn follows_a_real_attempt_from_queued_to_failed_to_done() -> Result<()> {
        let mut db = db()?;
        let tasks = [
            task("p", "root", &[]),
            task("p", "mid", &["root"]),
            task("p", "leaf", &["mid"]),
        ];
        queue::enqueue(&mut db, &tasks, &Open)?;
        let path = ["mid", "root"];
        let expect = |db: &mut Connection, cause| -> Result<()> {
            assert_eq!(view(db, "p", "leaf")?.blockers, [blocker(&path, cause)]);
            // T222 must agree that the task is waiting.
            assert_eq!(
                queue::inspect(db, &Open)?
                    .into_iter()
                    .find(|d| d.work.task.id == "leaf")
                    .unwrap()
                    .status,
                Status::Waiting(vec!["mid".into()])
            );
            Ok(())
        };
        expect(&mut db, Cause::Outstanding(Phase::Queued))?;
        let a = queue::claim_next(&mut db, &Open)?.unwrap().attempt();
        expect(&mut db, Cause::Outstanding(Phase::Unsent))?;
        assert!(queue::begin_launch(&mut db, &a, &Open)?);
        expect(&mut db, Cause::Outstanding(Phase::Uncertain))?;
        queue::reconcile(&mut db, &a, Observation::Missing)?;
        expect(&mut db, Cause::Unresolved(Phase::LaunchUnknown))?;
        queue::reconcile(&mut db, &a, Observation::WorkerDied)?;
        expect(&mut db, Cause::Failed)?;
        queue::reconcile(&mut db, &a, Observation::RetryCleared)?;
        let a = queue::claim_next(&mut db, &Open)?.unwrap().attempt();
        assert!(queue::begin_launch(&mut db, &a, &Open)?);
        queue::record_completion(&mut db, &a, REV)?;

        assert_eq!(
            view(&mut db, "p", "leaf")?.blockers,
            [blocker(&["mid"], Cause::Outstanding(Phase::Queued))]
        );
        let unblocked = view(&mut db, "p", "mid")?;
        assert!(unblocked.blockers.is_empty() && !unblocked.truncated);
        // Only queued work of this project has an explanation.
        for (project, id) in [("p", "root"), ("p", "absent"), ("other", "leaf")] {
            assert!(view_with(&mut db, project, id, verified)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn same_ids_in_another_project_neither_satisfy_nor_block() -> Result<()> {
        let mut db = db()?;
        for (project, parent) in [("a", None), ("b", Some("done")), ("c", Some("worker_died"))] {
            if let Some(phase) = parent {
                raw(&db, project, "parent", &[], phase)?;
            }
            raw(&db, project, "child", &["parent"], "queued")?;
        }
        assert_eq!(
            view(&mut db, "a", "child")?.blockers,
            [blocker(&["parent"], Cause::Missing)]
        );
        assert!(view(&mut db, "b", "child")?.blockers.is_empty());
        assert_eq!(
            view(&mut db, "c", "child")?.blockers,
            [blocker(&["parent"], Cause::Failed)]
        );
        // The host is asked about this project's rows only.
        view_with(&mut db, "b", "child", |e| {
            assert_eq!(e.task.project, "b");
            verified(e)
        })?;
        // A result copied from another project's namesake proves nothing.
        let foreign = view_with(&mut db, "b", "child", |e| {
            let mut facts = verified(e);
            let receipt = facts.worker.as_mut().unwrap().receipt.as_mut();
            receipt.unwrap().project = "a".into();
            facts
        })?;
        assert!(matches!(
            foreign.unwrap().blockers[..],
            [Blocker {
                cause: Cause::Unverified(_),
                ..
            }]
        ));
        Ok(())
    }

    /// One queued child of a `Done` parent, which T222 alone calls ready.
    fn only_cause(change: impl Fn(&mut Evidence)) -> Result<Cause> {
        let mut db = db()?;
        raw(&db, "p", "parent", &[], "done")?;
        raw(&db, "p", "child", &["parent"], "queued")?;
        let ready = queue::inspect(&db, &Open)?.pop().unwrap().status;
        assert!(matches!(ready, Status::Ready(_)));
        let seen = view_with(&mut db, "p", "child", |e| {
            let mut facts = verified(e);
            change(&mut facts);
            facts
        })?
        .unwrap();
        assert!(!seen.truncated);
        assert_eq!(seen.blockers.len(), 1, "false green");
        assert_eq!(seen.blockers[0].path, ["parent"]);
        Ok(seen.blockers[0].cause.clone())
    }

    #[test]
    fn done_with_unknown_evidence_is_never_satisfied() -> Result<()> {
        let revision = only_cause(|e| e.current_revision = None)?;
        let worker = only_cause(|e| e.worker = None)?;
        let nothing = only_cause(|e| *e = Evidence::default())?;
        for cause in [&revision, &worker, &nothing] {
            assert!(matches!(cause, Cause::Unconfirmed(_)), "{cause:?}");
        }
        assert_ne!(revision, worker);
        Ok(())
    }

    #[test]
    fn done_needs_a_done_worker_and_its_exact_receipt() -> Result<()> {
        fn worker(e: &mut Evidence) -> &mut Worker {
            e.worker.as_mut().unwrap()
        }
        fn receipt(e: &mut Evidence) -> &mut Receipt {
            worker(e).receipt.as_mut().unwrap()
        }
        let changes: [fn(&mut Evidence); 11] = [
            |e| worker(e).done = false,
            |e| worker(e).receipt = None,
            // Reconnected or reassigned after the result was saved.
            |e| worker(e).generation = 8,
            |e| worker(e).owner = "other".into(),
            |e| worker(e).attempt = 0,
            |e| receipt(e).id = "child".into(),
            |e| receipt(e).owner = "other".into(),
            |e| receipt(e).generation = 1,
            |e| receipt(e).revision = NEW.into(),
            |e| receipt(e).attempt = 2,
            // A known rejection is not downgraded by an unknown revision.
            |e| {
                worker(e).done = false;
                e.current_revision = None;
            },
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let cause = only_cause(change)?;
            assert!(matches!(cause, Cause::Unverified(_)), "{i}: {cause:?}");
        }
        Ok(())
    }

    #[test]
    fn stale_needs_positive_evidence_and_keeps_other_causes() -> Result<()> {
        let mut db = db()?;
        raw(&db, "p", "base", &[], "done")?;
        raw(&db, "p", "dead", &[], "worker_died")?;
        raw(&db, "p", "busy", &[], "running")?;
        raw(&db, "p", "wait", &["base"], "queued")?;
        raw(&db, "p", "top", &["dead", "busy", "wait"], "queued")?;
        let stale = || Cause::Stale {
            expected: REV.into(),
            current: NEW.into(),
        };
        // A done parent with changed input holds its consumer at admission.
        let seen = view_with(&mut db, "p", "top", |e| {
            assert_ne!(e.task.id, "top");
            Evidence {
                current_revision: Some(if e.task.id == "wait" { REV } else { NEW }.into()),
                ..verified(e)
            }
        })?
        .unwrap();
        assert_eq!(
            seen.blockers,
            [
                blocker(&["dead"], stale()),
                blocker(&["dead"], Cause::Failed),
                blocker(&["busy"], stale()),
                blocker(&["wait", "base"], stale()),
            ]
        );
        let unknown = view_with(&mut db, "p", "top", |_| Evidence::default())?.unwrap();
        assert_eq!(
            unknown.blockers,
            [
                blocker(&["dead"], Cause::Failed),
                blocker(&["busy"], Cause::Outstanding(Phase::Running)),
                blocker(
                    &["wait", "base"],
                    Cause::Unconfirmed("its completion could not be checked")
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn cycles_are_reported_once_and_separately_from_their_consumers() -> Result<()> {
        let mut db = db()?;
        for (id, deps, phase) in [
            ("a", &["b"][..], "queued"),
            ("b", &["c"][..], "queued"),
            ("c", &["a", "gone"][..], "queued"),
            ("self", &["self"][..], "queued"),
            ("top", &["b", "self"][..], "queued"),
            // Finished work no longer waits on its edges.
            ("x", &["y"][..], "queued"),
            ("y", &["x"][..], "done"),
        ] {
            raw(&db, "p", id, deps, phase)?;
        }
        let ring = || Cause::Cycle(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(
            view(&mut db, "p", "top")?.blockers,
            [
                blocker(&["b"], ring()),
                blocker(&["self"], Cause::Cycle(vec!["self".into()])),
                blocker(&["b", "c", "gone"], Cause::Missing),
            ]
        );
        let member = view(&mut db, "p", "a")?;
        assert_eq!(
            member.blockers[0],
            Blocker {
                id: "a".into(),
                path: vec![],
                cause: ring()
            }
        );
        assert_eq!(
            member.blockers[0].to_string(),
            "Circular prerequisites: a, b, c"
        );
        assert!(view(&mut db, "p", "x")?.blockers.is_empty());
        Ok(())
    }

    #[test]
    fn deep_chains_stop_at_the_limit_without_claiming_completeness() -> Result<()> {
        let mut db = db()?;
        for n in 0..2000 {
            let dep = format!("n{}", n + 1);
            raw(&db, "p", &format!("n{n}"), &[&dep], "queued")?;
        }
        raw(&db, "p", "n2000", &[], "worker_died")?;
        let before = queue::entries(&db)?;

        // The target plus 255 prerequisites fit exactly.
        let start = 2000 - (MAX_CONTEXT - 1);
        let fits = view(&mut db, "p", &format!("n{start}"))?;
        assert_eq!((fits.examined, fits.truncated), (MAX_CONTEXT, false));
        assert_eq!(fits.blockers.len(), 1);
        assert_eq!(fits.blockers[0].cause, Cause::Failed);
        assert_eq!(fits.blockers[0].path.len(), MAX_CONTEXT - 1);

        for over in [start - 1, 0] {
            let seen = view(&mut db, "p", &format!("n{over}"))?;
            assert_eq!((seen.examined, seen.truncated), (MAX_CONTEXT, true));
            // The last visited task is waiting too. Never call it a root cause.
            assert!(seen.blockers.is_empty());
        }
        assert_eq!(queue::entries(&db)?, before);
        Ok(())
    }

    #[test]
    fn dense_dag_visits_each_shared_prerequisite_once() -> Result<()> {
        let mut db = db()?;
        // 8^29 distinct paths lead to one failed root.
        raw(&db, "p", "root", &[], "worker_died")?;
        let mut below = vec!["root".to_string()];
        for layer in 0..30 {
            let deps: Vec<_> = below.iter().map(String::as_str).collect();
            let ids: Vec<_> = (0..8).map(|n| format!("l{layer}-{n}")).collect();
            for id in &ids {
                raw(&db, "p", id, &deps, "queued")?;
            }
            below = ids;
        }
        let seen = view(&mut db, "p", "l29-0")?;
        assert_eq!((seen.examined, seen.truncated), (29 * 8 + 2, false));
        assert_eq!(seen.blockers.len(), 1);
        assert_eq!(seen.blockers[0].id, "root");
        assert_eq!(seen.blockers[0].path.len(), 30);
        Ok(())
    }
}
