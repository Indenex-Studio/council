//! Notices patterns that keep coming back in a project's own records and advises its coordinator,
//! once, to look into them and write the user a proposal. See docs/improvement-advisories.md.
//!
//! It only detects, explains and compares. Nothing here starts, messages or stops a worker, changes
//! a setting, a prompt or a route, contacts a provider or opens a card, and nothing here reads as
//! approval: each improvement needs the user's own yes to its exact scope and revision.
//!
//! It has no timer and no model. The heartbeat's full pass calls [`pass`] for each project, which
//! reads a bounded page of threads whose timeline changed, and only counts, times, thread numbers
//! and Council's own labels. Titles, messages, summaries and errors are never read into a note.
use super::{coordinator, status::RUNNING, AppState, Thread};
use crate::store::CloudDisconnectCause as Cause;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// What one judgement looks back on. Queue events are kept exactly this long (`throughput`).
const WINDOW: i64 = 14 * DAY;
/// Long enough to measure the time before a change that was applied weeks after its advisory.
const RETAIN: i64 = 42 * DAY;
/// Threads read in one pass, and how often the same one is read again while it changes.
const THREADS: usize = 32;
const REREAD: i64 = HOUR;
/// Newest timeline entries looked at per thread. A longer one is counted as not fully read.
const ITEMS: i64 = 5000;
/// A pattern: this many different workers, out of at least this many, and this share of them.
const MIN_HITS: usize = 3;
const MIN_TOTAL: usize = 5;
const MIN_SHARE: f64 = 0.2;
/// One bad hour is an incident, not a pattern.
const MIN_SPAN: i64 = 12 * HOUR;
/// Older trouble may be over. This also keeps a project that nobody works on from being woken.
const FRESH: i64 = 3 * DAY;
/// Ready and still waiting for this long is a stall. Queue passes run every 30 seconds.
const STALLED: i64 = 30 * MINUTE;
/// A stream lost this close to a restart of Council says nothing about reviews.
const RESTART: i64 = 5 * MINUTE;
/// Work without a new verdict for this long has settled, whatever its last one was.
const SETTLED: i64 = 3 * DAY;
/// Notes a project gets at most: one in this time, whatever it is about.
const QUIET: i64 = DAY;
/// The same pattern is only brought up again after this long, with new cases, and when clearly worse.
const AGAIN: i64 = 14 * DAY;
const WORSE: f64 = 1.5;
/// Comparing with the time after a change takes this much of both.
const AFTER_TOTAL: usize = 10;
const AFTER: i64 = 3 * DAY;
/// Advisories remembered per project.
const KEEP: i64 = 20;
/// Workers named in a note.
const NAMED: usize = 5;

/// The card on which the user confirms that a change was applied: this question and this answer.
const QUESTION: &str = "Improvement IMP-";
const APPLIED: &str = "Applied";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pattern {
    ReviewStreams,
    Corrections,
    QueueStalls,
}

impl Pattern {
    const ALL: [Self; 3] = [Self::ReviewStreams, Self::Corrections, Self::QueueStalls];

    fn key(self) -> &'static str {
        match self {
            Self::ReviewStreams => "review_streams",
            Self::Corrections => "corrections",
            Self::QueueStalls => "queue_stalls",
        }
    }

    fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    fn title(self) -> &'static str {
        match self {
            Self::ReviewStreams => "cloud reviews keep losing their stream",
            Self::Corrections => "work keeps needing repeated corrections",
            Self::QueueStalls => "ready work keeps waiting in the queue",
        }
    }

    /// What `hits` of `total` are.
    fn counted(self) -> &'static str {
        match self {
            Self::ReviewStreams => "Codex cloud reviews lost their live stream at least once",
            Self::Corrections => "reviewed and settled workers failed review at two or more different commits",
            Self::QueueStalls => "queued workers waited 30 minutes or more after passing every start check",
        }
    }

    fn unknown(self) -> &'static str {
        match self {
            Self::ReviewStreams => "why the streams were lost. The labels are what Council saw of its local stream, not what happened at the provider. Claude web reviews have no stream, so they aren't in these counts.",
            Self::Corrections => "whether the briefs, the work, the reviewers or plain difficulty caused this. A commit that also passed a review isn't counted, nor is a review that was blocked by its environment.",
            Self::QueueStalls => "why they weren't started. Time on hold, behind a prerequisite or without a free slot isn't counted. Stalls that Council wasn't open for, or that began before a restart, are missing.",
        }
    }

    fn look(self) -> &'static str {
        match self {
            Self::ReviewStreams => "compare the length, account and time of day of these reviews with those that kept their stream. Possible directions: shorter review briefs, or another place to run long ones",
            Self::Corrections => "compare the findings of the failed reviews and the briefs. Possible directions: a missing acceptance check in briefs, smaller tasks, or an unclear review rule",
            Self::QueueStalls => "compare with queue_throughput and waiting_for on workers that are still queued. Possible directions: a start step that keeps failing quietly, or a check that is too slow",
        }
    }
}

