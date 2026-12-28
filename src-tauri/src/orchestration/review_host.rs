//! T191 is an opt-in restriction on an owner-submitted queued review.
//! No new worker, replacement assignment or route is created by a wakeup.
use super::{dispatch, review_handoff, review_outbox as outbox};
use crate::{
    optimization::{completion, notices},
    projects::{self, git, NewThread},
    state::AppState,
    store::{Store, Thread},
};
use anyhow::{ensure, Context, Result};
use outbox::{Completion, Gates, Launch, Proposal};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use std::path::Path;

pub(crate) const OWNER_REVIEW: &str = "user-review";

pub(crate) fn assigned(t: &Thread) -> bool {
    t.created_by == OWNER_REVIEW
}

/// Only the owner's explicit local thread request can opt in. The marker,
/// objective and immutable assignment digest survive restart. Account defaults,
/// MCP facts and the project's second chat seat cannot express this consent.
pub(crate) fn prepare(st: &AppState, n: &mut NewThread, options: &mut Value) -> Result<()> {
    ensure!(n.created_by != OWNER_REVIEW, "Reserved review origin");
    let Some(head) = options.get_mut("task").and_then(Value::as_object_mut)
        .and_then(|task| task.remove("review_head")) else { return Ok(()) };
    let head = head.as_str().filter(|h| review_handoff::valid_head(h)).context("Full review SHA required")?;
    let facts = &options["task"];
    let id = facts["review_of"].as_str().context("Missing review target")?;
    ensure!(notices::enabled(st) && n.created_by == "user" && n.profile == "read_only"
        && !n.cloud && !n.visual && n.issue.is_none() && n.start_from.is_none()
        && n.device.as_deref() == Some("") && facts["task_kind"] == "review"
        && facts["dependencies"] == json!([id])
        && n.task == format!("Review worker {id} at {head}. Inspect this exact commit read-only and report its SHA."),
        "Explicit local review assignment and enabled recovery required");
    let parent = st.store.thread(id)?;
    let implementation = dispatch::facts(&st.store, id)?;
    ensure!(parent.project_id == n.project_id && parent.kind == "worker" && !parent.cloud
        && implementation["review_of"].is_null()
        && matches!(parent.profile.as_str(), "edit_in_worktree" | "edit_and_push")
        && parent.account_id.as_deref() != Some(n.account_id.as_str()),
        "Independent local review required");
    if !implementation["risk"].is_null() {
        ensure!(facts["risk"].is_null() || facts["risk"] == implementation["risk"],
            "Review risk does not match the implementation");
        options["task"]["risk"] = implementation["risk"].clone();
    }
    let db = st.store.conn();
    outbox::init(&db)?;
    n.created_by = OWNER_REVIEW.into();
    Ok(())
}

fn source(db: &Connection, t: &Thread, version: i64) -> Result<Completion> {
    ensure!(t.status == "done" && t.kind == "worker" && !t.cloud, "Missing completed local implementation");
    let (revision, attempt) = notices::identity(db, t)?;
    let owner = t.account_id.as_deref().context("Missing author")?;
    let head = db.query_row(
        "SELECT sha FROM optimization_result WHERE project=? AND id=? AND owner=?
         AND generation=? AND attempt=? AND revision=?",
        params![t.project_id,t.id,owner,t.generation,attempt,revision], |r| r.get::<_,String>(0))?;
    Ok(Completion {
        project: t.project_id.clone(), task: t.id.clone(), owner: owner.into(),
        provider: t.backend.clone(), attempt, generation: t.generation,
        input_revision: revision, branch: t.branch.clone().context("Missing implementation branch")?,
        head, version,
    })
}

/// The caller has just applied RecordCompletion and inserted optimization_result.
/// Record a fence in that same transaction. Reviewer availability is evaluated
/// separately when its FIFO turn arrives, including after a lost status wake.
pub(crate) fn completed_in(tx: &Transaction<'_>, t: &Thread, sha: &str) -> Result<()> {
    let opted: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads r JOIN orchestration_tasks f ON f.id=r.id
         WHERE r.project_id=? AND r.created_by=? AND r.status IN ('starting','queued') AND json_extract(f.body,'$.review_of')=?)",
        params![t.project_id,OWNER_REVIEW,t.id], |r| r.get(0))?;
    if !opted { return Ok(()) }
    let version = tx.query_row(
        "SELECT COALESCE(MAX(version),0)+1 FROM review_source WHERE project=? AND task=?",
        params![t.project_id,t.id], |r| r.get(0))?;
    let s = source(tx, t, version)?;
    ensure!(s.head == sha, "Completion SHA changed");
    outbox::stage_in(tx, &s, &[])?;
    Ok(())
}

