//! Optional host adapter. No startup registration. Use only with trusted host
//! observations, never MCP arguments. A T226 done row is necessary but does
//! not attest the output head. Stage after independent verification, in the
//! transaction consuming that observation. Roll back on any error.
//!
//! Only a successful claim commit returns a one-use send right. Keep the
//! ordinary admission lock through registration and repeat the normal launch
//! gates. An intent without an authenticated receipt stays uncertain until
//! its review thread or project is deleted, which retires it for good.
//! Neither recovery nor reconciliation can return a send right.
use super::review_handoff;
use crate::{orchestration, projects::computers::{place, Place}, state::AppState, store::now_ms};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Monotone target version from the trusted completion/branch journal, NOT a
/// worker turn or queue attempt. Advance even on a branch rewind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub project: String,
    pub task: String,
    pub owner: String,
    pub provider: String,
    pub attempt: i64,
    pub generation: i64,
    pub input_revision: String,
    pub branch: String,
    pub head: String,
    pub version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub source: Completion,
    pub account: String,
    pub provider: String,
    pub slot: u8,
}

impl Proposal {
    /// Keep the exact target in the reviewer's task and registration receipt.
    pub fn objective(&self) -> String {
        format!(
            "Review worker {} at {}. Inspect this exact commit read-only and report its SHA.",
            self.source.task, self.source.head
        )
    }
}

/// The host supplies current, not cached, gate results. None means unavailable.
/// snapshot is review_handoff's input for this independent review slot.
pub struct Gates {
    pub current: Completion,
    pub snapshot: Value,
    pub planner_ready: bool,
    pub holds_clear: bool,
    pub consent_current: bool,
}

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS review_source(
           project TEXT NOT NULL, task TEXT NOT NULL, version INTEGER NOT NULL,
           body TEXT NOT NULL, PRIMARY KEY(project,task)) STRICT;
         CREATE TABLE IF NOT EXISTS review_outbox(
           id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, task TEXT NOT NULL,
           head TEXT NOT NULL, version INTEGER NOT NULL, slot INTEGER NOT NULL CHECK(slot IN (1,2)),
           account TEXT NOT NULL, body TEXT NOT NULL,
           phase TEXT NOT NULL CHECK(phase IN ('pending','superseded','intent','registered')),
           token TEXT UNIQUE, model TEXT, effort TEXT, receipt TEXT UNIQUE,
           UNIQUE(project,task,head,slot), UNIQUE(project,task,head,account)) STRICT;
         CREATE INDEX IF NOT EXISTS review_pending ON review_outbox(phase,id);",
    )?;
    Ok(())
}

// Original T226 dispatch attempt survives a same-session reconnect. Bind
// both counters and the definition, never infer one counter from the other.
fn required(db: &Connection, s: &Completion) -> Result<u8> {
    ensure!(
        s.version > 0
            && s.attempt > 0
            && s.generation >= 0
            && !s.branch.trim().is_empty()
            && review_handoff::valid_head(&s.head)
            && s.input_revision.len() == 64
            && s.input_revision
                .bytes()
                .all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
            && s.input_revision.bytes().any(|b| b != b'0'),
        "invalid completion"
    );
    let (body,visual):(String,bool)=db.query_row(
        "SELECT coalesce(f.body,'{}'), t.visual FROM threads t
         JOIN optimization_dispatch d ON d.id=t.id AND d.project=t.project_id AND d.generation=t.generation
         JOIN optimization_work_queue q ON q.project=d.project AND q.id=d.id AND q.generation=d.attempt
         LEFT JOIN orchestration_tasks f ON f.id=t.id
         WHERE t.project_id=?1 AND t.id=?2 AND t.account_id=?3 AND t.backend=?4
           AND d.attempt=?5 AND d.generation=?6 AND d.revision=?7 AND t.branch=?8
           AND t.kind='worker' AND t.profile IN ('edit_in_worktree','edit_and_push')
           AND t.status='done' AND q.phase='done' AND json_extract(q.definition,'$.owner')=?3
           AND json_extract(q.definition,'$.input_revision')=?7",
        params![s.project,s.task,s.owner,s.provider,s.attempt,s.generation,s.input_revision,s.branch],
        |r| Ok((r.get(0)?,r.get(1)?)))?;
    let facts: Value = serde_json::from_str(&body)?;
    ensure!(
        facts.is_object() && facts["review_of"].is_null(),
        "not an implementation"
    );
    let plan =
        orchestration::planner::plan(&json!({"tasks":[{"id":"candidate","risk":facts["risk"],
        "task_kind":facts["task_kind"],"visual":visual}]}));
    match plan["reviews"][0]["independent_reviews"].as_u64() {
        Some(n @ 1..=2) => Ok(n as u8),
        _ => anyhow::bail!("unknown review requirement"),
    }
}