/// One worker or review that shows the pattern.
#[derive(Clone, Debug, PartialEq)]
struct Hit {
    number: i64,
    at: i64,
    /// Council's label for a lost stream.
    cause: Option<String>,
    /// Whether that review still gave a verdict.
    verdict: bool,
    /// The worker it reviewed.
    subject: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Measure {
    from: i64,
    to: i64,
    /// Oldest first.
    hits: Vec<Hit>,
    total: usize,
    /// Lost streams with a known other reason.
    unrelated: usize,
    /// Threads whose records couldn't be read, or not in full.
    unread: usize,
}

fn share(hits: usize, total: usize) -> f64 {
    if total == 0 { 0.0 } else { hits as f64 / total as f64 }
}

impl Measure {
    fn share(&self) -> f64 {
        share(self.hits.len(), self.total)
    }

    /// Whether these are enough separate, recent cases to call it a pattern.
    fn recurs(&self, pattern: Pattern, now: i64) -> bool {
        let (Some(first), Some(last)) = (self.hits.iter().map(|h| h.at).min(), self.hits.iter().map(|h| h.at).max()) else { return false };
        // Several lost reviews of one worker are one problem.
        let subjects = self.hits.iter().map(|h| h.subject.as_deref()).collect::<HashSet<_>>().len();
        self.hits.len() >= MIN_HITS
            && self.total >= MIN_TOTAL
            && self.share() >= MIN_SHARE
            && last - first >= MIN_SPAN
            && now - last <= FRESH
            && (pattern != Pattern::ReviewStreams || subjects >= 2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Unknown,
    Improved,
    Unclear,
    Regression,
}

impl Outcome {
    fn key(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Improved => "improved",
            Self::Unclear => "no_clear_change",
            Self::Regression => "regression",
        }
    }
}

/// Compare the same count before and after a change. A difference that chance alone often makes
/// (below about 90% for two shares) is no clear change.
fn compare(before: (usize, usize), after: (usize, usize), elapsed: i64) -> Outcome {
    if before.1 < MIN_TOTAL || after.1 < AFTER_TOTAL || elapsed < AFTER {
        return Outcome::Unknown;
    }
    let (n, m) = (before.1 as f64, after.1 as f64);
    let pooled = (before.0 + after.0) as f64 / (n + m);
    let noise = (pooled * (1.0 - pooled) * (1.0 / n + 1.0 / m)).sqrt();
    let change = share(after.0, after.1) - share(before.0, before.1);
    if change.abs() <= 1.64 * noise {
        Outcome::Unclear
    } else if change > 0.0 {
        Outcome::Regression
    } else {
        Outcome::Improved
    }
}

struct Advisory {
    id: i64,
    pattern: Pattern,
    sent_at: i64,
    hits: usize,
    total: usize,
    /// The user's card that confirmed the change, what they named, and when Council read it.
    applied: Option<(String, String, i64)>,
    before: (usize, usize),
    told: Option<String>,
}

fn init(c: &Connection, now: i64) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS improvement_facts(
            thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT NOT NULL, rev INTEGER NOT NULL, status TEXT NOT NULL, checked_at INTEGER NOT NULL,
            pattern TEXT NOT NULL, at INTEGER NOT NULL, last_at INTEGER NOT NULL, settled INTEGER NOT NULL,
            hit_at INTEGER, cause TEXT, verdict INTEGER NOT NULL, subject TEXT,
            unrelated INTEGER NOT NULL, unread INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS improvement_facts_project ON improvement_facts(project, pattern, at);
         CREATE TABLE IF NOT EXISTS improvement_stalls(
            thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, generation INTEGER NOT NULL,
            project TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(thread, generation));
         CREATE TABLE IF NOT EXISTS improvement_since(one INTEGER PRIMARY KEY CHECK(one=1), at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS improvement_advisories(
            id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            pattern TEXT NOT NULL, sent_at INTEGER NOT NULL, hits INTEGER NOT NULL, total INTEGER NOT NULL,
            card TEXT, revision TEXT, applied_at INTEGER, before_hits INTEGER, before_total INTEGER,
            told TEXT, told_at INTEGER);
         CREATE INDEX IF NOT EXISTS improvement_advisories_project ON improvement_advisories(project, id);",
    )?;
    // Stalls are only known from here on.
    if !c.query_row("SELECT EXISTS(SELECT 1 FROM improvement_since)", [], |r| r.get::<_, bool>(0))? {
        c.execute("INSERT INTO improvement_since VALUES(1, ?1)", [now])?;
    }
    Ok(())
}

/// What one thread's records say. `pattern` is empty when it belongs to no count (yet).
#[derive(Default)]
struct Fact {
    pattern: &'static str,
    at: i64,
    last_at: i64,
    settled: bool,
    hit_at: Option<i64>,
    cause: Option<String>,
    verdict: bool,
    subject: Option<String>,
    unrelated: bool,
    unread: bool,
}

struct Row {
    id: String,
    status: String,
    rev: i64,
    codex_cloud: bool,
    started: Option<i64>,
    facts: Option<String>,
}

type Entry = (Option<String>, i64);

/// A thread's entries of one kind, oldest first, among its newest [`ITEMS`].
fn entries(c: &Connection, thread: &str, which: &str) -> Result<Vec<Entry>> {
    let sql = format!(
        "SELECT i.data, i.created_at FROM
            (SELECT rowid AS r, kind, ref FROM thread_items WHERE thread_id=?1 ORDER BY rowid DESC LIMIT ?2) n
         JOIN thread_items i ON i.rowid=n.r WHERE {which} ORDER BY n.r"
    );
    let rows = c.prepare(&sql)?.query_map(params![thread, ITEMS], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn near_restart(c: &Connection, at: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM throughput_events WHERE at BETWEEN ?1 AND ?2 AND kind='restart')",
        [at - RESTART, at + RESTART],
        |r| r.get(0),
    )?)
}

fn read(c: &Connection, project: &str, t: &Row) -> Result<Fact> {
    let mut f = Fact {
        unread: c.query_row("SELECT count(*) FROM (SELECT 1 FROM thread_items WHERE thread_id=?1 LIMIT ?2)", params![t.id, ITEMS + 1], |r| r.get::<_, i64>(0))? > ITEMS,
        ..Default::default()
    };
    let facts = match t.facts.as_deref().map(serde_json::from_str::<Value>) {
        Some(Err(_)) => {
            // It may be a review or work: in neither count, but said.
            f.unread = true;
            f.at = t.started.unwrap_or_default();
            return Ok(f);
        }
        Some(Ok(v)) => v,
        None => Value::Null,
    };
    if let Some(target) = facts["review_of"].as_str() {
        stream(c, project, t, target, &mut f)?;
    } else if facts["task_kind"] != "review" {
        corrections(c, t, &mut f)?;
    }
    Ok(f)
}

/// A Codex cloud review and whether Council lost its stream.
fn stream(c: &Connection, project: &str, t: &Row, target: &str, f: &mut Fact) -> Result<()> {
    let Some(started) = t.started.filter(|_| t.codex_cloud) else { return Ok(()) };
    for (data, created) in entries(c, &t.id, "n.kind='system' AND n.ref LIKE 'disconnect-%'")? {
        let data: Value = data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
        let lost = &data["disconnect"];
        let Ok(cause) = serde_json::from_value::<Cause>(lost["cause"].clone()) else {
            f.unread = true;
            continue;
        };
        let at = lost["at"].as_i64().filter(|at| (started..=created).contains(at)).unwrap_or(created);
        // Council's own database, or Council closing: not the stream.
        if cause == Cause::OutcomeNotRecorded || near_restart(c, at)? {
            f.unrelated = true;
        } else if f.hit_at.is_none() {
            f.hit_at = Some(at);
            f.cause = serde_json::to_value(cause)?.as_str().map(String::from);
        }
    }
    f.unrelated &= f.hit_at.is_none();
    f.at = started;
    f.last_at = started;
    f.subject = Some(target.to_owned());
    // One that still runs may lose its stream yet.
    if f.hit_at.is_some() || !(RUNNING.contains(&t.status.as_str()) || t.status == "queued") {
        f.pattern = Pattern::ReviewStreams.key();
        f.settled = true;
    }
    f.verdict = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_items i JOIN threads w ON w.id=i.thread_id
          WHERE i.thread_id=?1 AND w.project_id=?2 AND i.kind='review'
            AND CASE WHEN json_valid(i.data) THEN json_extract(i.data,'$.by_thread') END=?3)",
        [target, project, &t.id],
        |r| r.get(0),
    )?;
    Ok(())
}