fn saved(db: &Connection, t: &Thread) -> Result<Completion> {
    let (version, body): (i64, String) = db.query_row(
        "SELECT version,body FROM review_source WHERE project=? AND task=?",
        params![t.project_id,t.id], |r| Ok((r.get(0)?,r.get(1)?)))?;
    let s: Completion = serde_json::from_str(&body)?;
    ensure!(s.version == version && source(db, t, version)? == s, "Review source superseded");
    Ok(s)
}

fn check_local(st: &AppState, parent: &Thread, r: &Thread, s: &Completion) -> Result<()> {
    let project = st.store.project(&s.project)?;
    let repo = Path::new(project.repo_path.as_deref().context("Missing project repository")?);
    let common = |path: &Path| git::git(path, &["rev-parse","--path-format=absolute","--git-common-dir"]);
    ensure!(repo.is_absolute(), "Local repository required");
    let root = common(repo)?;
    for worker in [parent, r] {
        let path = Path::new(worker.worktree_path.as_deref().context("Missing local checkout")?);
        ensure!(!worker.cloud && path.is_absolute() && common(path)? == root,
            "Local checkout identity changed");
        st.store.check_worker_target(worker, None)?;
    }
    let wt = Path::new(parent.worktree_path.as_deref().context("Missing source checkout")?);
    let actual = crate::github::publication::local_head(&s.branch, |args| git::git(wt, args))?;
    if actual != s.head {
        // An observed move invalidates this source even if the branch is
        // rewound later. Neither an old proposal nor an intent can send again.
        let mut c = st.store.conn();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("UPDATE review_source SET version=version+1 WHERE project=? AND task=? AND version=?",
            params![s.project,s.task,s.version])?;
        tx.execute("UPDATE review_outbox SET phase='superseded' WHERE project=? AND task=?
            AND version=? AND phase='pending'", params![s.project,s.task,s.version])?;
        tx.commit()?;
        anyhow::bail!("Review target SHA changed");
    }
    ensure!(!git::has_uncommitted_work(wt)?, "Implementation has uncommitted changes");
    Ok(())
}

fn clear(db: &Connection, s: &Completion, r: &Thread) -> Result<()> {
    let clear: bool = db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind IN ('review','signoff'))
         AND NOT EXISTS(SELECT 1 FROM thread_items WHERE thread_id IN (?1,?2) AND kind='approval' AND status='open')
         AND NOT EXISTS(SELECT 1 FROM decisions WHERE project_id=?3 AND answer IS NULL)
         AND NOT EXISTS(SELECT 1 FROM orchestration_tasks f JOIN threads t ON t.id=f.id
             WHERE t.project_id=?3 AND t.id<>?2 AND json_extract(f.body,'$.review_of')=?1)",
        params![s.task,r.id,s.project], |row| row.get(0))?;
    ensure!(clear, "Review already assigned, reviewed, revoked or awaiting owner judgment");
    Ok(())
}