fn candidate(s: &Completion, slot: u8, g: &Gates) -> Result<Proposal> {
    ensure!(
        g.current == *s && g.holds_clear && g.planner_ready && g.consent_current,
        "stale or held review"
    );
    let v = &g.snapshot;
    let out = review_handoff::propose(v);
    ensure!(
        out["status"] == "proposal"
            && out["project_id"] == s.project
            && out["review_of"] == s.task
            && out["expected_sha"] == s.head
            && v["author_account"] == s.owner
            && v["author_provider"] == s.provider,
        "review unavailable: {}",
        out["reason"]
    );
    Ok(Proposal {
        source: s.clone(),
        slot,
        account: out["account_id"].as_str().context("account")?.into(),
        provider: out["provider"].as_str().context("provider")?.into(),
    })
}

/// An empty set still fences an older completion. Slots are stable across
/// duplicate notifications, restarts and reordered reviewer lists.
pub fn stage_in(tx: &Transaction<'_>, s: &Completion, reviewers: &[Gates]) -> Result<usize> {
    let count = required(tx, s)?;
    let body = serde_json::to_string(s)?;
    let updated = tx.execute(
        "INSERT INTO review_source VALUES(?,?,?,?)
        ON CONFLICT(project,task) DO UPDATE SET version=excluded.version,body=excluded.body
        WHERE review_source.version<excluded.version OR review_source.body=excluded.body",
        params![s.project, s.task, s.version, body],
    )?;
    ensure!(updated == 1, "superseded or conflicting completion");
    tx.execute("UPDATE review_outbox SET phase='superseded' WHERE project=? AND task=? AND version<? AND phase='pending'",
        params![s.project,s.task,s.version])?;
    let mut added = 0;
    for (i, g) in reviewers.iter().take(count as usize).enumerate() {
        let slot = (i + 1) as u8;
        let Ok(p) = candidate(s, slot, g) else {
            continue;
        };
        added += tx.execute(
            "INSERT INTO review_outbox(project,task,head,version,slot,account,body,phase)
            VALUES(?,?,?,?,?,?,?,'pending') ON CONFLICT DO NOTHING",
            params![
                s.project,
                s.task,
                s.head,
                s.version,
                slot,
                p.account,
                serde_json::to_string(&p)?
            ],
        )?;
    }
    Ok(added)
}

/// Page from zero on restart. Intent tokens are for reconciliation only.
pub fn outstanding(db: &Connection, after: i64) -> Result<Vec<(i64, Proposal, Option<String>)>> {
    let mut stmt=db.prepare("SELECT id,body,token FROM review_outbox WHERE phase IN ('pending','intent') AND id>? ORDER BY id LIMIT 32")?;
    let mut rows = stmt.query([after])?;
    let mut result = Vec::new();
    while let Some(r) = rows.next()? {
        result.push((
            r.get(0)?,
            serde_json::from_str(&r.get::<_, String>(1)?)?,
            r.get(2)?,
        ));
    }
    Ok(result)
}

/// Consumed by the host's authorized local read-only adapter. Do not derive
/// Clone or Deserialize: persisted rows and receipts cannot recreate it.
#[derive(Debug)]
pub struct Launch {
    pub proposal: Proposal,
    pub token: String,
    pub model: String,
    pub effort: String,
    /// Pass these exact facts and the target head through local preparation.
    pub task: Value,
}

// T208 routing takes the Store mutex itself. Fence writes on this connection
// and other connections between those reads and BEGIN IMMEDIATE.
fn stamp(db: &Connection) -> Result<(i64, i64)> {
    Ok((
        db.query_row("PRAGMA data_version", [], |r| r.get(0))?,
        db.query_row("SELECT total_changes()", [], |r| r.get(0))?,
    ))
}

