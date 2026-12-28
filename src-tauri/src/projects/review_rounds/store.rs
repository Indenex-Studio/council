//! Where review rounds, their reports and their findings are kept. Everything a reviewer hands in is
//! saved whole, also when it doesn't count, so that nothing it found is lost.

use super::checklist::Spec;
use super::report::{Finding, Report};
use crate::store::{now_ms, Store};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA: &str = "
CREATE TABLE review_rounds(
    id TEXT PRIMARY KEY,
    reviewer TEXT,
    target TEXT REFERENCES threads(id) ON DELETE CASCADE,
    head TEXT,
    version INTEGER NOT NULL,
    scope TEXT NOT NULL DEFAULT 'full',
    spec TEXT NOT NULL DEFAULT '{}',
    -- version 0 only: when its one verdict without a report was accepted
    used_at INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX review_rounds_reviewer ON review_rounds(reviewer);
CREATE INDEX review_rounds_target ON review_rounds(target);
CREATE TABLE review_reports(
    id TEXT PRIMARY KEY,
    round TEXT,
    reviewer TEXT NOT NULL,
    target TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    head TEXT NOT NULL,
    version INTEGER NOT NULL,
    state TEXT NOT NULL,
    verdict TEXT NOT NULL,
    source TEXT,
    body TEXT NOT NULL,
    report TEXT,
    problems TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    UNIQUE(reviewer, source)
);
CREATE TABLE review_answers(
    decision TEXT PRIMARY KEY REFERENCES decisions(id) ON DELETE CASCADE,
    at INTEGER NOT NULL
);
CREATE TRIGGER review_answered AFTER UPDATE OF answer ON decisions
WHEN OLD.answer IS NULL AND NEW.answer IS NOT NULL
BEGIN
    INSERT OR REPLACE INTO review_answers(decision, at) VALUES(NEW.id, CAST(round((julianday('now')-2440587.5)*86400000) AS INTEGER));
END;
INSERT INTO review_answers(decision, at)
    SELECT d.id, min(k.created_at) FROM decisions d JOIN knowledge k ON k.dedupe='decision:'||d.id WHERE d.answer IS NOT NULL GROUP BY d.id;
CREATE INDEX review_reports_target ON review_reports(target, head);
CREATE TABLE review_findings(
    target TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    n INTEGER NOT NULL,
    reviewer TEXT NOT NULL,
    first_head TEXT NOT NULL,
    head TEXT NOT NULL,
    key TEXT NOT NULL,
    severity TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'open',
    body TEXT NOT NULL,
    report TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(target, n),
    UNIQUE(target, reviewer, first_head, key)
);
-- What each reviewer says about a finding at one commit: still there, or not. `review_findings` holds
-- what follows from all of them.
CREATE TABLE review_opinions(
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    target TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    n INTEGER NOT NULL,
    head TEXT NOT NULL,
    reviewer TEXT NOT NULL,
    there INTEGER NOT NULL,
    severity TEXT,
    body TEXT,
    report TEXT NOT NULL,
    UNIQUE(target, n, head, reviewer)
);
";

/// The first start with reports. Reviews that were under way then were briefed without one, so they
/// finish by the rules they were started under: version 0, each for the one worker it was started
/// on and one commit. A read-only worker that no saved record links to a review gets no exception.
pub(crate) fn init(c: &Connection) -> Result<()> {
    let known: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='review_rounds')", [], |r| r.get(0))?;
    if known {
        return Ok(());
    }
    let tx = c.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)?;
    under_way(&tx)?;
    tx.commit()?;
    Ok(())
}