fn gates(st: &AppState, r: &Thread, p: &Proposal) -> Result<Gates> {
    let s = &p.source;
    let store = &st.store;
    let parent = store.thread(&s.task)?;
    ensure!(notices::enabled(st) && assigned(r) && store.thread(&r.id)? == *r
        && r.status == "queued" && r.generation == 0 && r.session_id.is_none()
        && r.task == p.objective() && r.account_id.as_deref() == Some(p.account.as_str())
        && r.backend == p.provider && !r.visual && !r.cloud && r.extra_allow.is_empty()
        && completion::satisfied(store, &parent)?, "Review authorization changed");
    let author = store.account(&s.owner)?;
    let reviewer = store.account(&p.account)?;
    ensure!(author.kind.as_str() == s.provider && (author.kind != reviewer.kind
        || author.folder.is_some() && reviewer.folder.is_some() && author.folder != reviewer.folder),
        "Independent account identity unavailable");
    dispatch::eligible_reviewer(store, &parent, r)?;
    let facts = dispatch::facts(store, &r.id)?;
    ensure!(facts["review_of"] == s.task && facts["task_kind"] == "review"
        && facts["dependencies"] == json!([s.task]), "Review target changed");
    let mode = dispatch::review_mode(store, &parent)?;
    let settings = st.settings();
    let places = projects::computers::Places::read(st);
    let slots = (settings.max_workers as usize).saturating_sub(places.running(st, &places.of(r), None));
    ensure!(slots > 0 && projects::queue::eligible(st, r), "Review capacity or billing held");
    let route = super::launch(store, &settings, &reviewer, Some(&s.project), Some(&r.id), r.model.as_deref(), None)?;
    // Compare T191's proposed role route to the user's actual, possibly
    // pinned thread before the irreversible pending -> intent transition.
    let mut task = json!({"review_of":s.task,"task_kind":"review"});
    let author_facts = dispatch::facts(store, &s.task)?;
    if dispatch::critical(store, &parent)? {
        task["risk"] = json!("critical");
    } else if !author_facts["risk"].is_null() {
        task["risk"] = author_facts["risk"].clone();
    }
    ensure!(task.as_object().context("Invalid review facts")?.iter()
        .all(|(key,value)| facts[key.as_str()] == *value), "Review risk changed");
    let proposed = super::launch(store, &settings, &reviewer, Some(&s.project), None, None,
        Some(&json!({"cloud":false,"task":task})))?;
    ensure!(route.model.is_some() && route.effort.is_some() && proposed.model == route.model
        && proposed.effort == route.effort, "Review route unverified or mismatched");
    check_local(st, &parent, r, s)?;
    let db = store.conn();
    clear(&db, s, r)?;
    let current = saved(&db, &parent)?;
    ensure!(current == *s, "Review identity changed");
    Ok(Gates {
        current, consent_current: true, holds_clear: true, planner_ready: true,
        snapshot: json!({
            "project_id":s.project,"task_id":s.task,"stage":"implementation_complete",
            "author_account":s.owner,"author_provider":s.provider,"completed_head":s.head,
            "current_head":s.head,"head_verified":true,"available_slots":slots,
            "review_state":"none","proposed":[],
            "reviewer":{"account_id":p.account,"provider":p.provider,"eligible":true,
                "approved":true,"local":true,"read_only":true,"independent":true},
            "policy":{"enabled":true,"cross_provider_review":mode,"account_id":p.account,
                "provider":p.provider,"head":s.head,"allowed":true}
        }),
    })
}

/// Called only under queue_lock and the worker registry. The existing FIFO
/// chose the worker. Seek to its exact outbox row so older uncertain intents
/// cannot starve a later worker or be treated as send rights.
pub(crate) fn claim(st: &AppState, r: &Thread, preflight: impl FnOnce() -> Result<bool>) -> Result<Launch> {
    let facts = dispatch::facts(&st.store, &r.id)?;
    let parent = st.store.thread(facts["review_of"].as_str().context("Missing review target")?)?;
    let s = saved(&st.store.conn(), &parent)?;
    let p = Proposal {
        source: s.clone(), slot: 1, account: r.account_id.clone().context("Missing reviewer")?,
        provider: r.backend.clone(),
    };
    let existing = |db: &Connection| -> Result<Option<i64>> {
        Ok(db.query_row("SELECT id FROM review_outbox WHERE project=? AND task=? AND head=? AND slot=?",
            params![s.project,s.task,s.head,p.slot], |row| row.get(0)).optional()?)
    };
    let previous = existing(&st.store.conn())?;
    let id = match previous {
        Some(id) => id,
        None => {
            let fresh = gates(st, r, &p)?;
            let mut db = st.store.conn();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(Store::thread_in(&tx, &r.id)? == *r && saved(&tx, &parent)? == s,
                "Stale review proposal");
            clear(&tx, &s, r)?;
            outbox::stage_in(&tx, &s, &[fresh])?;
            let id = existing(&tx)?.context("Review proposal held")?;
            tx.commit()?;
            id
        }
    };
    let (key, pending, token) = outbox::outstanding(&st.store.conn(), id - 1)?
        .into_iter().next().context("Review already consumed")?;
    ensure!(key == id && pending == p && token.is_none(), "Review delivery uncertain or superseded");
    ensure!(preflight()?, "Review reservation held");
    outbox::claim(st, id, |candidate| {
        ensure!(candidate == &p, "Review proposal changed");
        Ok(Some(gates(st, r, candidate)?))
    })?.context("Review admission held")
}