/// How many different commits of a worker failed review. The same commit counts once, however often
/// it was reviewed or pushed, and not at all when a review also passed it.
fn corrections(c: &Connection, t: &Row, f: &mut Fact) -> Result<()> {
    let mut failed: Vec<(String, i64)> = vec![];
    let mut passed = HashSet::new();
    let mut last = None;
    for (data, at) in entries(c, &t.id, "n.kind='review'")? {
        let d: Value = data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
        if d["invalidated"] == true {
            continue;
        }
        let (Some(sha), Some(ok)) = (d["expected_sha"].as_str().or(d["commit"].as_str()), d["passed"].as_bool()) else {
            f.unread = true;
            continue;
        };
        if last.is_none() {
            f.at = at;
        }
        f.last_at = at;
        last = Some(ok);
        if ok {
            passed.insert(sha.to_owned());
        } else if failed.iter().all(|(s, _)| s != sha) {
            failed.push((sha.to_owned(), at));
        }
    }
    let Some(last) = last else {
        f.at = t.started.unwrap_or_default();
        return Ok(());
    };
    failed.retain(|(sha, _)| !passed.contains(sha));
    f.pattern = Pattern::Corrections.key();
    f.settled = last || t.status == "done";
    f.hit_at = failed.get(1).map(|(_, at)| *at);
    Ok(())
}

