//! Inert local proof checker. No registration, migration, transport or ticket creation.
//!
//! Host contract for a future integration after T208:
//! * Capture before asking the owner. Keep that exact Snapshot across confirmation.
//!   At verified draft publication, seal it in the publication transaction and
//!   store the returned text alongside the existing ticket in a nullable proof
//!   column. Never seal an existing legacy ticket or refresh a spent ticket.
//! * Pass the exact pending proof selected before remote preflight to consume.
//!   Only a successful commit spends it. Never hold SQLite locks across I/O.
//! * The host owns owner authorization, current local/remote head verification,
//!   GitHub protections and readiness, and restore/recovery replay protection.
//!   Treat proof text as private local data (it includes task and session
//!   metadata). Never log it, export it or accept it from a client as authority.
//!   On upgrade expire unbound tickets after preserving recovery evidence.

use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct Revision {
    pub project: String,
    pub worker: String,
    pub repo: String,
    pub base: String,
    pub branch: String,
    pub sha: String,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Off,
    Prefer,
    Require,
}

#[derive(PartialEq, Serialize)]
pub(crate) enum Visual {
    NotRequired,
    Approved {
        item: String,
        decision: String,
        images: Vec<String>,
    },
}

pub(crate) struct Policy {
    pub critical: bool,
    pub worker_mode: Mode,
    // Every effective vote selected by the host, paired with the reviewer's mode.
    // A vector lets us reject duplicate identities before canonicalizing the set.
    pub votes: Vec<(String, Mode)>,
    pub visual: Visual,
}

