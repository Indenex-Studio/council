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
";

/// The first start with reports. Reviews that were under way then were briefed without one, so
/// they finish by the rules they were started under: version 0, for one commit each. One that is
/// at work now may have judged something else before; one that isn't has finished with its verdict.
pub(crate) fn init(c: &Connection) -> Result<()> {
    let known: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='review_rounds')", [], |r| r.get(0))?;
    if known {
        return Ok(());
    }
    let tx = c.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)?;
    tx.execute(
        "INSERT INTO review_rounds(id,reviewer,version,created_at)
         SELECT 'legacy:'||id, id, 0, ?1 FROM threads
         WHERE (kind='reviewer' OR (kind='worker' AND profile='read_only' AND status<>'done'))
           AND (status IN ('starting','working','waiting_for_you') OR kind='worker' AND id NOT IN (SELECT json_extract(data,'$.by_thread') FROM thread_items
                          WHERE kind='review' AND json_valid(data) AND json_extract(data,'$.by_thread') IS NOT NULL))",
        [now_ms()],
    )?;
    tx.commit()?;
    Ok(())
}

/// Whether this review began before reports existed, and may still end without one: only for the
/// first commit it judges, and only for one worker.
pub fn legacy(store: &Store, reviewer: &str, target: &str, head: &str) -> Result<bool> {
    Ok(store.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM review_rounds WHERE reviewer=?1 AND version=0 AND (head IS NULL OR (head=?3 AND target=?2)))",
        params![reviewer, target, head], |r| r.get(0),
    )?)
}

/// Whether this reviewer may still finish without a report, whatever it judges.
pub fn is_legacy(store: &Store, reviewer: &str) -> bool {
    store.conn().query_row("SELECT EXISTS(SELECT 1 FROM review_rounds WHERE reviewer=?1 AND version=0) AND NOT EXISTS(SELECT 1 FROM review_rounds WHERE reviewer=?1 AND version>0)", [reviewer], |r| r.get(0)).unwrap_or(false)
}

pub fn use_legacy(store: &Store, reviewer: &str, target: &str, head: &str) -> Result<()> {
    store.conn().execute("UPDATE review_rounds SET target=?2, head=?3 WHERE reviewer=?1 AND version=0 AND head IS NULL", params![reviewer, target, head])?;
    Ok(())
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

/// Save a report and give each finding its `R` number, in one transaction. Returns the report's
/// id and the numbers, in the order of the findings (None for one that says nothing).
pub fn save(store: &Store, n: &New) -> Result<(String, Vec<Option<i64>>)> {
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
         ON CONFLICT(id) DO UPDATE SET state=excluded.state, problems=excluded.problems, report=excluded.report",
        params![id, n.round, n.reviewer, n.target, n.head, super::report::VERSION, n.state, n.verdict, n.source, n.body,
            n.report.map(serde_json::to_string).transpose()?, serde_json::to_string(n.problems)?, now],
    )?;
    let mut numbers = vec![];
    if let Some(r) = n.report.filter(|_| n.state != "refused") {
        for f in &r.findings {
            numbers.push(if f.usable() { number(&tx, n, f, &id, now)? } else { None });
        }
        if n.state == "complete" {
            // An earlier finding that was looked at and not reported again is dealt with.
            for e in r.checks.iter().filter(|e| e.status != "blocked") {
                let Some(k) = super::report::r_number(&e.id) else { continue };
                if !numbers.contains(&Some(k)) {
                    tx.execute("UPDATE review_findings SET state='closed', updated_at=?3 WHERE target=?1 AND n=?2", params![n.target, k, now])?;
                }
            }
            // What an unfinished report said about this commit, and this complete one doesn't.
            let kept = serde_json::to_string(&numbers.iter().flatten().collect::<Vec<_>>())?;
            tx.execute(
                "UPDATE review_findings SET state='withdrawn', updated_at=?4
                 WHERE target=?1 AND head=?2 AND severity='blocking' AND state='open' AND n NOT IN (SELECT value FROM json_each(?5))
                   AND (reviewer=?3 OR NOT EXISTS(SELECT 1 FROM review_reports r WHERE r.target=?1 AND r.head=?2 AND r.reviewer=review_findings.reviewer AND r.state='complete'))",
                params![n.target, n.head, n.reviewer, now, kept],
            )?;
        }
    }
    tx.commit()?;
    Ok((id, numbers))
}

fn number(tx: &Connection, n: &New, f: &Finding, report: &str, now: i64) -> Result<Option<i64>> {
    let body = serde_json::to_string(f)?;
    let known: Option<i64> = match f.known() {
        Some(k) => tx.query_row("SELECT n FROM review_findings WHERE target=?1 AND n=?2", params![n.target, k], |r| r.get(0)).optional()?,
        None => None,
    };
    let key = if f.id.trim().is_empty() || f.known().is_some() { f.title.trim().to_lowercase() } else { f.id.trim().to_string() };
    let known = match known {
        Some(k) => Some(k),
        None => tx.query_row("SELECT n FROM review_findings WHERE target=?1 AND reviewer=?2 AND first_head=?3 AND key=?4", params![n.target, n.reviewer, n.head, key], |r| r.get(0)).optional()?,
    };
    if let Some(k) = known {
        tx.execute("UPDATE review_findings SET head=?3, severity=?4, state='open', body=?5, report=?6, updated_at=?7 WHERE target=?1 AND n=?2",
            params![n.target, k, n.head, f.severity, body, report, now])?;
        return Ok(Some(k));
    }
    let k: i64 = tx.query_row("SELECT COALESCE(MAX(n),0)+1 FROM review_findings WHERE target=?1", [n.target], |r| r.get(0))?;
    tx.execute(
        "INSERT INTO review_findings(target,n,reviewer,first_head,head,key,severity,body,report,created_at,updated_at) VALUES(?1,?2,?3,?4,?4,?5,?6,?7,?8,?9,?9)",
        params![n.target, k, n.reviewer, n.head, key, f.severity, body, report, now],
    )?;
    Ok(Some(k))
}

#[derive(Debug, Clone)]
pub struct Known {
    pub n: i64,
    pub reviewer: String,
    pub head: String,
    pub open: bool,
    pub finding: Finding,
}

/// Every finding of this job, by number.
pub fn findings(store: &Store, target: &str) -> Result<Vec<Known>> {
    let c = store.conn();
    let mut q = c.prepare("SELECT n, reviewer, head, state, body FROM review_findings WHERE target=?1 ORDER BY n")?;
    let rows = q.query_map([target], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?;
    rows.map(|r| {
        let (n, reviewer, head, state, body) = r?;
        Ok(Known { n, reviewer, head, open: state == "open", finding: serde_json::from_str(&body)? })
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