fn under_way(tx: &Connection) -> Result<()> {
    let now = now_ms();
    let mut q = tx.prepare("SELECT id, project_id, status, kind, task FROM threads WHERE (kind='worker' AND profile='read_only' AND status<>'done') OR kind='reviewer'")?;
    let reviewers = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let actions = tx.table_exists(None, "autopilot_actions")?;
    for (id, project, status, kind, task) in reviewers {
        let at_work = matches!(status.as_str(), "starting" | "working" | "waiting_for_you" | "queued");
        // The worker, and the commit if it was fixed at the start.
        let mut links: Vec<(String, Option<String>)> = vec![];
        if actions {
            let mut q = tx.prepare("SELECT thread_id, sha FROM autopilot_actions WHERE action LIKE 'review:%' AND detail=?1")?;
            links = q.query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        }
        if links.is_empty() {
            let body: Option<String> = tx.query_row("SELECT body FROM orchestration_tasks WHERE id=?1", [&id], |r| r.get(0)).optional()?;
            let of = body.and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok()).and_then(|v| v["review_of"].as_str().map(String::from));
            if let Some(target) = of {
                let head = if actions {
                    tx.query_row("SELECT sha FROM autopilot_actions WHERE thread_id=?1 AND action='review-head' ORDER BY rowid DESC LIMIT 1", [&id], |r| r.get(0)).optional()?
                } else { None };
                links.push((target, head));
            }
        }
        // What it was last told, and when. Its task came first.
        let asked: Option<(String, i64)> = tx.query_row("SELECT text, created_at FROM thread_items WHERE thread_id=?1 AND kind='user' ORDER BY created_at DESC, rowid DESC LIMIT 1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let (text, since) = asked.unwrap_or_else(|| (if kind == "worker" { task } else { String::new() }, 0));
        // The second seat, or a read-only worker the user started: only while it is at work, and
        // only on a worker that message names.
        if links.is_empty() && at_work {
            let mut q = tx.prepare("SELECT id, number FROM threads WHERE project_id=?1 AND id<>?2 AND kind='worker' AND profile<>'read_only'")?;
            let all = q.query_map([&project, &id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            links = all.into_iter().filter(|(t, n)| super::decisions::names(&text, t, *n)).map(|(t, _)| (t, None)).collect();
        }
        for (target, head) in links {
            // It has given its verdict: on that commit, or since it was last told something.
            let answered: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='review' AND json_valid(data) AND json_extract(data,'$.by_thread')=?2
                    AND CASE WHEN ?3 IS NULL THEN created_at>=?4 ELSE json_extract(data,'$.expected_sha')=?3 END)",
                params![target, id, head, since], |r| r.get(0))?
                || (actions && tx.query_row("SELECT EXISTS(SELECT 1 FROM autopilot_actions WHERE thread_id=?1 AND action='blocked:'||?2)", params![target, id], |r| r.get(0))?);
            let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1)", [&target], |r| r.get(0))?;
            if !exists || answered {
                continue;
            }
            tx.execute("INSERT OR IGNORE INTO review_rounds(id,reviewer,target,head,version,created_at) VALUES('legacy:'||?1||':'||?2,?1,?2,?3,0,?4)", params![id, target, head, now])?;
        }
    }
    Ok(())
}

/// The part of a query that finds this reviewer's exception, if it still has one: it ends when the
/// reviewer is given a checklist, and with its first verdict that counts.
const LEGACY: &str = "l.reviewer=?1 AND l.version=0 AND l.used_at IS NULL AND NOT EXISTS(SELECT 1 FROM review_rounds v WHERE v.reviewer=?1 AND v.version>0)";

/// Whether this review began before reports existed, and may still end without one: only on its own
/// worker, and only for its commit. If that wasn't recorded, it is the first one it judges, as long
/// as the worker wasn't given anything new since.
pub fn legacy(store: &Store, reviewer: &str, target: &str, head: &str) -> Result<bool> {
    Ok(store.conn().query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM review_rounds l WHERE {LEGACY} AND l.target=?2 AND (l.head=?3 OR (l.head IS NULL
            AND NOT EXISTS(SELECT 1 FROM thread_items i WHERE i.thread_id=?2 AND i.kind='user' AND i.created_at>l.created_at))))"),
        params![reviewer, target, head], |r| r.get(0),
    )?)
}