/// Read a page of threads that changed since they were last read. True when none is left over.
fn refresh(c: &Connection, project: &str, now: i64) -> Result<bool> {
    let rows: Vec<Row> = c
        .prepare(
            "SELECT t.id, t.status, t.history_rev, t.cloud=1 AND t.backend='codex' AND coalesce(t.session_id,'')<>'', t.started_at, o.body
             FROM threads t LEFT JOIN improvement_facts f ON f.thread=t.id LEFT JOIN orchestration_tasks o ON o.id=t.id
             WHERE t.project_id=?1 AND t.kind='worker' AND coalesce(t.updated_at, t.started_at, 0)>=?2
               AND (f.thread IS NULL OR ((f.rev<>t.history_rev OR f.status<>t.status) AND f.checked_at<=?3))
             ORDER BY coalesce(f.checked_at,0), t.number DESC LIMIT ?4",
        )?
        .query_map(params![project, now - WINDOW, now - REREAD, THREADS], |r| {
            Ok(Row { id: r.get(0)?, status: r.get(1)?, rev: r.get(2)?, codex_cloud: r.get(3)?, started: r.get(4)?, facts: r.get(5)? })
        })?
        .collect::<rusqlite::Result<_>>()?;
    for t in &rows {
        let f = read(c, project, t)?;
        c.execute(
            "INSERT OR REPLACE INTO improvement_facts VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![t.id, project, t.rev, t.status, now, f.pattern, f.at, f.last_at, f.settled, f.hit_at, f.cause, f.verdict, f.subject, f.unrelated, f.unread],
        )?;
    }
    Ok(rows.len() < THREADS)
}