/// The callback must freshly verify the target head, original attempt,
/// reviewer consent and destination, review state, owner holds, independent
/// identity and planner capacity. It runs outside the Store mutex. Keep the
/// host's admission guard throughout. Errors and None both prohibit sending.
pub fn claim(
    st: &AppState,
    id: i64,
    refresh: impl FnOnce(&Proposal) -> Result<Option<Gates>>,
) -> Result<Option<Launch>> {
    let store = &st.store;
    let (before, body) = {
        let db = store.conn();
        let before = stamp(&db)?;
        let Some(body) = db
            .query_row(
                "SELECT body FROM review_outbox WHERE id=? AND phase='pending'",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(None);
        };
        (before, body)
    };
    let p: Proposal = serde_json::from_str(&body)?;
    let s = &p.source;
    let account = store.account(&p.account)?;
    let parent = store.thread(&s.task)?;
    if account.kind.as_str() != p.provider
        || p.account == s.owner
        || (s.provider == p.provider
            && orchestration::dispatch::review_mode(store, &parent)? == "require")
        || orchestration::has_exhausted_window(store, &p.account)?
    {
        return Ok(None);
    }
    let mut task = json!({"review_of":s.task,"task_kind":"review"});
    let facts = orchestration::dispatch::facts(store, &s.task)?;
    if orchestration::dispatch::critical(store, &parent)? {
        task["risk"] = json!("critical");
    } else if !facts["risk"].is_null() {
        task["risk"] = facts["risk"].clone();
    }
    orchestration::dispatch::validate_task(store, &s.project, "read_only", false, &task)?;
    // Ask T226 for the ordinary T208 dispatch snapshot. This temporary
    // candidate never enters the threads table or acquires a worker grant.
    let mut reviewer = parent.clone();
    reviewer.id = format!("review-outbox-{id}");
    reviewer.backend = p.provider.clone();
    reviewer.account_id = Some(p.account.clone());
    reviewer.task = p.objective();
    reviewer.profile = "read_only".into();
    reviewer.status = "queued".into();
    reviewer.cloud = false;
    reviewer.visual = false;
    reviewer.session_id = None;
    reviewer.worktree_path = None;
    reviewer.branch = None;
    if let Some(mut input) = orchestration::dispatch::planner_input(st, &reviewer)? {
        let tasks = input["tasks"]
            .as_array_mut()
            .context("missing planner tasks")?;
        let row = tasks
            .iter_mut()
            .find(|t| t["id"] == reviewer.id)
            .context("review missing from plan")?;
        for (k, v) in task.as_object().context("task")? {
            row[k] = v.clone();
        }
        let db = store.conn();
        let mut stmt = db.prepare(
            "SELECT id,json_extract(body,'$.provider') FROM review_outbox
            WHERE project=? AND phase='intent'",
        )?;
        for peer in stmt.query_map([&s.project], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })? {
            let (other, provider) = peer?;
            tasks.push(json!({"id":format!("review-outbox-{other}"),"provider":provider,"status":"active"}));
        }
        orchestration::dispatch::check(&orchestration::planner::plan(&input), &reviewer)?;
    }
    let settings = st.settings();
    if settings.heartbeat_minutes == 0 {
        return Ok(None);
    }
    let choice = orchestration::launch(
        store,
        &settings,
        &account,
        Some(&s.project),
        None,
        None,
        Some(&json!({"cloud":false,"task":task})),
    )?;
    let model = choice.model.context("unverified review model")?;
    let effort = choice.effort.context("unknown effort")?;
    let Some(g) = refresh(&p)? else {
        return Ok(None);
    };
    let current = st.settings();
    if current.heartbeat_minutes == 0
        || current.max_workers != settings.max_workers
        || candidate(s, p.slot, &g).ok().as_ref() != Some(&p)
        || crate::chats::limits(st)
            .iter()
            .any(|l| l.account_id == p.account && l.limited)
    {
        return Ok(None);
    }
    let mut db = store.conn();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if stamp(&tx)? != before || p.slot > required(&tx, s)? {
        return Ok(None);
    }
    // Pending delivery counts until a verified local registration hands
    // capacity accounting over to the normal worker registry.
    let reserved: u64 = tx.query_row(
        "SELECT count(*) FROM review_outbox WHERE phase='intent'",
        [],
        |r| r.get(0),
    )?;
    // These reviews run on this computer, so only the work here takes their slots.
    let running = tx.prepare(
        "SELECT d.host,t.worktree_path FROM threads t LEFT JOIN optimization_work_queue q
         ON q.project=t.project_id AND q.id=t.id
         LEFT JOIN worker_devices d ON d.thread_id=t.id
         WHERE t.kind='worker' AND t.cloud=0 AND
         (t.status IN ('starting','working','waiting_for_you') OR
         (t.status='queued' AND q.phase IN ('unsent','uncertain','launch_unknown')))",
    )?
    .query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)))?
    .collect::<rusqlite::Result<Vec<_>>>()?
    .into_iter()
    .filter(|(host, folder)| place(host.as_deref(), folder.as_deref(), &settings.devices) == Place::Here)
    .count() as u64;
    if reserved >= g.snapshot["available_slots"].as_u64().unwrap_or(0)
        || running + reserved >= settings.max_workers as u64
    {
        return Ok(None);
    }
    let token = uuid::Uuid::new_v4().to_string();
    // Expiry can pass without a database write. Recheck in the consuming CAS.
    let n = tx.execute(
        "UPDATE review_outbox SET phase='intent',token=?1,model=?2,effort=?3
        WHERE id=?4 AND body=?5 AND phase='pending'
        AND EXISTS(SELECT 1 FROM review_source s WHERE s.project=review_outbox.project
          AND s.task=review_outbox.task AND s.version=review_outbox.version AND s.body=?6)
        AND EXISTS(SELECT 1 FROM orchestration_subscription WHERE account=?7 AND provider=?8
          AND model=?2 AND transport='local' AND confirmed<=?9 AND expires>?9)",
        params![
            token,
            model,
            effort,
            id,
            body,
            serde_json::to_string(s)?,
            p.account,
            p.provider,
            now_ms()
        ],
    )?;
    if n != 1 {
        return Ok(None);
    }
    tx.commit()?;
    Ok(Some(Launch {
        proposal: p,
        token,
        model,
        effort,
        task,
    }))
}