/// Trusted read-only adapter. Use only the supplied transaction, never a cached
/// decision, MCP input or a Store method that would reacquire its mutex.
/// Apply T208's reservation/publication checks, planner criticality, effective
/// review_mode on both sides, eligible_reviewer and critical_verdicts (including
/// outstanding failures and rewind barriers). Return actual verdict IDs, never
/// just a count. Verify current visual decisions with signoff::verify_approval.
/// Missing facts, unrecognized policy or unverifiable provenance must return Err.
/// T208 can allow a reviewer without an explicit review_of. Only the host
/// can attest that absence was permitted. Bind absence separately from any
/// explicit assignment. Never synthesize a verdict for a historical review.
pub(crate) trait Host {
    fn inspect(&self, tx: &Transaction<'_>, revision: &Revision) -> Result<Policy>;
}

// Bind the entire persisted assignment, not only review_of. Keep the original
// bytes so absent, empty and revised task metadata remain distinguishable.
#[derive(PartialEq, Serialize)]
struct Assignment {
    thread: String,
    generation: i64,
    account: String,
    provider: String,
    role: String,
    profile: String,
    cloud: bool,
    session: Option<String>,
    task: String,
    facts: Option<String>,
    attempts: Option<i64>,
    model: Option<String>,
    worktree: Option<String>,
    checkout: Option<String>,
    cloud_env: Option<String>,
    issue: Option<i64>,
    visual: bool,
}

fn assignment(tx: &Transaction<'_>, project: &str, id: &str) -> Result<Assignment> {
    let a = tx
        .query_row(
            "SELECT t.id,t.generation,t.account_id,t.backend,t.kind,t.profile,t.cloud,
                t.session_id,t.task,f.body,f.attempts,t.model,t.worktree_path,
                t.reserved_path,t.cloud_env,t.issue,t.visual
         FROM threads t JOIN accounts a ON a.id=t.account_id AND a.kind=t.backend
         LEFT JOIN orchestration_tasks f ON f.id=t.id
         WHERE t.id=? AND t.project_id=? AND t.cloud IN (0,1) AND t.visual IN (0,1)",
            params![id, project],
            |r| {
                Ok(Assignment {
                    thread: r.get(0)?,
                    generation: r.get(1)?,
                    account: r.get(2)?,
                    provider: r.get(3)?,
                    role: r.get(4)?,
                    profile: r.get(5)?,
                    cloud: r.get(6)?,
                    session: r.get(7)?,
                    task: r.get(8)?,
                    facts: r.get(9)?,
                    attempts: r.get(10)?,
                    model: r.get(11)?,
                    worktree: r.get(12)?,
                    checkout: r.get(13)?,
                    cloud_env: r.get(14)?,
                    issue: r.get(15)?,
                    visual: r.get(16)?,
                })
            },
        )
        .context("Missing assignment or account/provider mismatch")?;
    ensure!(
        a.generation >= 0
            && !a.account.trim().is_empty()
            && !a.thread.trim().is_empty()
            && matches!(a.provider.as_str(), "claude" | "codex")
            && !a.task.trim().is_empty(),
        "Unknown assignment"
    );
    if let Some(raw) = &a.facts {
        ensure!(
            serde_json::from_str::<serde_json::Value>(raw)?.is_object()
                && a.attempts.is_some_and(|n| n >= 0),
            "Invalid task facts"
        );
    }
    Ok(a)
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Verdict {
    by_thread: String,
    by_account: String,
    by_backend: String,
    branch: String,
    commit: String,
    expected_sha: String,
    passed: bool,
    // Revoked records have an additional invalidated field and cannot decode.
}

#[derive(PartialEq, Serialize)]
struct Vote {
    verdict: Verdict,
    reviewer: Assignment,
    mode: Mode,
}

#[derive(PartialEq, Serialize)]
pub(crate) struct Snapshot {
    revision: Revision,
    epoch: String,
    author: Assignment,
    critical: bool,
    worker_mode: Mode,
    latest: String,
    // Stable order independent of the order in which the host returns votes.
    votes: BTreeMap<String, Vote>,
    visual: Visual,
}

fn verify_votes(
    tx: &Transaction<'_>,
    rev: &Revision,
    author: &Assignment,
    policy: &Policy,
) -> Result<(String, BTreeMap<String, Vote>)> {
    let mut wanted = BTreeMap::new();
    for (id, mode) in &policy.votes {
        ensure!(
            !id.trim().is_empty() && wanted.insert(id.as_str(), *mode).is_none(),
            "Missing or duplicate review item"
        );
    }
    ensure!(
        wanted.len() >= if policy.critical { 2 } else { 1 },
        "Insufficient reviews"
    );
    let mut votes = BTreeMap::new();
    let mut threads = BTreeSet::new();
    let mut accounts = BTreeSet::new();
    let mut latest = None;
    let mut query = tx.prepare(
        "SELECT id,status,data FROM thread_items WHERE thread_id=? AND kind='review'
         ORDER BY rowid DESC",
    )?;
    let mut rows = query.query([&rev.worker])?;
    // Walk only to the oldest selected vote. Even an unselected newer vote
    // consumes its account and thread, and a revision boundary ends validity.
    while !wanted.is_empty() {
        let row = rows.next()?.context("Missing confirmed review")?;
        let id: String = row.get(0)?;
        if latest.is_none() {
            ensure!(
                wanted.contains_key(id.as_str()),
                "Latest review was superseded"
            );
            latest = Some(id.clone());
        }
        let v: Verdict = serde_json::from_str(&row.get::<_, String>(2)?)
            .context("Unknown or invalidated review")?;
        ensure!(
            v.branch == rev.branch && v.commit == rev.sha && v.expected_sha == rev.sha,
            "Review revision changed"
        );
        let fresh_thread = threads.insert(v.by_thread.clone());
        let fresh_account = accounts.insert(v.by_account.clone());
        let Some(mode) = wanted.remove(id.as_str()) else {
            continue;
        };
        ensure!(
            fresh_thread && fresh_account && v.passed && row.get::<_, String>(1)? == "passed",
            "Superseded, duplicate or revoked review"
        );
        let reviewer = assignment(tx, &rev.project, &v.by_thread)?;
        ensure!(
            reviewer.account == v.by_account
                && reviewer.provider == v.by_backend
                && reviewer.thread != author.thread,
            "Reviewer identity changed"
        );
        if policy.critical {
            ensure!(
                reviewer.account != author.account
                    && !reviewer.cloud
                    && reviewer.profile == "read_only"
                    && matches!(reviewer.role.as_str(), "worker" | "reviewer"),
                "Critical reviewer is not independent"
            );
        }
        if let Some(raw) = &reviewer.facts {
            let facts: serde_json::Value = serde_json::from_str(raw)?;
            let facts = facts.as_object().context("Unknown reviewer assignment")?;
            if let Some(target) = facts.get("review_of") {
                ensure!(target == &rev.worker, "Reviewer assigned to another worker");
            }
        }
        ensure!(
            reviewer.provider != author.provider
                || (policy.worker_mode != Mode::Require && mode != Mode::Require),
            "Cross-provider review required"
        );
        votes.insert(
            id,
            Vote {
                verdict: v,
                reviewer,
                mode,
            },
        );
    }
    Ok((latest.context("Missing latest review")?, votes))
}

fn verify_visual(
    tx: &Transaction<'_>,
    rev: &Revision,
    required: bool,
    proof: &Visual,
) -> Result<()> {
    let latest:Option<String> = tx.query_row(
        "SELECT id FROM thread_items WHERE thread_id=? AND kind='signoff' ORDER BY rowid DESC LIMIT 1",
        [&rev.worker],|r|r.get(0)).optional()?;
    let request: Option<String> = tx
        .query_row(
            "SELECT id FROM decisions WHERE signoff_for=? ORDER BY rowid DESC LIMIT 1",
            [&rev.worker],
            |r| r.get(0),
        )
        .optional()?;
    match proof {
        Visual::NotRequired => ensure!(
            !required && latest.is_none() && request.is_none(),
            "Missing current visual proof"
        ),
        Visual::Approved {
            item,
            decision,
            images,
        } => {
            ensure!(
                latest.as_ref() == Some(item)
                    && request.as_ref() == Some(decision)
                    && !item.trim().is_empty()
                    && !decision.trim().is_empty()
                    && !images.is_empty()
                    && images.iter().all(|s| !s.trim().is_empty())
                    && images.iter().collect::<BTreeSet<_>>().len() == images.len(),
                "Visual approval was superseded or incomplete"
            );
            let (data, ids): (String, String) = tx.query_row(
                "SELECT i.data,d.images FROM thread_items i JOIN decisions d ON d.signoff_for=i.thread_id
                 WHERE i.id=? AND d.id=? AND i.status='approved' AND d.project_id=?
                   AND d.answer='Approve' AND d.signoff_sha=? AND d.concept_workspace IS NULL",
                params![item, decision, rev.project, rev.sha],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let data: serde_json::Value = serde_json::from_str(&data)?;
            ensure!(
                data["approved"] == true
                    && data["concept_only"] == false
                    && data["decision"] == *decision
                    && data["branch"] == rev.branch
                    && data["commit"] == rev.sha
                    && data["images"] == serde_json::json!(images)
                    && serde_json::from_str::<Vec<String>>(&ids)? == *images,
                "Visual decision does not cover this revision"
            );
            let mut has_final = false;
            for image in images {
                let kind: String = tx.query_row(
                    "SELECT kind FROM visuals WHERE id=? AND project_id=? AND thread_id=? AND status='approved'",
                    params![image, rev.project, rev.worker],
                    |r| r.get(0),
                )?;
                has_final |= kind == "final";
            }
            ensure!(has_final, "Missing approved final image");
        }
    }
    Ok(())
}

/// Capture inside the host's publication transaction, before owner confirmation.
pub(crate) fn capture(tx: &Transaction<'_>, rev: &Revision, host: &impl Host) -> Result<Snapshot> {
    ensure!(
        !tx.is_autocommit()
            && !rev.project.trim().is_empty()
            && !rev.branch.trim().is_empty()
            && !rev.base.trim().is_empty()
            && rev.base != rev.branch
            && rev.repo.split('/').count() == 2
            && rev
                .repo
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")
                    && !part.starts_with('-')
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
            && rev.sha.len() == 40
            && rev.sha.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
            && rev.sha.bytes().any(|b| b != b'0'),
        "Invalid enrollment target"
    );
    let epoch: String = tx
        .query_row(
            "SELECT c.epoch FROM threads t JOIN projects p ON p.id=t.project_id
           JOIN auto_merge_consent c ON c.project=p.id
         WHERE t.id=? AND p.id=? AND t.kind='worker' AND p.github_repo=?
           AND t.reserved_repo=p.github_repo AND t.reserved_path IS p.repo_path
           AND t.branch=? AND t.base=? AND t.base=coalesce(p.base_branch,'main')
           AND t.visual IN (0,1)",
            params![rev.worker, rev.project, rev.repo, rev.branch, rev.base],
            |r| r.get(0),
        )
        .context("Consent missing or publication target changed")?;
    ensure!(!epoch.trim().is_empty(), "Missing consent epoch");
    let author = assignment(tx, &rev.project, &rev.worker)?;
    let policy = host.inspect(tx, rev)?;
    let (latest, votes) = verify_votes(tx, rev, &author, &policy)?;
    verify_visual(tx, rev, author.visual, &policy.visual)?;
    Ok(Snapshot {
        revision: rev.clone(),
        epoch,
        author,
        critical: policy.critical,
        worker_mode: policy.worker_mode,
        latest,
        votes,
        visual: policy.visual,
    })
}

impl Snapshot {
    // Recompute a canonical, versioned encoding. Never deserialize a ticket
    // into defaults. Any missing, additional or unknown data fails equality.
    fn encode(&self, tx: &Transaction<'_>, url: &str) -> Result<String> {
        let prefix = format!("https://github.com/{}/pull/", self.revision.repo);
        let number = url
            .strip_prefix(&prefix)
            .context("Unexpected PR destination")?;
        ensure!(
            !number.starts_with('0')
                && number.bytes().all(|b| b.is_ascii_digit())
                && number.parse::<u64>().is_ok()
                && tx.query_row(
                    "SELECT pr_url=? FROM threads WHERE id=?",
                    params![url, self.revision.worker],
                    |r| r.get::<_, bool>(0)
                )?,
            "Unexpected draft URL"
        );
        Ok(serde_json::to_string(&(
            "council.enrollment.v1",
            url,
            self,
        ))?)
    }

    /// Called on the original owner-confirmed snapshot after recording the URL
    /// in the same transaction. The host persists this opaque value verbatim.
    pub(crate) fn seal(&self, tx: &Transaction<'_>, url: &str, host: &impl Host) -> Result<String> {
        ensure!(
            capture(tx, &self.revision, host)? == *self,
            "Confirmation changed before publication"
        );
        self.encode(tx, url)
    }
}

/// Read-only revalidation in an existing host transaction. A successful
/// comparison alone never authorizes a submission.
pub(crate) fn validate(
    tx: &Transaction<'_>,
    rev: &Revision,
    url: &str,
    expected: &str,
    host: &impl Host,
) -> Result<()> {
    let live = capture(tx, rev, host)?;
    ensure!(
        live.encode(tx, url)? == expected,
        "Unknown or changed enrollment proof"
    );
    let signoff = match &live.visual {
        Visual::NotRequired => None,
        Visual::Approved { item, .. } => Some(item.as_str()),
    };
    ensure!(
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM auto_merge_draft
         WHERE worker=? AND epoch=? AND url=? AND sha=? AND review=?
           AND signoff IS ? AND attempted=0 AND proof=? COLLATE BINARY)",
            params![
                rev.worker,
                live.epoch,
                url,
                rev.sha,
                live.latest,
                signoff,
                expected
            ],
            |r| r.get::<_, bool>(0)
        )?,
        "Missing, changed or already consumed ticket"
    );
    Ok(())
}

/// Validate against fresh host inputs and spend exactly the selected ticket.
/// Own the immediate transaction so success cannot escape before commit.
/// No external work belongs inside this function or the host callback.
pub(crate) fn consume(
    db: &mut Connection,
    rev: &Revision,
    url: &str,
    expected: &str,
    host: &impl Host,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    validate(&tx, rev, url, expected, host)?;
    let changed = tx.execute(
        "UPDATE auto_merge_draft SET attempted=1
         WHERE worker=? AND proof=? COLLATE BINARY AND attempted=0",
        params![rev.worker, expected],
    )?;
    ensure!(changed == 1, "Ticket could not be consumed");
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URL: &str = "https://github.com/org/demo/pull/7";
    fn revision() -> Revision {
        Revision {
            project: "p".into(),
            worker: "w".into(),
            repo: "org/demo".into(),
            branch: "codex/topic".into(),
            base: "main".into(),
            sha: "a".repeat(40),
        }
    }

    // Only supplies decisions. It deliberately does not catch revoked votes,
    // substitutions or stale sign-offs on behalf of the checker.
    struct FakeHost;
    impl Host for FakeHost {
        fn inspect(&self, tx: &Transaction<'_>, _: &Revision) -> Result<Policy> {
            let (critical, mode, visual): (bool, String, bool) =
                tx.query_row("SELECT critical,mode,visual FROM policy", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            let mut q = tx.prepare("SELECT id,strict FROM selected ORDER BY rowid")?;
            let votes = q
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        if r.get::<_, bool>(1)? {
                            Mode::Require
                        } else {
                            Mode::Prefer
                        },
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Policy {
                critical,
                worker_mode: match mode.as_str() {
                    "off" => Mode::Off,
                    "prefer" => Mode::Prefer,
                    "require" => Mode::Require,
                    _ => anyhow::bail!("unknown policy"),
                },
                votes,
                visual: if visual {
                    Visual::Approved {
                        item: "ok".into(),
                        decision: "d".into(),
                        images: vec!["image".into()],
                    }
                } else {
                    Visual::NotRequired
                },
            })
        }
    }

    fn vote(db: &Connection, id: &str, reviewer: &str) -> Result<()> {
        db.execute(
            "INSERT INTO thread_items VALUES(?,'w','review','passed',?)",
            params![
                id,
                json!({"by_thread":reviewer,"by_account":reviewer,"by_backend":"claude",
              "branch":revision().branch,"commit":revision().sha,"expected_sha":revision().sha,
              "passed":true})
                .to_string()
            ],
        )?;
        Ok(())
    }

    fn init(db: &Connection) -> Result<()> {
        db.execute_batch("
            CREATE TABLE projects(id PRIMARY KEY,github_repo,base_branch,repo_path);
            CREATE TABLE accounts(id PRIMARY KEY,kind);
            CREATE TABLE auto_merge_consent(project PRIMARY KEY,epoch);
            CREATE TABLE auto_merge_draft(worker PRIMARY KEY,epoch,url,sha,review,signoff,attempted,proof TEXT);
            CREATE TABLE orchestration_tasks(id PRIMARY KEY,body,attempts);
            CREATE TABLE threads(id PRIMARY KEY,project_id,kind,account_id,backend,profile,
                generation DEFAULT 1,cloud DEFAULT 0,session_id,task DEFAULT 'task',visual DEFAULT 0,
                reserved_repo,reserved_path,branch,base,pr_url,model,worktree_path,cloud_env,issue);
            CREATE TABLE thread_items(id PRIMARY KEY,thread_id,kind,status,data);
            CREATE TABLE decisions(id PRIMARY KEY,signoff_for,project_id,answer,signoff_sha,images,concept_workspace);
            CREATE TABLE visuals(id PRIMARY KEY,thread_id,project_id,status,kind);
            CREATE TABLE policy(critical,mode,visual);
            CREATE TABLE selected(id,strict);
            INSERT INTO policy VALUES(1,'require',0);
            INSERT INTO selected VALUES('vote1',0),('vote2',0);
            INSERT INTO projects VALUES('p','org/demo','main',NULL);
            INSERT INTO auto_merge_consent VALUES('p','epoch');
            INSERT INTO accounts VALUES('author','codex'),('r1','claude'),('r2','claude'),('r3','claude');
            INSERT INTO threads(id,project_id,kind,account_id,backend,profile,reserved_repo,branch,base)
                VALUES('w','p','worker','author','codex','edit_in_worktree','org/demo','codex/topic','main');
            INSERT INTO threads(id,project_id,kind,account_id,backend,profile)
                SELECT id,'p','worker',id,kind,'read_only' FROM accounts WHERE id!='author';
            INSERT INTO orchestration_tasks SELECT id,json_object('review_of','w','risk','low'),0
                FROM accounts WHERE id!='author';
        ")?;
        vote(db, "vote1", "r1")?;
        vote(db, "vote2", "r2")
    }

    fn add_visual(db: &Connection) -> Result<()> {
        db.execute_batch(
            "UPDATE policy SET visual=1; UPDATE threads SET visual=1 WHERE id='w';
            INSERT INTO visuals VALUES('image','w','p','approved','final');",
        )?;
        db.execute(
            "INSERT INTO decisions VALUES('d','w','p','Approve',?,'[\"image\"]',NULL)",
            [revision().sha],
        )?;
        db.execute(
            "INSERT INTO thread_items VALUES('ok','w','signoff','approved',?)",
            [
                json!({"approved":true,"concept_only":false,"decision":"d","images":["image"],
                "branch":revision().branch,"commit":revision().sha})
                .to_string(),
            ],
        )?;
        Ok(())
    }

    fn issue(db: &mut Connection) -> Result<String> {
        let tx = db.transaction()?;
        let confirmed = capture(&tx, &revision(), &FakeHost)?;
        tx.commit()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("UPDATE threads SET pr_url=? WHERE id='w'", [URL])?;
        let proof = confirmed.seal(&tx, URL, &FakeHost)?;
        tx.execute(
            "INSERT INTO auto_merge_draft SELECT 'w','epoch',?,?,'vote2',
            CASE WHEN visual THEN 'ok' END,0,? FROM policy",
            params![URL, revision().sha, proof],
        )?;
        tx.commit()?;
        Ok(proof)
    }

    fn fixture() -> Result<(Connection, String)> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        let proof = issue(&mut db)?;
        Ok((db, proof))
    }

    fn blocked(db: &mut Connection, proof: &str) -> Result<()> {
        assert!(consume(db, &revision(), URL, proof, &FakeHost).is_err());
        assert_eq!(
            db.query_row("SELECT attempted FROM auto_merge_draft", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn unordered_identity_set_and_one_shot_commit() -> Result<()> {
        let (mut db, proof) = fixture()?;
        db.execute_batch(
            "DELETE FROM selected; INSERT INTO selected VALUES('vote2',0),('vote1',0);",
        )?;
        let tx = db.transaction()?;
        validate(&tx, &revision(), URL, &proof, &FakeHost)?;
        tx.commit()?;
        consume(&mut db, &revision(), URL, &proof, &FakeHost)?;
        assert!(consume(&mut db, &revision(), URL, &proof, &FakeHost).is_err());
        Ok(())
    }

    #[test]
    fn invalidated_second_vote_and_substitutes_are_not_confirmed() -> Result<()> {
        let (mut db, proof) = fixture()?;
        db.execute_batch("UPDATE thread_items SET status='stale' WHERE id='vote1'")?;
        blocked(&mut db, &proof)?;
        // Keep the latest confirmed item and the count. Only the other vote changes.
        db.execute_batch(
            "UPDATE thread_items SET id='replacement',status='passed',
            data=json_set(data,'$.by_thread','r3','$.by_account','r3') WHERE id='vote1';
            UPDATE selected SET id='replacement' WHERE id='vote1'",
        )?;
        blocked(&mut db, &proof)?;
        let (mut db, proof) = fixture()?;
        vote(&db, "again", "r2")?;
        blocked(&mut db, &proof)?;
        db.execute_batch(
            "UPDATE selected SET id='again' WHERE id='vote2';
            UPDATE auto_merge_draft SET review='again'",
        )?;
        blocked(&mut db, &proof)
    }

    #[test]
    fn cannot_rebind_between_confirmation_and_publication() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        let tx = db.transaction()?;
        let before = capture(&tx, &revision(), &FakeHost)?;
        tx.commit()?;
        db.execute_batch(
            "UPDATE orchestration_tasks SET body=json_set(body,'$.risk','high') WHERE id='r1'",
        )?;
        let tx = db.transaction()?;
        tx.execute("UPDATE threads SET pr_url=? WHERE id='w'", [URL])?;
        assert!(before.seal(&tx, URL, &FakeHost).is_err());
        Ok(())
    }

    #[test]
    fn changed_evidence_does_not_spend_ticket() -> Result<()> {
        for sql in [
            "UPDATE thread_items SET data=json_set(data,'$.invalidated',1) WHERE id='vote1'",
            "UPDATE thread_items SET data=json_set(data,'$.passed',0) WHERE id='vote1'",
            "UPDATE thread_items SET data=json_remove(data,'$.by_account') WHERE id='vote1'",
            "UPDATE thread_items SET data=json_set(data,'$.expected_sha','old') WHERE id='vote1'",
            "UPDATE thread_items SET data=json_set(data,'$.branch','moved') WHERE id='vote1'",
            "UPDATE threads SET branch='moved' WHERE id='w'",
            "UPDATE threads SET base='other' WHERE id='w'",
            "UPDATE projects SET github_repo='another/project'",
            "UPDATE threads SET generation=2 WHERE id='r1'",
            "UPDATE threads SET task='different' WHERE id='w'",
            "UPDATE threads SET account_id='r3' WHERE id='r1'",
            "UPDATE accounts SET kind='codex' WHERE id='r1'",
            "UPDATE orchestration_tasks SET body=json_object('review_of','other') WHERE id='r1'",
            "DELETE FROM orchestration_tasks WHERE id='r1'",
            "UPDATE policy SET mode='prefer'",
            "UPDATE policy SET mode='unexpected'",
            "UPDATE policy SET critical=0",
            "UPDATE selected SET strict=1 WHERE id='vote1'",
            "DELETE FROM auto_merge_consent",
            "UPDATE auto_merge_consent SET epoch='new'; UPDATE auto_merge_draft SET epoch='new'",
            "UPDATE auto_merge_draft SET proof=NULL",
            "UPDATE auto_merge_draft SET signoff='unrelated'",
            "INSERT INTO decisions(id,signoff_for) VALUES('pending','w')",
        ] {
            let (mut db, proof) = fixture()?;
            db.execute_batch(sql)?;
            blocked(&mut db, &proof).unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        Ok(())
    }

    #[test]
    fn malformed_legacy_or_future_proof_is_never_upgraded() -> Result<()> {
        let (mut db, proof) = fixture()?;
        for invalid in [
            String::new(),
            "{}".into(),
            proof.replace(".v1", ".v9"),
            format!("{proof} "),
        ] {
            db.execute("UPDATE auto_merge_draft SET proof=?", [&invalid])?;
            blocked(&mut db, &invalid)?;
        }
        Ok(())
    }

    #[test]
    fn enforce_both_modes_and_independent_identities_at_capture() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        db.execute_batch(
            "UPDATE threads SET backend='codex' WHERE id='r1';
            UPDATE accounts SET kind='codex' WHERE id='r1';
            UPDATE thread_items SET data=json_set(data,'$.by_backend','codex') WHERE id='vote1';",
        )?;
        let tx = db.transaction()?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        tx.execute_batch(
            "UPDATE policy SET mode='off'; UPDATE selected SET strict=1 WHERE id='vote1'",
        )?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        tx.execute_batch("UPDATE selected SET strict=0")?;
        capture(&tx, &revision(), &FakeHost)?;
        tx.execute_batch(
            "UPDATE threads SET account_id='author' WHERE id='r1';
            UPDATE thread_items SET data=json_set(data,'$.by_account','author') WHERE id='vote1'",
        )?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        tx.execute_batch("DELETE FROM selected WHERE id='vote1'")?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        tx.execute_batch("UPDATE policy SET critical=0")?;
        capture(&tx, &revision(), &FakeHost)?;
        Ok(())
    }

    #[test]
    fn neither_a_duplicate_account_nor_a_reused_thread_counts_twice() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        init(&db)?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "UPDATE threads SET account_id='r2' WHERE id='r1';
            UPDATE thread_items SET data=json_set(data,'$.by_account','r2') WHERE id='vote1'",
        )?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        tx.execute_batch(
            "UPDATE thread_items SET data=json_set(data,'$.by_thread','r2') WHERE id='vote1'",
        )?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        tx.execute_batch("UPDATE selected SET id='vote2'")?;
        assert!(capture(&tx, &revision(), &FakeHost).is_err());
        Ok(())
    }

    #[test]
    fn current_visual_decision_and_final_are_required() -> Result<()> {
        for sql in [
            "UPDATE decisions SET answer='Reject'",
            "INSERT INTO decisions(id,signoff_for) VALUES('new','w')",
            "UPDATE visuals SET kind='concept'",
            "DELETE FROM visuals",
            "UPDATE visuals SET status='changes'",
            "UPDATE decisions SET images='[]'",
            "UPDATE decisions SET signoff_sha='other'",
            "UPDATE policy SET visual=0",
            "",
        ] {
            let mut db = Connection::open_in_memory()?;
            init(&db)?;
            add_visual(&db)?;
            let proof = issue(&mut db)?;
            if sql.is_empty() {
                consume(&mut db, &revision(), URL, &proof, &FakeHost)?;
            } else {
                db.execute_batch(sql)?;
                blocked(&mut db, &proof)?;
            }
        }
        Ok(())
    }

    #[test]
    fn rollback_and_competing_connections_allow_only_one_commit() -> Result<()> {
        use std::sync::{Arc, Barrier};
        let uri = "file:enrollment_proof_contention?mode=memory&cache=shared";
        let mut db = Connection::open(uri)?;
        init(&db)?;
        let proof = issue(&mut db)?;
        db.execute_batch(
            "CREATE TRIGGER fail AFTER UPDATE ON auto_merge_draft
            BEGIN SELECT raise(ABORT,'synthetic failure'); END;",
        )?;
        blocked(&mut db, &proof)?;
        db.execute_batch("DROP TRIGGER fail")?;
        let barrier = Arc::new(Barrier::new(2));
        let first = Connection::open(uri)?;
        let second = Connection::open(uri)?;
        let attempts = [first, second].map(|mut connection| {
            let start = barrier.clone();
            let proof = proof.clone();
            std::thread::spawn(move || {
                start.wait();
                consume(&mut connection, &revision(), URL, &proof, &FakeHost).is_ok()
            })
        });
        assert_eq!(
            attempts
                .map(|h| h.join().unwrap())
                .into_iter()
                .filter(|ok| *ok)
                .count(),
            1
        );
        assert_eq!(
            db.query_row("SELECT attempted FROM auto_merge_draft", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        assert!(consume(&mut db, &revision(), URL, &proof, &FakeHost).is_err());
        Ok(())
    }
}