/// Refresh the authorization after asynchronous adapter preparation. No
/// persisted intent is ever deserialized as a Launch.
pub(crate) fn verify(st: &AppState, r: &Thread, launch: &Launch) -> Result<()> {
    let p = &launch.proposal;
    gates(st, r, p)?;
    let facts = dispatch::facts(&st.store, &r.id)?;
    ensure!(launch.task.as_object().context("Missing review task")?.iter()
        .all(|(k,v)| facts[k.as_str()] == *v), "Review evidence changed");
    let account = st.store.account(&p.account)?;
    let choice = super::launch(&st.store, &st.settings(), &account, Some(&r.project_id),
        Some(&r.id), r.model.as_deref(), None)?;
    ensure!(choice.model.as_ref() == Some(&launch.model) && choice.effort.as_ref() == Some(&launch.effort),
        "Review route changed");
    Ok(())
}

/// Called after the generation CAS inside the normal registration transaction.
/// The only correlation credential comes from the in-memory one-use Launch.
pub(crate) fn registered_in(tx: &Transaction<'_>, r: &Thread, launch: &Launch) -> Result<()> {
    let s = &launch.proposal.source;
    let parent = Store::thread_in(tx, &s.task)?;
    ensure!(assigned(r) && r.generation == 1 && r.status == "queued" && saved(tx, &parent)? == *s
        && Store::result_state(tx, &parent)?.1.is_none(), "Review source changed");
    clear(tx, s, r)?;
    let (revision, attempt) = notices::identity(tx, r)?;
    let valid: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM optimization_dispatch d JOIN optimization_work_queue q
            ON q.project=d.project AND q.id=d.id AND q.generation=d.attempt
            WHERE d.id=?1 AND d.project=?2 AND q.phase='uncertain' AND d.generation=?3
              AND d.attempt=?4 AND d.revision=?5)
         AND EXISTS(SELECT 1 FROM orchestration_subscription WHERE account=?6 AND provider=?7
              AND model=?8 AND transport='local' AND confirmed<=?9 AND expires>?9)",
        params![r.id,r.project_id,r.generation,attempt,revision,r.account_id,r.backend,launch.model,
            crate::store::now_ms()], |row| row.get(0))?;
    ensure!(valid, "Registration or billing evidence changed");
    ensure!(outbox::reconcile_in(tx, &launch.token, &r.id)?, "Unauthenticated review receipt");
    Ok(())
}

pub(crate) fn receipt(st: &AppState, r: &Thread) -> Result<Proposal> {
    let db = st.store.conn();
    let body: String = db.query_row(
        "SELECT body FROM review_outbox WHERE receipt=? AND project=? AND account=? AND phase='registered'",
        params![r.id,r.project_id,r.account_id], |row| row.get(0))?;
    let p: Proposal = serde_json::from_str(&body)?;
    let parent = Store::thread_in(&db, &p.source.task)?;
    ensure!(assigned(r) && r.status == "starting" && r.session_id.is_none() && r.extra_allow.is_empty()
        && r.task == p.objective() && r.generation == 1 && r.profile == "read_only" && !r.cloud
        && r.backend == p.provider && saved(&db, &parent)? == p.source, "Stale review registration");
    clear(&db, &p.source, r)?;
    drop(db);
    ensure!(notices::enabled(st) && completion::satisfied(&st.store, &parent)?, "Review disabled or stale");
    dispatch::eligible_reviewer(&st.store, &parent, r)?;
    let places = projects::computers::Places::read(st);
    ensure!(places.running(st, &places.of(r), Some(&r.id)) < st.settings().max_workers as usize
        && !super::has_exhausted_window(&st.store, &p.account)?
        && !crate::chats::limits(st).iter().any(|l| l.account_id == p.account && l.limited),
        "Review capacity or billing changed before delivery");
    check_local(st, &parent, r, &p.source)?;
    Ok(p)
}