/// Only the trusted registration transaction can attest the correlation
/// token. A timeout, missing worker or unrelated receipt never frees a claim.
/// No verdict or completion authority is conferred by a registration.
pub fn reconcile_in(tx: &Transaction<'_>, token: &str, thread: &str) -> Result<bool> {
    let Some(body) = tx
        .query_row(
            "SELECT body FROM review_outbox WHERE token=? AND phase='intent'",
            [token],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let proposal: Proposal = serde_json::from_str(&body)?;
    Ok(tx.execute(
        "UPDATE review_outbox SET phase='registered',receipt=?2
        WHERE token=?1 AND phase='intent' AND EXISTS(
        SELECT 1 FROM threads t JOIN orchestration_tasks f ON f.id=t.id
        JOIN orchestration_runs r ON r.id=t.id AND r.generation=t.generation AND r.account=t.account_id
          AND r.project=t.project_id AND r.provider=t.backend
        AND json_extract(r.body,'$.requested_model')=review_outbox.model
        AND json_extract(r.body,'$.effort')=review_outbox.effort
        WHERE t.id=?2 AND t.project_id=review_outbox.project AND t.id<>review_outbox.task
        AND t.kind='worker' AND t.cloud=0 AND t.profile='read_only'
        AND t.generation>0 AND t.account_id=review_outbox.account
        AND t.task=?3
        AND t.backend=json_extract(review_outbox.body,'$.provider')
        AND json_extract(f.body,'$.review_of')=review_outbox.task
        AND json_extract(f.body,'$.task_kind')='review')",
        params![token, thread,proposal.objective()],
    )? == 1)
}

/// Most rows one repair pass can retire.
const REPAIR_LIMIT: i64 = 256;

// Registration needs the owner's assigned thread with this exact objective
// and account, and commits before any process starts. Once the last such
// thread is gone, the intent can neither register nor have been delivered.
const STRANDED: &str = "phase='intent' AND NOT EXISTS(
    SELECT 1 FROM threads r WHERE r.project_id=review_outbox.project
      AND r.account_id=review_outbox.account AND r.created_by='user-review'
      AND r.task='Review worker '||review_outbox.task||' at '||review_outbox.head
        ||'. Inspect this exact commit read-only and report its SHA.')";

// The tables exist only after the first opted-in review.
fn installed(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='review_outbox')",
        [],
        |r| r.get(0),
    )?)
}

/// Release this project's stranded intents in the host's deletion
/// transaction. Call *after* deleting the thread or project rows. The row
/// stays as a terminal tombstone with its token, so its unique keys still
/// prevent a second send and a late receipt cannot match it.
pub(crate) fn retire_in(tx: &Transaction<'_>, project: &str) -> Result<()> {
    if installed(tx)? {
        tx.execute(
            &format!("UPDATE review_outbox SET phase='superseded' WHERE project=? AND {STRANDED}"),
            [project],
        )?;
    }
    Ok(())
}