/// Whether this reviewer may still finish without a report, whatever it judges.
pub fn is_legacy(store: &Store, reviewer: &str) -> bool {
    store.conn().query_row(&format!("SELECT EXISTS(SELECT 1 FROM review_rounds l WHERE {LEGACY})"), [reviewer], |r| r.get(0)).unwrap_or(false)
}

/// Take the exception for this verdict. False when it is gone: it is good for one.
pub fn use_legacy(store: &Store, reviewer: &str, target: &str, head: &str) -> Result<bool> {
    if !legacy(store, reviewer, target, head)? {
        return Ok(false);
    }
    Ok(store.conn().execute("UPDATE review_rounds SET head=?3, used_at=?4 WHERE reviewer=?1 AND target=?2 AND version=0 AND used_at IS NULL", params![reviewer, target, head, now_ms()])? > 0)
}

/// The verdict couldn't be recorded after all.
pub fn return_legacy(store: &Store, reviewer: &str, target: &str, head: &str) -> Result<()> {
    store.conn().execute("UPDATE review_rounds SET used_at=NULL WHERE reviewer=?1 AND target=?2 AND head=?3 AND version=0", params![reviewer, target, head])?;
    Ok(())
}

/// When the user answered each question. A question's own time is when it was asked.
pub fn answered(store: &Store) -> Result<std::collections::HashMap<String, i64>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT decision, at FROM review_answers")?;
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone)]
pub struct Round {
    pub id: String,
    pub spec: Spec,
}

pub fn add_round(store: &Store, id: &str, reviewer: Option<&str>, target: &str, spec: &Spec) -> Result<()> {
    store.conn().execute(
        "INSERT INTO review_rounds(id,reviewer,target,head,version,spec,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![id, reviewer, target, spec.head, super::report::VERSION, serde_json::to_string(spec)?, now_ms()],
    )?;
    Ok(())
}

pub fn save_spec(store: &Store, round: &Round) -> Result<()> {
    store.conn().execute("UPDATE review_rounds SET spec=?2 WHERE id=?1", params![round.id, serde_json::to_string(&round.spec)?])?;
    Ok(())
}

/// Every file the reviewed commits of this job changed.
pub fn files_of(store: &Store, target: &str) -> Result<std::collections::BTreeSet<String>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT spec FROM review_rounds WHERE target=?1 AND spec IS NOT NULL")?;
    let all = q.query_map([target], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(all.iter().filter_map(|s| serde_json::from_str::<Spec>(s).ok()).filter_map(|s| s.files).flatten().collect())
}

/// The reviewer's round for this commit. A round is written before its reviewer exists, so the
/// first time it is found by the id at the end of the reviewer's task.
pub fn round_of(store: &Store, reviewer: &str, token: Option<&str>, target: &str, head: &str) -> Result<Option<Round>> {
    let c = store.conn();
    if let Some(token) = token {
        c.execute("UPDATE review_rounds SET reviewer=?2 WHERE id=?1 AND reviewer IS NULL AND target=?3 AND version>0", params![token, reviewer, target])?;
    }
    let row: Option<(String, String)> = c.query_row(
        "SELECT id, spec FROM review_rounds WHERE reviewer=?1 AND target=?2 AND head=?3 AND version>0 ORDER BY created_at DESC, rowid DESC LIMIT 1",
        params![reviewer, target, head], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    row.map(|(id, spec)| Ok(Round { id, spec: serde_json::from_str(&spec).context("Unreadable review checklist")? })).transpose()
}

/// What a reviewer handed in, before it is known to count.
pub struct New<'a> {
    pub round: Option<&'a str>,
    pub reviewer: &'a str,
    pub target: &'a str,
    pub head: &'a str,
    /// complete, incomplete, or refused (for another commit than the current one)
    pub state: &'a str,
    pub verdict: &'a str,
    /// The message it came from. The same message is saved once.
    pub source: Option<&'a str>,
    pub body: &'a str,
    pub report: Option<&'a Report>,
    pub problems: &'a [String],
}