/// Remember workers that the queue's own checks found ready for [`STALLED`]. Once per attempt.
fn remember_stalls(c: &Connection, project: &str, stalled: &[(String, i64, i64)]) -> Result<()> {
    for (thread, generation, since) in stalled {
        c.execute(
            "INSERT OR IGNORE INTO improvement_stalls SELECT id, ?2, project_id, ?3 FROM threads WHERE id=?1 AND project_id=?4",
            params![thread, generation, since, project],
        )?;
    }
    Ok(())
}

fn measure(c: &Connection, project: &str, pattern: Pattern, from: i64, to: i64, now: i64) -> Result<Measure> {
    let mut m = Measure { from, to, ..Default::default() };
    if pattern == Pattern::QueueStalls {
        m.from = from.max(c.query_row("SELECT at FROM improvement_since", [], |r| r.get(0))?);
        // The workers that entered the queue in this time, and those of them that stalled.
        let rows: Vec<(i64, Option<i64>)> = c
            .prepare(
                "SELECT t.number, (SELECT min(s.at) FROM improvement_stalls s WHERE s.thread=t.id AND s.at>=?2) FROM threads t
                 WHERE t.project_id=?1 AND t.id IN
                    (SELECT thread FROM throughput_events WHERE at BETWEEN ?2 AND ?3 AND project=?1 AND kind='queued')",
            )?
            .query_map(params![project, m.from, to], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        m.total = rows.len();
        m.hits = rows.into_iter().filter_map(|(number, at)| Some(Hit { number, at: at?, cause: None, verdict: false, subject: None })).collect();
    } else {
        let counted = "f.project=?1 AND f.pattern=?2 AND f.at BETWEEN ?3 AND ?4 AND (f.settled=1 OR f.last_at<?5)";
        let args = params![project, pattern.key(), from, to, now - SETTLED];
        (m.total, m.unrelated) = c.query_row(
            &format!("SELECT count(*), coalesce(sum(unrelated),0) FROM improvement_facts f WHERE {counted}"),
            args,
            |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
        )?;
        m.hits = c
            .prepare(&format!(
                "SELECT t.number, f.hit_at, f.cause, f.verdict, f.subject FROM improvement_facts f JOIN threads t ON t.id=f.thread
                 WHERE {counted} AND f.hit_at IS NOT NULL"
            ))?
            .query_map(args, |r| Ok(Hit { number: r.get(0)?, at: r.get(1)?, cause: r.get(2)?, verdict: r.get(3)?, subject: r.get(4)? }))?
            .collect::<rusqlite::Result<_>>()?;
        m.unread = c.query_row(
            "SELECT count(*) FROM improvement_facts WHERE project=?1 AND unread=1 AND pattern IN ('',?2) AND at BETWEEN ?3 AND ?4",
            params![project, pattern.key(), from, to],
            |r| r.get::<_, i64>(0),
        )? as usize;
    }
    m.hits.sort_by_key(|h| (h.at, h.number));
    Ok(m)
}

fn advisories(c: &Connection, project: &str) -> Result<Vec<Advisory>> {
    let rows = c
        .prepare(
            "SELECT id, pattern, sent_at, hits, total, card, revision, applied_at, coalesce(before_hits,hits), coalesce(before_total,total), told
             FROM improvement_advisories WHERE project=?1 ORDER BY id DESC LIMIT ?2",
        )?
        .query_map(params![project, KEEP], |r| {
            let n = |i| r.get::<_, i64>(i).map(|n| n as usize);
            let applied = match (r.get(5)?, r.get(6)?, r.get(7)?) {
                (Some(card), Some(revision), Some(at)) => Some((card, revision, at)),
                _ => None,
            };
            Ok((r.get::<_, String>(1)?, Advisory {
                id: r.get(0)?, pattern: Pattern::Corrections, sent_at: r.get(2)?, hits: n(3)?, total: n(4)?,
                applied, before: (n(8)?, n(9)?), told: r.get(10)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // One written by a newer Council is left alone.
    Ok(rows.into_iter().filter_map(|(key, a)| Some(Advisory { pattern: Pattern::parse(&key)?, ..a })).collect())
}

/// `Improvement IMP-7 applied at revision 1a2b3c?` and nothing else.
fn confirmed(question: &str) -> Option<(i64, &str)> {
    let (id, revision) = question.strip_prefix(QUESTION)?.strip_suffix('?')?.split_once(" applied at revision ")?;
    let plain = |s: &str| (1..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    Some((id.parse().ok()?, revision)).filter(|(_, r)| plain(r))
}

/// Take over what the user answered on the cards that ask whether a change was applied. The newest
/// answered card of an advisory counts. This only starts a comparison, and approves nothing.
fn confirmations(c: &Connection, project: &str, now: i64) -> Result<()> {
    let known = advisories(c, project)?;
    if known.is_empty() {
        return Ok(());
    }
    let cards: Vec<(String, String, String, String, i64)> = c
        .prepare(
            "SELECT d.id, d.question, d.options, d.answer, d.ts FROM decisions d JOIN threads t ON t.id=d.thread_id
             WHERE d.project_id=?1 AND t.project_id=?1 AND t.kind='coordinator' AND d.answer IS NOT NULL
               AND d.signoff_for IS NULL AND substr(d.question,1,length(?2))=?2
             ORDER BY d.ts DESC, d.rowid DESC LIMIT 100",
        )?
        .query_map(params![project, QUESTION], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut seen = HashSet::new();
    for (card, question, options, answer, asked) in &cards {
        let Some((id, revision)) = confirmed(question) else { continue };
        let Some(a) = known.iter().find(|a| a.id == id && a.sent_at <= *asked).filter(|_| seen.insert(id)) else { continue };
        let offered = serde_json::from_str::<Vec<String>>(options).is_ok_and(|o| o.iter().any(|o| o == APPLIED));
        if !(offered && answer == APPLIED) {
            if a.applied.is_some() {
                c.execute("UPDATE improvement_advisories SET card=NULL, revision=NULL, applied_at=NULL, before_hits=NULL, before_total=NULL, told=NULL WHERE id=?1", [id])?;
            }
            continue;
        }
        if a.applied.as_ref().is_some_and(|(known, ..)| known == card) {
            continue;
        }
        // The time right before the change, or what the advisory counted when too little is known of it.
        let before = measure(c, project, a.pattern, asked - WINDOW, *asked, now)?;
        let (hits, total) = if before.total >= MIN_TOTAL { (before.hits.len(), before.total) } else { (a.hits, a.total) };
        c.execute(
            "UPDATE improvement_advisories SET card=?2, revision=?3, applied_at=?4, before_hits=?5, before_total=?6, told=NULL WHERE id=?1",
            params![id, card, revision, now, hits as i64, total as i64],
        )?;
    }
    Ok(())
}

/// The same count since the change, and what it says. None while no change is confirmed.
fn outcome(c: &Connection, project: &str, a: &Advisory, now: i64) -> Result<Option<(Measure, Outcome)>> {
    let Some((_, _, applied)) = &a.applied else { return Ok(None) };
    let after = measure(c, project, a.pattern, (*applied).max(now - WINDOW), now, now)?;
    let result = compare(a.before, (after.hits.len(), after.total), now - applied);
    Ok(Some((after, result)))
}

/// The UTC date of a time (days to civil date, Howard Hinnant's algorithm).
fn day(at: i64) -> String {
    let z = at.div_euclid(DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

fn named(hits: &[Hit]) -> String {
    let mut out: Vec<String> = hits.iter().rev().take(NAMED).map(|h| format!("T{} ({})", h.number, day(h.at))).collect();
    if hits.len() > NAMED {
        out.push(format!("{} more", hits.len() - NAMED));
    }
    out.join(", ")
}

/// Every gate in one place, sent with each note.
const NOT_APPROVAL: &str = "This is advice. Neither this note, nor a proposal, nor a passed review is approval, and Council does nothing further by itself. \
Because of it, don't change code, settings, prompts or routing, don't start or message workers, and don't contact a provider. \
Each improvement needs the user's own final yes to its exact scope and revision, and a new one when either changes. \
No answer, the text of a task or an earlier yes is not a yes.";

fn advice(id: i64, pattern: Pattern, m: &Measure) -> String {
    let mut text = format!(
        "[Council] Improvement advisory IMP-{id}: {}.\nKnown: {} of {} {} ({:.0}%), {} to {} (UTC): {}.",
        pattern.title(), m.hits.len(), m.total, pattern.counted(), m.share() * 100.0, day(m.from), day(m.to), named(&m.hits),
    );
    if pattern == Pattern::ReviewStreams {
        let mut causes: BTreeMap<&str, usize> = BTreeMap::new();
        for h in &m.hits {
            *causes.entry(h.cause.as_deref().unwrap_or("unknown")).or_default() += 1;
        }
        let causes: Vec<String> = causes.iter().map(|(cause, n)| format!("{} {n}", cause.replace('_', " "))).collect();
        text.push_str(&format!(" First loss as Council saw it: {}. Impact: {} of them have no recorded verdict.",
            causes.join(", "), m.hits.iter().filter(|h| !h.verdict).count()));
    }
    text.push_str(&format!("\nNot known: {}", pattern.unknown()));
    if m.unrelated > 0 {
        text.push_str(&format!(" Not counted as lost: {} next to a restart of Council or with a result it couldn't save.", m.unrelated));
    }
    if m.unread > 0 {
        text.push_str(&format!(" Threads whose records couldn't be read in full: {}.", m.unread));
    }
    text.push_str(&format!(
        "\nNext: read these with read_worker and {}. If the evidence holds, write the user one short proposal in project chat: dated references, \
these counts, the impact, the likely cause and what else it could be, the smallest fix, its risk, how to verify it and how to undo it. If it doesn't hold, leave it.\n{NOT_APPROVAL}\n\
Once the user has approved a change and it is in use, ask them with ask_user exactly \"{QUESTION}{id} applied at revision <commit or version>?\" with the options \"{APPLIED}\" and \"Not applied\". \
Council then compares the same count before and after (improvement_advisories shows it).",
        pattern.look()
    ));
    text
}

fn report(a: &Advisory, revision: &str, after: &Measure, result: Outcome) -> String {
    let (says, next) = match result {
        Outcome::Regression => ("it got worse", "Tell the user now, with the way to undo the change. Don't undo it yourself."),
        Outcome::Improved => ("it got better", "Mention it to the user when you next report."),
        _ => ("no clear change", "Mention it to the user when you next report, and whether keeping the change is still worth it."),
    };
    format!(
        "[Council] Improvement IMP-{} at revision {revision}: {says}. {} of {} {} before the change, {} of {} since, counting {} to {} (UTC). \
Other things changed in that time too, so this doesn't prove what the change did. {next}\n{NOT_APPROVAL}",
        a.id, a.before.0, a.before.1, a.pattern.counted(), after.hits.len(), after.total, day(after.from), day(after.to),
    )
}

/// Whether this pattern has already been brought up and nothing new calls for saying it again.
fn said(past: &[Advisory], pattern: Pattern, m: &Measure, now: i64) -> bool {
    let Some(last) = past.iter().find(|a| a.pattern == pattern) else { return false };
    let since = last.applied.as_ref().map_or(last.sent_at, |(_, _, at)| last.sent_at.max(*at));
    now - since < AGAIN
        || m.hits.iter().filter(|h| h.at > since).count() < MIN_HITS
        || m.share() < WORSE * share(last.hits, last.total)
}

/// One step for one project, from the heartbeat's full pass. At most one note a day comes out of it.
pub(super) fn pass(st: &AppState, seat: &Thread, now: i64) -> Result<()> {
    let project = seat.project_id.as_str();
    let stalled = st.dispatch_health.lock().unwrap_or_else(|p| p.into_inner()).stalled(project, STALLED);
    let note = {
        let mut db = st.store.conn();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        init(&tx, now)?;
        remember_stalls(&tx, project, &stalled)?;
        let complete = refresh(&tx, project, now)?;
        tx.execute("DELETE FROM improvement_facts WHERE project=?1 AND checked_at<?2", params![project, now - RETAIN])?;
        tx.execute("DELETE FROM improvement_stalls WHERE project=?1 AND at<?2", params![project, now - RETAIN])?;
        confirmations(&tx, project, now)?;
        // Half-read records can only mislead. A coordinator that nobody has used, or that can't
        // work now, is not given anything to do either.
        let open = !seat.session_id.as_deref().unwrap_or_default().is_empty() && !matches!(seat.status.as_str(), "failed" | "usage_limit");
        let note = if complete && open { decide(&tx, project, now)? } else { None };
        // The note commits with its record, so a restart neither repeats nor loses it.
        let note = note.map(|text| crate::store::insert_coordinator_note(&tx, project, &text).map(|seq| (seq, text))).transpose()?;
        tx.commit()?;
        note
    };
    if let Some((seq, text)) = note {
        coordinator::hold_stored(st, project, seq, text);
    }
    Ok(())
}

/// The one thing worth saying now, recorded as said.
fn decide(c: &Connection, project: &str, now: i64) -> Result<Option<String>> {
    let last: Option<i64> = c.query_row(
        "SELECT max(max(sent_at, coalesce(told_at,0))) FROM improvement_advisories WHERE project=?1", [project], |r| r.get(0),
    ).optional()?.flatten();
    if last.is_some_and(|at| now - at < QUIET) {
        return Ok(None);
    }
    let past = advisories(c, project)?;
    let mut results = vec![];
    for a in &past {
        let Some((after, result)) = outcome(c, project, a, now)? else { continue };
        let Some((_, revision, applied)) = &a.applied else { continue };
        let new = match (result, a.told.as_deref()) {
            (Outcome::Unknown, _) => false,
            // It got worse after an earlier, better reading.
            (Outcome::Regression, told) => told != Some(Outcome::Regression.key()),
            (Outcome::Unclear, None) => now - applied >= WINDOW,
            (_, told) => told.is_none(),
        };
        if new {
            results.push((result != Outcome::Regression, a, revision, after, result));
        }
    }
    results.sort_by_key(|(better, a, ..)| (*better, a.id));
    if let Some((_, a, revision, after, result)) = results.first() {
        c.execute("UPDATE improvement_advisories SET told=?2, told_at=?3 WHERE id=?1", params![a.id, result.key(), now])?;
        return Ok(Some(report(a, revision, after, *result)));
    }
    let mut found = vec![];
    for pattern in Pattern::ALL {
        let m = measure(c, project, pattern, now - WINDOW, now, now)?;
        if m.recurs(pattern, now) && !said(&past, pattern, &m, now) {
            found.push((pattern, m));
        }
    }
    let Some((pattern, m)) = found.into_iter().max_by(|a, b| a.1.share().total_cmp(&b.1.share())) else { return Ok(None) };
    c.execute(
        "INSERT INTO improvement_advisories(project, pattern, sent_at, hits, total) VALUES(?1,?2,?3,?4,?5)",
        params![project, pattern.key(), now, m.hits.len() as i64, m.total as i64],
    )?;
    let id = c.last_insert_rowid();
    c.execute(
        "DELETE FROM improvement_advisories WHERE project=?1 AND id NOT IN (SELECT id FROM improvement_advisories WHERE project=?1 ORDER BY id DESC LIMIT ?2)",
        params![project, KEEP],
    )?;
    Ok(Some(advice(id, pattern, &m)))
}

/// This project's advisories and what followed, for its coordinator. Reads only.
pub(crate) fn list(st: &AppState, project: &str, now: i64) -> Result<Value> {
    let c = st.store.conn();
    let mut out = vec![];
    if c.table_exists(None, "improvement_advisories")? {
        for a in advisories(&c, project)? {
            let mut row = json!({"id": format!("IMP-{}", a.id), "pattern": a.pattern.title(), "sent": day(a.sent_at),
                "counted": a.pattern.counted(), "found": {"cases": a.hits, "of": a.total}, "change": "none confirmed by the user", "result": Outcome::Unknown.key()});
            if let (Some((after, result)), Some((_, revision, at))) = (outcome(&c, project, &a, now)?, &a.applied) {
                row["change"] = json!({"revision": revision, "confirmed": day(*at)});
                row["before"] = json!({"cases": a.before.0, "of": a.before.1});
                row["after"] = json!({"cases": after.hits.len(), "of": after.total, "not_fully_read": after.unread});
                row["result"] = json!(result.key());
            }
            out.push(row);
        }
    }
    Ok(json!({"advisories": out, "note": NOT_APPROVAL}))
}

#[cfg(test)]
#[path = "improvement_tests.rs"]
mod tests;