/// Retire intents whose review was deleted by an older version, oldest first.
/// Live intents are skipped before the limit applies, so they cannot starve
/// later orphans. Writes nothing when there is no orphan.
pub(crate) fn repair_orphans(db: &Connection) -> Result<()> {
    if !installed(db)?
        || !db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM review_outbox WHERE {STRANDED})"),
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    db.execute(
        &format!(
            "UPDATE review_outbox SET phase='superseded' WHERE id IN (
             SELECT id FROM review_outbox WHERE {STRANDED} ORDER BY id LIMIT ?)"
        ),
        [REPAIR_LIMIT],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backends::{self, BackendKind, LaunchSpec, PermissionProfile, Role},
        paths::Paths,
        store::{ProjectInput, Store},
    };
    use std::path::Path;

    fn open(root: &Path) -> AppState {
        let db = Store::open(&root.join("test.db")).unwrap();
        init(&db.conn()).unwrap();
        AppState::new(Paths::under(root), db, Default::default())
    }

    fn fixture(st: &AppState, critical: bool) -> Result<(Completion, Vec<String>)> {
        let store = &st.store;
        let p = store.create_project(&ProjectInput {
            name: "Fake".into(),
            short: "fk".into(),
            ..Default::default()
        })?;
        let a = store.add_account(BackendKind::Codex, "author", None)?;
        let mut reviewers = Vec::new();
        for name in ["first", "second"] {
            let r =
                store.add_account(BackendKind::Claude, name, Some(&st.paths.home.join(name)))?;
            let generation =
                orchestration::events::begin(store, name, Some(&p.id), &r, None, None, None)?;
            orchestration::events::observe(
                store,
                name,
                generation,
                &json!({"type":"system","subtype":"init","model":"fixture-claude"}),
            )?;
            orchestration::subscription::set(
                store,
                &json!({
                "model":"fixture-claude","account_id":r.id,"provider":"claude","transport":"local",
                "action":"confirm","expires_at_ms":now_ms()+60000,"subscription_only":true,
                "current_generation":true,"efforts":["medium","high"],"capabilities":["review","leadership"],
                "evidence_ref":"offline test evidence"}),
            )?;
            reviewers.push(r.id);
        }
        orchestration::ipc::set_state(
            st,
            json!({"scope":"project","project_id":p.id,"policy":{
            "cross_provider_review":"require","role_defaults":{"reviewer":{"effort":"high"}}}}),
        )?;
        let facts = if critical {
            json!({"risk":"critical"})
        } else {
            json!({})
        };
        let t = store.create_configured_thread(
            &p.id,
            "Implement",
            "fake",
            "codex",
            &a.id,
            None,
            "edit_in_worktree",
            "user",
            "worker",
            &facts,
            &json!({}),
            true,
            false,
        )?;
        store.reserve_branch(&t.id, &p, "work", "main")?;
        store.set_thread_kind_status_queued(&t.id)?;
        // Real T226 staging and done hook. Simulate only the preceding
        // implementation dispatch and reconnect, with distinct counters.
        crate::optimization::admission::stage(st, &store.thread(&t.id)?)?;
        let rev:String=store.conn().query_row("SELECT json_extract(definition,'$.input_revision') FROM optimization_work_queue WHERE id=?",[&t.id],|r|r.get(0))?;
        store.conn().execute(
            "UPDATE optimization_work_queue SET phase='running',generation=1,starts=1 WHERE id=?",
            [&t.id],
        )?;
        store.conn().execute(
            "INSERT INTO optimization_dispatch VALUES(?,?,?,1,2)",
            params![t.id, p.id, rev],
        )?;
        store.conn().execute(
            "UPDATE threads SET generation=2,status='idle' WHERE id=?",
            [&t.id],
        )?;
        store.mark_worker_done(&t.id, 2)?;
        // This isolated contract fixture has no Git repository. T226 now
        // correctly keeps a bare mark-done unverified. Supply its synthetic
        // queue result explicitly for these outbox-only tests.
        store.conn().execute(
            "UPDATE optimization_work_queue SET phase='done' WHERE project=? AND id=? AND generation=1",
            params![p.id, t.id],
        )?;
        Ok((
            Completion {
                project: p.id,
                task: t.id,
                provider: "codex".into(),
                owner: a.id,
                generation: 2,
                attempt: 1,
                input_revision: rev,
                branch: "work".into(),
                head: "a".repeat(40),
                version: 1,
            },
            reviewers,
        ))
    }

    fn gate(s: &Completion, a: &str) -> Gates {
        Gates {
            current: s.clone(),
            planner_ready: true,
            holds_clear: true,
            consent_current: true,
            snapshot: json!({
                "stage":"implementation_complete","project_id":s.project,"task_id":s.task,
                "author_account":s.owner,"author_provider":s.provider,"head_verified":true,
                "completed_head":s.head,"current_head":s.head,"available_slots":2,
                "review_state":"none","proposed":[],
                "reviewer":{"provider":"claude","account_id":a,"local":true,"approved":true,
                    "read_only":true,"independent":true,"eligible":true},
                "policy":{"provider":"claude","account_id":a,"enabled":true,"allowed":true,
                    "head":s.head,"cross_provider_review":"require"}
            }),
        }
    }

    fn stage(st: &AppState, s: &Completion, ids: &[String]) -> Result<usize> {
        let mut c = st.store.conn();
        let tx = c.transaction()?;
        let n = stage_in(&tx, s, &ids.iter().map(|a| gate(s, a)).collect::<Vec<_>>())?;
        tx.commit()?;
        Ok(n)
    }

    /// Reviews run on this computer. Another computer's workers, however many, take none of its slots.
    #[test]
    fn only_work_on_this_computer_takes_a_reviews_slot() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, false)?;
        stage(&st, &s, &ids)?;
        let id = outstanding(&st.store.conn(), 0)?[0].0;
        let mut busy = vec![];
        for n in 0..st.settings().max_workers {
            let t = st.store.create_thread(&s.project, "Busy", "fake", "codex", &s.owner, None, "read_only", "user")?;
            st.store.conn().execute("UPDATE threads SET status='working' WHERE id=?", [&t.id])?;
            if n % 2 == 0 {
                st.store.check_device_mapping(&t.id, "laptop", "laptop.example", "~/repo", true)?;
            } else {
                st.store.conn().execute("UPDATE threads SET worktree_path='@laptop:~/x' WHERE id=?", [&t.id])?;
            }
            busy.push(t.id);
        }
        let here = |on: bool| -> Result<()> {
            for t in &busy {
                st.store.conn().execute("DELETE FROM worker_devices WHERE thread_id=?", [t])?;
                st.store.conn().execute("UPDATE threads SET worktree_path=? WHERE id=?", params![if on { "/work" } else { "@laptop:~/x" }, t])?;
            }
            Ok(())
        };
        here(true)?;
        assert!(claim(&st, id, |_| Ok(Some(gate(&s, &ids[0]))))?.is_none(), "this computer is full");
        here(false)?;
        assert!(claim(&st, id, |_| Ok(Some(gate(&s, &ids[0]))))?.is_some(), "only the laptop is");
        Ok(())
    }

    #[test]
    fn completion_to_local_fake_adapter_and_reconciliation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, false)?;
        assert_eq!(stage(&st, &s, &ids)?, 1);
        assert_eq!(stage(&st, &s, &ids)?, 0);
        let id = outstanding(&st.store.conn(), 0)?[0].0;
        let launch = claim(&st, id, |_| Ok(Some(gate(&s, &ids[0]))))?.unwrap();
        let dst = st.store.account(&launch.proposal.account)?;
        // No process or grant. Exercise the actual CLI command builder,
        // then deliver its argv to this in-memory fake only.
        let mut spec = LaunchSpec::chat_seat("fake".into(), dst, root.path().into());
        spec.role = Role::Worker;
        spec.profile = PermissionProfile::ReadOnly;
        spec.model = Some(launch.model);
        spec.effort = Some(launch.effort);
        let argv = backends::plan(&spec).args_str();
        assert!(argv.windows(2).any(|w| w == ["--model", "fixture-claude"]));
        assert!(argv.windows(2).any(|w| w == ["--effort", "high"]));
        assert!(argv.iter().all(|v| v != "--cloud"));
        let t = st.store.create_configured_thread(
            &s.project,
            "Review",
            &launch.proposal.objective(),
            "claude",
            &ids[0],
            None,
            "read_only",
            "user",
            "worker",
            &launch.task,
            &json!({}),
            true,
            false,
        )?;
        st.store
            .conn()
            .execute("UPDATE threads SET generation=1 WHERE id=?", [&t.id])?;
        orchestration::events::begin_spec(&st.store, &t.id, Some(&s.project), Some(1), &spec)?;
        let mut db = st.store.conn();
        let tx = db.transaction()?;
        assert!(!reconcile_in(&tx, &launch.token, &s.task)?);
        assert!(reconcile_in(&tx, &launch.token, &t.id)?);
        assert!(!reconcile_in(&tx, &launch.token, &t.id)?);
        tx.commit()?;
        assert!(outstanding(&db, 0)?.is_empty());
        drop(db);
        drop(st);
        let restarted = open(root.path());
        assert!(claim(&restarted, id, |_| panic!("registered receipt replayed"))?.is_none());
        Ok(())
    }
    #[test]
    fn competing_connections_can_consume_only_one_send_right() -> Result<()> {
        let root = tempfile::tempdir()?;
        let first = open(root.path());
        let (s, ids) = fixture(&first, false)?;
        stage(&first, &s, &ids)?;
        let other = open(root.path());
        let id = outstanding(&first.store.conn(), 0)?[0].0;
        // Interleave two independent preflights at the final gate.
        let mut winner = None;
        let late = claim(&first, id, |_| {
            winner = claim(&other, id, |_| Ok(Some(gate(&s, &ids[0]))))?;
            Ok(Some(gate(&s, &ids[0])))
        })?;
        assert!(late.is_none());
        let rows = outstanding(&first.store.conn(), 0)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].2.as_ref(), Some(&winner.unwrap().token));
        Ok(())
    }

    #[test]
    fn duplicate_and_crash_after_intent_never_replay() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, false)?;
        {
            let mut db = st.store.conn();
            let tx = db.transaction()?;
            assert_eq!(stage_in(&tx, &s, &[gate(&s, &ids[0])])?, 1);
            tx.rollback()?;
            assert!(outstanding(&db, 0)?.is_empty());
        }
        assert_eq!(stage(&st, &s, &ids)?, 1);
        drop(st);
        let st = open(root.path());
        let id = outstanding(&st.store.conn(), 0)?[0].0;
        let intent = claim(&st, id, |_| Ok(Some(gate(&s, &ids[0]))))?.unwrap();
        drop(st);
        let st = open(root.path());
        assert_eq!(stage(&st, &s, &ids[1..])?, 0);
        assert!(claim(&st, id, |_| panic!("replayed intent"))?.is_none());
        let rows = outstanding(&st.store.conn(), 0)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].2.as_ref(), Some(&intent.token));
        Ok(())
    }

    #[test]
    fn repair_is_bounded_idempotent_and_keeps_live_intents() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, false)?;
        stage(&st, &s, &ids)?;
        let id = outstanding(&st.store.conn(), 0)?[0].0;
        let live = claim(&st, id, |_| Ok(Some(gate(&s, &ids[0]))))?.unwrap();
        let review = st.store.create_configured_thread(
            &s.project,
            "Review",
            &live.proposal.objective(),
            "claude",
            &ids[0],
            None,
            "read_only",
            "user",
            "worker",
            &live.task,
            &json!({}),
            true,
            false,
        )?;
        let db = st.store.conn();
        db.execute(
            "UPDATE threads SET created_by=? WHERE id=?",
            [orchestration::review_host::OWNER_REVIEW, &review.id],
        )?;
        // Rows for projects that an older version deleted. Only intents
        // hold capacity. The other phases must not change.
        db.execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
             INSERT INTO review_outbox(project,task,head,version,slot,account,body,phase,token)
             SELECT 'gone',i,head,1,1,account,body,'intent','gone-'||i
             FROM n CROSS JOIN review_outbox WHERE id=?",
            [id],
        )?;
        db.execute_batch(
            "INSERT INTO review_outbox(project,task,head,version,slot,account,body,phase,token,receipt)
             VALUES('gone','pending','h',1,1,'a','{}','pending',NULL,NULL),
                   ('gone','registered','h',1,1,'a','{}','registered','r','r');",
        )?;
        let count = |phase: &str| {
            db.query_row(
                "SELECT count(*) FROM review_outbox WHERE phase=?",
                [phase],
                |r| r.get::<_, i64>(0),
            )
        };
        repair_orphans(&db)?;
        assert_eq!(count("intent")?, 45, "one pass retires at most 256 rows");
        repair_orphans(&db)?;
        assert_eq!(count("intent")?, 1);
        assert_eq!(count("superseded")?, 300);
        assert_eq!((count("pending")?, count("registered")?), (1, 1));
        let before = db.total_changes();
        repair_orphans(&db)?;
        assert_eq!(db.total_changes(), before, "idempotent");
        let token: String = db.query_row(
            "SELECT token FROM review_outbox WHERE phase='intent'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(token, live.token);
        Ok(())
    }

    #[test]
    fn supersession_fences_old_completion_even_without_reviewer() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, false)?;
        let mut bad = s.clone();
        bad.generation = bad.attempt;
        assert!(stage(&st, &bad, &ids).is_err());
        assert_eq!(stage(&st, &s, &ids)?, 1);
        let id = outstanding(&st.store.conn(), 0)?[0].0;
        let fresh = Completion {
            head: "b".repeat(40),
            version: 2,
            ..s.clone()
        };
        assert!(claim(&st, id, |_| {
            assert_eq!(stage(&st, &fresh, &[])?, 0);
            Ok(Some(gate(&s, &ids[0])))
        })?
        .is_none());
        assert!(stage(&st, &s, &ids).is_err());
        assert!(outstanding(&st.store.conn(), 0)?.is_empty());
        assert_eq!(stage(&st, &fresh, &ids)?, 1);
        assert!(claim(&st, id, |_| panic!("superseded"))?.is_none());
        Ok(())
    }

    #[test]
    fn critical_requires_two_distinct_accounts_and_reserves_capacity() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, true)?;
        assert_eq!(stage(&st, &s, &[ids[0].clone(), ids[0].clone()])?, 1);
        assert_eq!(stage(&st, &s, &ids)?, 1);
        let rows = outstanding(&st.store.conn(), 0)?;
        assert_eq!(rows.len(), 2);
        let first = claim(&st, rows[0].0, |_| Ok(Some(gate(&s, &ids[0]))))?.unwrap();
        assert!(claim(&st, rows[1].0, |_| {
            let mut g = gate(&s, &ids[1]);
            g.snapshot["available_slots"] = json!(1);
            Ok(Some(g))
        })?
        .is_none());
        orchestration::ipc::set_state(
            &st,
            json!({"scope":"provider","provider":"claude",
            "policy":{"provider_caps":{"claude":1}}}),
        )?;
        assert!(claim(&st, rows[1].0, |_| Ok(Some(gate(&s, &ids[1])))).is_err());
        orchestration::ipc::set_state(
            &st,
            json!({"scope":"provider","provider":"claude","policy":{}}),
        )?;
        let second = claim(&st, rows[1].0, |_| Ok(Some(gate(&s, &ids[1]))))?.unwrap();
        assert_eq!(first.task["risk"], "critical");
        assert_ne!(first.proposal.account, second.proposal.account);
        assert_eq!(first.proposal.source, second.proposal.source);
        assert_ne!(first.token, second.token);
        Ok(())
    }

    #[test]
    fn changed_destination_head_consent_policy_or_coverage_cannot_claim() -> Result<()> {
        let root = tempfile::tempdir()?;
        let st = open(root.path());
        let (s, ids) = fixture(&st, false)?;
        stage(&st, &s, &ids)?;
        let id = outstanding(&st.store.conn(), 0)?[0].0;
        assert!(claim(&st, id, |_| Ok(None))?.is_none());
        for why in [
            "destination",
            "head",
            "consent",
            "hold",
            "capacity",
            "planner",
            "independence",
            "stale",
            "remote",
        ] {
            let mut g = gate(&s, &ids[0]);
            match why {
                "destination" => g = gate(&s, &ids[1]),
                "head" => g.current.head = "c".repeat(40),
                "consent" => g.consent_current = false,
                "hold" => g.holds_clear = false,
                "capacity" => g.snapshot["available_slots"] = json!(0),
                "planner" => g.planner_ready = false,
                "independence" => g.snapshot["reviewer"]["independent"] = json!(false),
                "stale" => g.snapshot["review_state"] = json!("revoked"),
                _ => g.snapshot["reviewer"]["local"] = json!(false),
            }
            assert!(claim(&st, id, |_| Ok(Some(g)))?.is_none(), "{why}");
        }
        let policy = |p: Value| {
            orchestration::ipc::set_state(
                &st,
                json!({"scope":"provider","provider":"claude","policy":p}),
            )
        };
        policy(json!({"max_parallel":0}))?;
        assert!(claim(&st, id, |_| Ok(Some(gate(&s, &ids[0])))).is_err());
        policy(json!({"model":"other","pinned":true}))?;
        assert!(claim(&st, id, |_| Ok(Some(gate(&s, &ids[0])))).is_err());
        policy(json!({}))?;
        assert!(claim(&st, id, |_| {
            st.store.conn().execute(
                "UPDATE orchestration_subscription SET expires=1 WHERE account=?",
                [&ids[0]],
            )?;
            Ok(Some(gate(&s, &ids[0])))
        })?
        .is_none());
        assert!(claim(&st, id, |_| Ok(Some(gate(&s, &ids[0])))).is_err());
        assert!(outstanding(&st.store.conn(), 0)?[0].2.is_none());
        Ok(())
    }
}