/// Save a report. One that counts also gives each finding its `R` number, in the same transaction.
/// Returns the report's id and those numbers, in the order of the findings.
pub fn save(store: &Store, n: &New) -> Result<(String, Vec<i64>)> {
    let c = store.conn();
    let tx = c.unchecked_transaction()?;
    let now = now_ms();
    let before: Option<String> = match n.source {
        Some(s) => tx.query_row("SELECT id FROM review_reports WHERE reviewer=?1 AND source=?2", params![n.reviewer, s], |r| r.get(0)).optional()?,
        None => None,
    };
    let id = before.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    tx.execute(
        "INSERT INTO review_reports(id,round,reviewer,target,head,version,state,verdict,source,body,report,problems,created_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(id) DO UPDATE SET round=excluded.round, head=excluded.head, state=excluded.state, problems=excluded.problems, report=excluded.report",
        params![id, n.round, n.reviewer, n.target, n.head, super::report::VERSION, n.state, n.verdict, n.source, n.body,
            n.report.map(serde_json::to_string).transpose()?, serde_json::to_string(n.problems)?, now],
    )?;
    let mut numbers = vec![];
    // Only a report that counts says anything about the job's findings. What another one saw stays in
    // that report.
    if let Some(r) = n.report.filter(|_| n.state == "complete") {
        // Nobody could look at these, so nothing about them changes, whatever the verdict.
        let blocked = r.blocked_findings();
        for f in &r.findings {
            let k = number(&tx, n, f, &id, now)?;
            anyhow::ensure!(!blocked.contains(&k), "R{k} is marked blocked and reported as well");
            anyhow::ensure!(!numbers.contains(&k), "Two findings of one report are R{k}");
            numbers.push(k);
        }
        // An earlier finding that was looked at and not reported again, and what this reviewer said
        // about this commit before and doesn't say any more.
        let mut gone: std::collections::BTreeSet<i64> = r.checks.iter().filter_map(|e| super::report::r_number(&e.id)).collect();
        gone.extend(own(&tx, n.reviewer, n.target, n.head)?.into_iter().map(|k| k.n));
        for k in gone.into_iter().filter(|k| !numbers.contains(k) && !blocked.contains(k)) {
            opinion(&tx, n, k, None, &id, now)?;
        }
    }
    tx.commit()?;
    Ok((id, numbers))
}

/// Write down what this reviewer says about a finding, and what follows for it: a reviewer's word
/// changes only that reviewer's own, so the order in which they hand in makes no difference.
fn opinion(tx: &Connection, n: &New, k: i64, there: Option<&Finding>, report: &str, now: i64) -> Result<()> {
    let known: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM review_findings WHERE target=?1 AND n=?2)", params![n.target, k], |r| r.get(0))?;
    if !known {
        return Ok(());
    }
    tx.execute("INSERT OR REPLACE INTO review_opinions(target,n,head,reviewer,there,severity,body,report) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![n.target, k, n.head, n.reviewer, there.is_some(), there.map(|f| &f.severity), there.map(serde_json::to_string).transpose()?, report])?;
    if let Some(f) = stands(tx, n.target, k, None)? {
        tx.execute("UPDATE review_findings SET head=?3, severity=?4, state=?5, body=?6, updated_at=?7 WHERE target=?1 AND n=?2",
            params![n.target, k, f.head, f.finding.severity, if f.open { "open" } else { "closed" }, serde_json::to_string(&f.finding)?, now])?;
    } else {
        // Nobody says so any more, at any commit. Its text stays.
        tx.execute("UPDATE review_findings SET state='closed', updated_at=?3 WHERE target=?1 AND n=?2", params![n.target, k, now])?;
    }
    Ok(())
}

/// Where a finding stands by the newest commit it was judged at, leaving `without` out: there as long
/// as one reviewer of that commit says so, and blocking as long as one of those does.
fn stands(c: &Connection, target: &str, n: i64, without: Option<&str>) -> Result<Option<Known>> {
    let head: Option<String> = c.query_row("SELECT head FROM review_opinions WHERE target=?1 AND n=?2 AND head IS NOT ?3 ORDER BY seq DESC LIMIT 1", params![target, n, without], |r| r.get(0)).optional()?;
    let Some(head) = head else { return Ok(None) };
    let row: Option<(String, bool)> = c.query_row(
        "SELECT o.body, o.head=?3 FROM review_opinions o JOIN review_findings f ON f.target=o.target AND f.n=o.n WHERE o.target=?1 AND o.n=?2 AND o.there AND o.head IS NOT ?4
         ORDER BY o.head=?3 DESC, CASE WHEN o.head=?3 THEN 0 ELSE -o.seq END, o.severity='follow_up', o.reviewer<>f.reviewer, o.reviewer LIMIT 1",
        params![target, n, head, without], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    row.map(|(body, open)| Ok(Known { n, head: head.clone(), open, finding: serde_json::from_str(&body)? })).transpose()
}

/// What was still open before anyone judged this commit. It is the same for each of its reviewers,
/// whoever is first, and tells none of them what another said.
pub fn open_before(store: &Store, target: &str, head: &str) -> Result<Vec<Known>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT n FROM review_findings WHERE target=?1 ORDER BY n")?;
    let all = q.query_map([target], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut out = vec![];
    for n in all {
        out.extend(stands(&c, target, n, Some(head))?.filter(|k| k.open));
    }
    Ok(out)
}

/// What this reviewer itself last said is there at this commit.
fn own(c: &Connection, reviewer: &str, target: &str, head: &str) -> Result<Vec<Known>> {
    let mut q = c.prepare("SELECT n, body FROM review_opinions WHERE target=?1 AND reviewer=?2 AND head=?3 AND there ORDER BY n")?;
    let rows = q.query_map([target, reviewer, head], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(|(n, body)| Ok(Known { n, head: head.into(), open: true, finding: serde_json::from_str(&body)? })).collect()
}

pub fn own_open(store: &Store, reviewer: &str, target: &str, head: &str) -> Result<Vec<Known>> {
    own(&store.conn(), reviewer, target, head)
}

/// The findings of a report that have a number already, by their place in it, whatever id they use.
pub fn numbered(store: &Store, reviewer: &str, target: &str, head: &str, r: &Report) -> Result<Vec<(usize, i64)>> {
    let c = store.conn();
    let mut out = vec![];
    for (i, f) in r.findings.iter().enumerate() {
        out.extend(has_number(&c, reviewer, target, head, f)?.map(|n| (i, n)));
    }
    Ok(out)
}

/// The number a finding already has, by its `R` number or as this reviewer's own at this commit.
fn has_number(c: &Connection, reviewer: &str, target: &str, head: &str, f: &Finding) -> Result<Option<i64>> {
    Ok(match f.known() {
        Some(k) => c.query_row("SELECT n FROM review_findings WHERE target=?1 AND n=?2", params![target, k], |r| r.get(0)).optional()?,
        None => c.query_row("SELECT n FROM review_findings WHERE target=?1 AND reviewer=?2 AND first_head=?3 AND key=?4", params![target, reviewer, head, f.id.trim()], |r| r.get(0)).optional()?,
    })
}

/// Findings of one report that are the same finding of the job under two ids.
pub fn doubled(store: &Store, reviewer: &str, target: &str, head: &str, r: &Report) -> Result<Vec<String>> {
    let c = store.conn();
    let mut seen: std::collections::BTreeMap<i64, Vec<&str>> = Default::default();
    for f in &r.findings {
        if let Some(n) = has_number(&c, reviewer, target, head, f)? {
            seen.entry(n).or_default().push(f.id.trim());
        }
    }
    Ok(seen.into_iter().filter(|(_, ids)| ids.len() > 1).map(|(n, ids)| format!("{} are the same finding, R{n}. Report it once, and give another problem an id you haven't used on this commit.", ids.join(" and "))).collect())
}

fn number(tx: &Connection, n: &New, f: &Finding, report: &str, now: i64) -> Result<i64> {
    let body = serde_json::to_string(f)?;
    let known = has_number(tx, n.reviewer, n.target, n.head, f)?;
    if let Some(k) = known {
        opinion(tx, n, k, Some(f), report, now)?;
        return Ok(k);
    }
    let k: i64 = tx.query_row("SELECT COALESCE(MAX(n),0)+1 FROM review_findings WHERE target=?1", [n.target], |r| r.get(0))?;
    tx.execute(
        "INSERT INTO review_findings(target,n,reviewer,first_head,head,key,severity,body,report,created_at,updated_at) VALUES(?1,?2,?3,?4,?4,?5,?6,?7,?8,?9,?9)",
        params![n.target, k, n.reviewer, n.head, f.id.trim(), f.severity, body, report, now],
    )?;
    opinion(tx, n, k, Some(f), report, now)?;
    Ok(k)
}

#[derive(Debug, Clone)]
pub struct Known {
    pub n: i64,
    pub head: String,
    pub open: bool,
    pub finding: Finding,
}

/// The numbers of the findings this report says are there.
pub fn numbers(store: &Store, report: &str) -> Result<Vec<i64>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT n FROM review_opinions WHERE report=?1 AND there")?;
    let rows = q.query_map([report], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The blocking findings that stand in the way of this commit, whoever passed it: what a reviewer of this
/// very commit says is there, also when a later commit settled it and the branch went back since, and
/// what is still open from another commit because no complete review has looked at it here.
pub fn standing(store: &Store, target: &str, head: &str) -> Result<Vec<i64>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT n FROM review_opinions WHERE target=?1 AND head=?2 AND there AND severity IS NOT 'follow_up'
         UNION SELECT n FROM review_findings WHERE target=?1 AND state='open' AND severity<>'follow_up' ORDER BY 1")?;
    let rows = q.query_map([target, head], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every finding of this job, by number.
pub fn findings(store: &Store, target: &str) -> Result<Vec<Known>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT n, head, state, body FROM review_findings WHERE target=?1 ORDER BY n")?;
    let rows = q.query_map([target], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
    rows.map(|r| {
        let (n, head, state, body) = r?;
        Ok(Known { n, head, open: state == "open", finding: serde_json::from_str(&body)? })
    }).collect()
}

#[derive(Debug, Clone)]
pub struct Saved {
    pub id: String,
    pub reviewer: String,
    pub head: String,
    pub state: String,
    pub verdict: String,
    pub body: String,
    pub report: Option<Report>,
    pub problems: Vec<String>,
    pub at: i64,
}

/// Every report on this worker, oldest first.
pub fn reports(store: &Store, target: &str) -> Result<Vec<Saved>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT id, reviewer, head, state, verdict, body, report, problems, created_at FROM review_reports WHERE target=?1 ORDER BY created_at, rowid")?;
    let rows = q.query_map([target], |r| {
        Ok(Saved {
            id: r.get(0)?, reviewer: r.get(1)?, head: r.get(2)?, state: r.get(3)?, verdict: r.get(4)?, body: r.get(5)?,
            report: r.get::<_, Option<String>>(6)?.and_then(|s| serde_json::from_str(&s).ok()),
            problems: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(), at: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// What still kept this reviewer's newest report from counting, if it handed in one that didn't.
pub fn still_wrong(store: &Store, reviewer: &str) -> Vec<String> {
    store.conn().query_row("SELECT state, problems FROM review_reports WHERE reviewer=?1 ORDER BY created_at DESC, rowid DESC LIMIT 1", [reviewer], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .ok().filter(|(state, _)| state == "incomplete").and_then(|(_, p)| serde_json::from_str(&p).ok()).unwrap_or_default()
}
