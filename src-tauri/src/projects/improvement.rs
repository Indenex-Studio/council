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
//!
//! What it has to say waits here until the coordinator next calls one of Council's tools in a turn
//! of its own ([`take`]). It is never put with the coordinator's waiting notes: those start it.
use super::{autopilot, queue_health::Held, status::RUNNING, throughput, AppState, Thread};
use crate::store::CloudDisconnectCause as Cause;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// What one judgement looks back on. Queue events are kept exactly this long (`throughput`).
const WINDOW: i64 = 14 * DAY;
/// Long enough for both sides of a comparison, and for the last of it to settle.
const RETAIN: i64 = 42 * DAY;
/// Threads read in one pass, and how often the same one is read again while it changes.
const THREADS: usize = 32;
const REREAD: i64 = HOUR;
/// Newest timeline entries looked at per thread. A longer one is counted as not fully read.
const ITEMS: i64 = 5000;
/// Reviewed workers whose timelines are searched for the verdicts of lost reviews, per advisory.
const SCANS: usize = 32;
/// Queue events read in one pass, for all projects together, and open waits looked up in one.
const EVENTS: usize = 1000;
const WAITS: usize = 200;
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
/// Comparing takes this many on each side.
const COMPARED: usize = 10;
/// What the coordinator hasn't taken by then is worked out again.
const STALE: i64 = 3 * DAY;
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
            Self::Corrections => "reviewed and settled workers were sent back for correction at two or more different commits",
            Self::QueueStalls => "queued workers whose wait is known waited 30 minutes or more after passing every start check",
        }
    }

    fn unknown(self) -> &'static str {
        match self {
            Self::ReviewStreams => "why the streams were lost. The labels are what Council saw of its local stream, not what happened at the provider. Claude web reviews have no stream, so they aren't in these counts.",
            Self::Corrections => "whether the briefs, the work, the reviewers or plain difficulty caused this. A commit that also passed a review isn't counted, nor is a review that was blocked by its environment.",
            Self::QueueStalls => "why they weren't started. Time on hold, behind a prerequisite or without a free slot isn't counted.",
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
    /// The review itself, and the worker it reviewed.
    review: Option<String>,
    subject: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Measure {
    from: i64,
    to: i64,
    /// Oldest first.
    hits: Vec<Hit>,
    /// Those known to show the pattern or not to. Nothing unknown is in here.
    total: usize,
    /// Lost streams with a known other reason.
    unrelated: usize,
    /// Records that couldn't be read, or not in full, and queue waits nobody checked all through.
    unread: usize,
    /// Not over yet, so either may still come of them.
    open: usize,
    /// Begun in this time and gone on after it. In no count, on either side of a comparison.
    crossing: usize,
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
            // Even if everything unknown was fine.
            && share(self.hits.len(), self.total + self.unread) >= MIN_SHARE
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
    fn parse(key: &str) -> Option<Self> {
        [Self::Unknown, Self::Improved, Self::Unclear, Self::Regression].into_iter().find(|o| o.key() == key)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Improved => "improved",
            Self::Unclear => "no_clear_change",
            Self::Regression => "regression",
        }
    }
}

/// Compare the same count over two spans of the same length. A difference that chance alone often
/// makes (below about 90% for two shares) is no clear change.
fn compare(before: &Measure, after: &Measure) -> Outcome {
    let whole = |m: &Measure| m.total >= COMPARED && m.unread == 0 && m.open == 0;
    if !whole(before) || !whole(after) || before.to - before.from != after.to - after.from {
        return Outcome::Unknown;
    }
    let (n, m) = (before.total as f64, after.total as f64);
    let pooled = (before.hits.len() + after.hits.len()) as f64 / (n + m);
    let noise = (pooled * (1.0 - pooled) * (1.0 / n + 1.0 / m)).sqrt();
    let change = after.share() - before.share();
    if change.abs() <= 1.64 * noise {
        Outcome::Unclear
    } else if change > 0.0 {
        Outcome::Regression
    } else {
        Outcome::Improved
    }
}

/// A change that the user confirmed as in use.
#[derive(Clone)]
struct Change {
    card: String,
    revision: String,
    /// When they were asked, which ends the time before, and when Council read the answer, which
    /// begins the time after.
    asked: i64,
    applied: i64,
}

/// A finished comparison, kept as it was told.
#[derive(Clone)]
struct Told {
    result: Outcome,
    at: i64,
    before: (usize, usize),
    after: (usize, usize),
}

struct Advisory {
    id: i64,
    pattern: Pattern,
    sent_at: i64,
    /// When the coordinator last got something about it, also a result that was withdrawn since.
    given: i64,
    hits: usize,
    total: usize,
    change: Option<Change>,
    told: Option<Told>,
}

fn init(c: &Connection, now: i64) -> Result<()> {
    throughput::init(c)?;
    autopilot::init(c)?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS improvement_facts(
            thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT NOT NULL, rev INTEGER NOT NULL, status TEXT NOT NULL, checked_at INTEGER NOT NULL,
            pattern TEXT NOT NULL, at INTEGER NOT NULL, last_at INTEGER NOT NULL, settled INTEGER NOT NULL,
            hit_at INTEGER, cause TEXT, subject TEXT,
            unrelated INTEGER NOT NULL, unread INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS improvement_facts_project ON improvement_facts(project, pattern, at);
         CREATE TABLE IF NOT EXISTS improvement_waits(
            thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE, at INTEGER NOT NULL,
            project TEXT NOT NULL, generation INTEGER NOT NULL, seen TEXT NOT NULL, last_at INTEGER NOT NULL,
            PRIMARY KEY(thread, at));
         CREATE INDEX IF NOT EXISTS improvement_waits_project ON improvement_waits(project, at);
         CREATE INDEX IF NOT EXISTS improvement_waits_open ON improvement_waits(at, thread) WHERE seen='open';
         CREATE INDEX IF NOT EXISTS improvement_reviewers ON autopilot_actions(detail) WHERE detail IS NOT NULL;
         CREATE TABLE IF NOT EXISTS improvement_since(one INTEGER PRIMARY KEY CHECK(one=1), at INTEGER NOT NULL, last INTEGER NOT NULL,
            event INTEGER NOT NULL, wait_at INTEGER NOT NULL DEFAULT 0, wait_thread TEXT NOT NULL DEFAULT '');
         CREATE TABLE IF NOT EXISTS improvement_cards(
            card TEXT PRIMARY KEY, advisory INTEGER NOT NULL, project TEXT NOT NULL, asked INTEGER NOT NULL, read_at INTEGER NOT NULL,
            changed INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS improvement_cards_project ON improvement_cards(project, read_at);
         CREATE TABLE IF NOT EXISTS improvement_advisories(
            id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            pattern TEXT NOT NULL, sent_at INTEGER NOT NULL, hits INTEGER NOT NULL, total INTEGER NOT NULL,
            pending TEXT, given_at INTEGER,
            card TEXT, revision TEXT, asked_at INTEGER, applied_at INTEGER,
            result TEXT, told_at INTEGER, before_hits INTEGER, before_total INTEGER, after_hits INTEGER, after_total INTEGER);
         CREATE INDEX IF NOT EXISTS improvement_advisories_project ON improvement_advisories(project, id);",
    )?;
    // Waits are only known from here on. Queue events are gone after two weeks, so a longer time
    // without a pass starts this over. Written once a day.
    c.execute(
        "INSERT INTO improvement_since(one, at, last, event) VALUES(1, ?1, ?1, (SELECT coalesce(max(seq),0) FROM throughput_events))
         ON CONFLICT(one) DO UPDATE SET at=CASE WHEN ?1-last>=?2 THEN ?1 ELSE at END,
            event=CASE WHEN ?1-last>=?2 THEN excluded.event ELSE event END, last=?1 WHERE ?1-last>=?3",
        [now, WINDOW - DAY, DAY],
    )?;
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
    /// When it was last touched, and when an earlier read already found it over.
    updated: i64,
    ended: Option<i64>,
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

/// Whether a thread has more entries than are read.
fn longer(c: &Connection, thread: &str) -> Result<bool> {
    Ok(c.query_row("SELECT count(*) FROM (SELECT 1 FROM thread_items WHERE thread_id=?1 LIMIT ?2)", params![thread, ITEMS + 1], |r| r.get::<_, i64>(0))? > ITEMS)
}

fn near_restart(c: &Connection, at: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM throughput_events WHERE at BETWEEN ?1 AND ?2 AND kind='restart')",
        [at - RESTART, at + RESTART],
        |r| r.get(0),
    )?)
}

fn read(c: &Connection, t: &Row, now: i64) -> Result<Fact> {
    let mut f = Fact { unread: longer(c, &t.id)?, ..Default::default() };
    let (facts, broken) = match t.facts.as_deref().map(serde_json::from_str::<Value>) {
        Some(Err(_)) => (Value::Null, true),
        Some(Ok(v)) => (v, false),
        None => (Value::Null, false),
    };
    let target = match facts["review_of"].as_str() {
        Some(id) => Some(id.to_owned()),
        // By the step that started it, as `autopilot::review_target` does.
        None => c
            .query_row("SELECT thread_id FROM autopilot_actions WHERE detail=?1 AND action LIKE 'review:%' LIMIT 1", [&t.id], |r| r.get(0))
            .optional()?,
    };
    if let Some(target) = &target {
        stream(c, t, target, now, &mut f)?;
    } else if broken {
        // It may be a review or work: in neither count, but said.
        f.unread = true;
        f.at = t.started.unwrap_or_default();
    } else if facts["task_kind"] != "review" {
        corrections(c, t, &mut f)?;
    }
    // What wasn't read may contradict it, such as a verdict that passed the same commit.
    if f.unread {
        (f.hit_at, f.cause) = (None, None);
    }
    Ok(f)
}

/// What Council adds to a review's timeline, next to the notice of the loss, when the launcher
/// itself named another problem (`worker::disconnect`). Fixed words, and nothing else is matched.
const NOT_THE_STREAM: [&str; 2] = ["Codex reported a sign-in or permission problem", "Codex reported a usage or rate limit"];

/// Whether a turn is known to have had a stream that could be lost. A launcher that ended may never
/// have opened one: a follow-up turn has the task's ID from before, so only progress since it was
/// sent shows that. The first turn gets that ID from the stream.
fn had_stream(c: &Connection, cause: Cause, lost: &Value) -> Result<bool> {
    Ok(match cause {
        Cause::StreamError | Cause::MalformedStream | Cause::AmbiguousStream | Cause::ReadFailure => true,
        Cause::LauncherExit | Cause::EofWithoutTerminal => match lost["item"].as_str() {
            None => true,
            Some(item) => {
                let sent: Option<i64> = c.query_row("SELECT created_at FROM thread_items WHERE id=?1", [item], |r| r.get(0)).optional()?;
                sent.zip(lost["last_progress"].as_i64()).is_some_and(|(sent, progress)| progress >= sent)
            }
        },
        Cause::OutcomeNotRecorded | Cause::Unknown => false,
    })
}

/// A Codex cloud review and whether Council lost its stream.
fn stream(c: &Connection, t: &Row, target: &str, now: i64, f: &mut Fact) -> Result<()> {
    let Some(started) = t.started.filter(|_| t.codex_cloud) else { return Ok(()) };
    let mut losses: Vec<(Value, i64, bool)> = vec![];
    let which = format!(
        "n.kind='system' AND (n.ref LIKE 'disconnect-%' OR (i.label='Council' AND ({})))",
        NOT_THE_STREAM.map(|said| format!("substr(i.text,1,{})='{said}'", said.len())).join(" OR ")
    );
    for (data, created) in entries(c, &t.id, &which)? {
        match data {
            Some(d) => losses.push((serde_json::from_str(&d).unwrap_or_default(), created, false)),
            None => if let Some(last) = losses.last_mut().filter(|(_, at, _)| created - at <= MINUTE) {
                last.2 = true;
            },
        }
    }
    for (data, created, other) in losses {
        let lost = &data["disconnect"];
        let Ok(cause) = serde_json::from_value::<Cause>(lost["cause"].clone()) else {
            f.unread = true;
            continue;
        };
        let at = lost["at"].as_i64().filter(|at| (started..=created).contains(at)).unwrap_or(created);
        // Council's own database, Council closing, or the account: not the stream.
        if cause == Cause::OutcomeNotRecorded || other || near_restart(c, at)? {
            f.unrelated = true;
        } else if at < now - WINDOW || !had_stream(c, cause, lost)? {
            // Restarts that long ago are no longer recorded, so it may have been one.
            f.unread = true;
        } else if f.hit_at.is_none() {
            f.hit_at = Some(at);
            f.cause = serde_json::to_value(cause)?.as_str().map(String::from);
        }
    }
    f.unrelated &= f.hit_at.is_none();
    f.at = started;
    f.subject = Some(target.to_owned());
    f.pattern = Pattern::ReviewStreams.key();
    // One that still runs may lose its stream yet.
    f.settled = !(RUNNING.contains(&t.status.as_str()) || t.status == "queued");
    // Observed until its last entry or change of status. Once over, a later touch doesn't move that.
    let entry: i64 = c.query_row(
        "SELECT coalesce(max(created_at),0) FROM (SELECT created_at FROM thread_items WHERE thread_id=?1 ORDER BY rowid DESC LIMIT ?2)",
        params![t.id, ITEMS],
        |r| r.get(0),
    )?;
    f.last_at = match t.ended {
        Some(at) if f.settled && entry <= at => at,
        _ => entry.max(t.updated).max(started),
    };
    Ok(())
}

/// At how many different commits a worker was sent back for correction. That is a commit that failed
/// review, whose findings Council sent back (its completed `correct` step) or that was followed by
/// another commit for review. The same commit counts once, however often it was reviewed or pushed,
/// and not at all when a review also passed it. A failed review that nobody acted on is no correction.
fn corrections(c: &Connection, t: &Row, f: &mut Fact) -> Result<()> {
    let mut seen: Vec<(String, i64, bool)> = vec![];
    for (data, at) in entries(c, &t.id, "n.kind='review'")? {
        let d: Value = data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
        if d["invalidated"] == true {
            continue;
        }
        let (Some(sha), Some(ok)) = (d["expected_sha"].as_str().or(d["commit"].as_str()), d["passed"].as_bool()) else {
            f.unread = true;
            continue;
        };
        seen.push((sha.to_owned(), at, ok));
    }
    let (Some(first), Some(last)) = (seen.first(), seen.last()) else {
        f.at = t.started.unwrap_or_default();
        return Ok(());
    };
    f.pattern = Pattern::Corrections.key();
    (f.at, f.last_at) = (first.1, last.1);
    f.settled = last.2 || t.status == "done";
    let sent: HashMap<String, i64> = c
        .prepare("SELECT sha, created_at FROM autopilot_actions WHERE thread_id=?1 AND action='correct' AND completed=1")?
        .query_map([&t.id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut corrected: Vec<(&str, i64)> = vec![];
    for (n, (sha, _, ok)) in seen.iter().enumerate() {
        if *ok || corrected.iter().any(|(s, _)| s == sha) || seen.iter().any(|(s, _, ok)| s == sha && *ok) {
            continue;
        }
        let next = seen[n..].iter().find(|(s, ..)| s != sha).map(|(_, at, _)| *at);
        if let Some(at) = sent.get(sha).copied().or(next) {
            corrected.push((sha, at));
        }
    }
    corrected.sort_by_key(|(_, at)| *at);
    f.hit_at = corrected.get(1).map(|(_, at)| *at);
    f.last_at = f.last_at.max(f.hit_at.unwrap_or(0));
    Ok(())
}

/// Read a page of threads that changed and were last read before `again`. True when none is left over.
fn refresh(c: &Connection, project: &str, now: i64, again: i64) -> Result<bool> {
    let rows: Vec<Row> = c
        .prepare(
            "SELECT t.id, t.status, t.history_rev, t.cloud=1 AND t.backend='codex' AND coalesce(t.session_id,'')<>'', t.started_at, o.body,
                    coalesce(t.updated_at, t.started_at, 0), CASE WHEN f.settled=1 THEN f.last_at END
             FROM threads t LEFT JOIN improvement_facts f ON f.thread=t.id LEFT JOIN orchestration_tasks o ON o.id=t.id
             WHERE t.project_id=?1 AND t.kind='worker' AND coalesce(t.updated_at, t.started_at, 0)>=?2
               AND (f.thread IS NULL OR ((f.rev<>t.history_rev OR f.status<>t.status) AND f.checked_at<=?3))
             ORDER BY coalesce(f.checked_at,0), t.number DESC LIMIT ?4",
        )?
        .query_map(params![project, now - RETAIN, again, THREADS], |r| {
            Ok(Row {
                id: r.get(0)?, status: r.get(1)?, rev: r.get(2)?, codex_cloud: r.get(3)?, started: r.get(4)?, facts: r.get(5)?,
                updated: r.get(6)?, ended: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    for t in &rows {
        let f = read(c, t, now)?;
        c.execute(
            "INSERT OR REPLACE INTO improvement_facts VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![t.id, project, t.rev, t.status, now, f.pattern, f.at, f.last_at, f.settled, f.hit_at, f.cause, f.subject, f.unrelated, f.unread],
        )?;
    }
    Ok(rows.len() < THREADS)
}

/// Follow each time a worker waited in the queue: `open`, then `stalled`, `clear` or `unknown`.
/// `clear` takes evidence that it can't have been ready for [`STALLED`]: it left sooner, or the
/// queue's own checks kept finding it held in between. Anything else unseen is unknown.
///
/// Reads each queue event once, for all projects, from where the last pass stopped, and looks up a
/// bounded page of open waits. True when no event is left over.
fn follow_waits(c: &Connection, stalled: &[(String, i64, i64)], held: &HashMap<(String, i64), Held>) -> Result<bool> {
    let events: Vec<(i64, i64, String, String, i64, String)> = c
        .prepare(
            "SELECT seq, at, project, thread, generation, kind FROM throughput_events
              WHERE seq>(SELECT event FROM improvement_since) ORDER BY seq LIMIT ?1",
        )?
        .query_map([EVENTS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .collect::<rusqlite::Result<_>>()?;
    // Before the events that end a wait, so none that stalled is taken for one nobody checked.
    let stall = || -> Result<()> {
        for (thread, _, since) in stalled {
            // It is a stall from the moment it has been ready for that long, not from the beginning.
            c.execute(
                "UPDATE improvement_waits SET seen='stalled', last_at=?3 WHERE thread=?1 AND seen='open'
                   AND at=(SELECT max(at) FROM improvement_waits WHERE thread=?1 AND at<=?2)",
                params![thread, since, since + STALLED],
            )?;
        }
        Ok(())
    };
    let leave = |thread: &str, gone: i64| -> Result<()> {
        let open: Vec<(i64, i64)> = c
            .prepare_cached("SELECT at, generation FROM improvement_waits WHERE thread=?1 AND seen='open' AND at<=?2")?
            .query_map(params![thread, gone], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (at, generation) in open {
            // The longest it can have been ready without a check that says otherwise.
            let longest = match held.get(&(thread.to_owned(), generation)) {
                Some(h) => (h.first - at).max(h.widest).max(gone.saturating_sub(h.last)),
                None => gone.saturating_sub(at),
            };
            c.execute(
                "UPDATE improvement_waits SET seen=?3, last_at=?4 WHERE thread=?1 AND at=?2",
                params![thread, at, if longest < STALLED { "clear" } else { "unknown" }, gone],
            )?;
        }
        Ok(())
    };
    stall()?;
    for (_, at, project, thread, generation, kind) in &events {
        leave(thread, *at)?;
        if kind == "queued" {
            c.execute(
                "INSERT OR IGNORE INTO improvement_waits SELECT id, ?2, ?3, ?4, 'open', ?2 FROM threads
                  WHERE id=?1 AND ?2>=(SELECT at FROM improvement_since)",
                params![thread, at, project, generation],
            )?;
            stall()?;
        }
    }
    if let Some((seq, ..)) = events.last() {
        c.execute("UPDATE improvement_since SET event=?1", [seq])?;
    }
    if events.len() == EVENTS {
        return Ok(false);
    }
    // One that was stopped in the queue leaves no event, but its status changed by then.
    let page = |after: bool| -> Result<Vec<(i64, String)>> {
        let from = if after { "AND (at, thread)>(SELECT wait_at, wait_thread FROM improvement_since)" } else { "" };
        Ok(c.prepare(&format!("SELECT at, thread FROM improvement_waits WHERE seen='open' {from} ORDER BY at, thread LIMIT ?1"))?
            .query_map([WAITS], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let mut open = page(true)?;
    if open.is_empty() {
        open = page(false)?;
    }
    for (_, thread) in &open {
        let gone: Option<i64> = c
            .query_row("SELECT coalesce(updated_at, ?2) FROM threads WHERE id=?1 AND status<>'queued'", params![thread, i64::MAX], |r| r.get(0))
            .optional()?;
        if let Some(gone) = gone {
            leave(thread, gone)?;
        }
    }
    // The next page follows this one. A single page needs no place to go on from.
    let (at, thread) = open.last().filter(|_| open.len() == WAITS).cloned().unwrap_or_default();
    c.execute("UPDATE improvement_since SET wait_at=?1, wait_thread=?2 WHERE wait_at<>?1 OR wait_thread<>?2", params![at, thread])?;
    Ok(true)
}

/// The count for the time from `from` until just before `to`.
fn measure(c: &Connection, project: &str, pattern: Pattern, from: i64, to: i64, now: i64) -> Result<Measure> {
    let mut m = Measure { from, to, ..Default::default() };
    if pattern == Pattern::QueueStalls {
        m.from = from.max(c.query_row("SELECT at FROM improvement_since", [], |r| r.get(0))?);
        // A worker counts once, by the clearest thing known of its waits.
        let rows: Vec<(i64, Option<i64>, bool, bool, bool)> = c
            .prepare(
                "SELECT t.number, min(CASE WHEN w.seen='stalled' AND w.last_at<?3 THEN w.last_at END),
                        max(w.last_at>=?3), max(w.seen='open'), max(w.seen='unknown')
                 FROM improvement_waits w JOIN threads t ON t.id=w.thread
                 WHERE w.project=?1 AND w.at>=?2 AND w.at<?3 GROUP BY t.id",
            )?
            .query_map(params![project, m.from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (number, hit, crossing, open, unknown) in rows {
            match hit {
                _ if crossing => m.crossing += 1,
                Some(at) => m.hits.push(Hit { number, at, cause: None, review: None, subject: None }),
                None if open => m.open += 1,
                None if unknown => m.unread += 1,
                None => m.total += 1,
            }
        }
        m.total += m.hits.len();
    } else {
        let within = "f.project=?1 AND f.pattern=?2 AND f.at>=?3 AND f.at<?4";
        // Work without a new verdict for a while has settled. A review that still runs hasn't, but
        // what it lost up to now is lost.
        let settled = format!(
            "(f.settled=1 OR (f.pattern='{}' AND f.last_at<?5) OR ({} AND f.pattern='{}' AND f.hit_at IS NOT NULL))",
            Pattern::Corrections.key(), to >= now, Pattern::ReviewStreams.key()
        );
        let sums = format!(
            "SELECT coalesce(sum(f.last_at<?4 AND {settled} AND f.unread=0),0),
                    coalesce(sum(f.last_at<?4 AND f.unrelated=1 AND f.unread=0),0), coalesce(sum(f.last_at<?4 AND NOT {settled}),0), coalesce(sum(f.last_at>=?4),0)
             FROM improvement_facts f WHERE {within}"
        );
        let args = params![project, pattern.key(), from, to, now - SETTLED];
        let n = |r: &rusqlite::Row, i| r.get::<_, i64>(i).map(|n| n as usize);
        (m.total, m.unrelated, m.open, m.crossing) = c.query_row(&sums, args, |r| Ok((n(r, 0)?, n(r, 1)?, n(r, 2)?, n(r, 3)?)))?;
        m.hits = c
            .prepare(&format!(
                "SELECT t.number, f.hit_at, f.cause, f.subject, t.id FROM improvement_facts f JOIN threads t ON t.id=f.thread
                 WHERE {within} AND f.last_at<?4 AND {settled} AND f.hit_at IS NOT NULL"
            ))?
            .query_map(args, |r| Ok(Hit { number: r.get(0)?, at: r.get(1)?, cause: r.get(2)?, subject: r.get(3)?, review: r.get(4)? }))?
            .collect::<rusqlite::Result<_>>()?;
        m.unread = c.query_row(
            "SELECT count(*) FROM improvement_facts WHERE project=?1 AND unread=1 AND pattern IN ('',?2) AND at>=?3 AND at<?4",
            params![project, pattern.key(), from, to],
            |r| n(r, 0),
        )?;
    }
    m.hits.sort_by_key(|h| (h.at, h.number));
    Ok(m)
}

fn advisories(c: &Connection, project: &str) -> Result<Vec<Advisory>> {
    let rows = c
        .prepare(
            "SELECT id, pattern, sent_at, hits, total, card, revision, asked_at, applied_at,
                    result, told_at, before_hits, before_total, after_hits, after_total, coalesce(given_at, sent_at)
             FROM improvement_advisories WHERE project=?1 ORDER BY id DESC LIMIT ?2",
        )?
        .query_map(params![project, KEEP], |r| {
            let n = |i| r.get::<_, i64>(i).map(|n| n as usize);
            let change = match r.get::<_, Option<String>>(5)? {
                Some(card) => Some(Change { card, revision: r.get(6)?, asked: r.get(7)?, applied: r.get(8)? }),
                None => None,
            };
            let told = match r.get::<_, Option<String>>(9)?.as_deref().and_then(Outcome::parse) {
                Some(result) => Some(Told { result, at: r.get(10)?, before: (n(11)?, n(12)?), after: (n(13)?, n(14)?) }),
                None => None,
            };
            Ok((r.get::<_, String>(1)?, Advisory { id: r.get(0)?, pattern: Pattern::Corrections, sent_at: r.get(2)?, given: r.get(15)?, hits: n(3)?, total: n(4)?, change, told }))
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

/// Take over what the user answered on the cards that ask whether a change was applied, each card
/// once. The one asked last counts for an advisory, and the others stay known as changes of their
/// time. This only starts a comparison, and approves nothing.
fn confirmations(c: &Connection, project: &str, now: i64) -> Result<()> {
    c.execute(
        "DELETE FROM improvement_cards WHERE project=?1 AND read_at<?2 AND advisory NOT IN (SELECT id FROM improvement_advisories WHERE project=?1)",
        params![project, now - RETAIN],
    )?;
    if advisories(c, project)?.is_empty() {
        return Ok(());
    }
    let mut cards: Vec<(String, String, String, String, i64)> = c
        .prepare(
            "SELECT d.id, d.question, d.options, d.answer, d.ts FROM decisions d JOIN threads t ON t.id=d.thread_id
             WHERE d.project_id=?1 AND t.project_id=?1 AND t.kind='coordinator' AND d.answer IS NOT NULL
               AND d.signoff_for IS NULL AND substr(d.question,1,length(?2))=?2
               AND NOT EXISTS(SELECT 1 FROM improvement_cards k WHERE k.card=d.id)
             ORDER BY d.ts DESC, d.rowid DESC LIMIT 100",
        )?
        .query_map(params![project, QUESTION], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<rusqlite::Result<_>>()?;
    cards.reverse();
    for (card, question, options, answer, asked) in &cards {
        let Some((id, revision)) = confirmed(question) else { continue };
        let Some(a) = advisories(c, project)?.into_iter().find(|a| a.id == id && a.sent_at <= *asked) else { continue };
        let offered = serde_json::from_str::<Vec<String>>(options).is_ok_and(|o| o.iter().any(|o| o == APPLIED));
        let applied = offered && answer == APPLIED;
        let newest: bool = c.query_row("SELECT coalesce(max(asked),0)<=?2 FROM improvement_cards WHERE advisory=?1", [id, *asked], |r| r.get(0))?;
        // The same change confirmed again is still the same change, and a no without one changes nothing.
        let changed = match &a.change {
            Some(known) => !applied || known.revision != *revision,
            None => applied,
        };
        c.execute("INSERT INTO improvement_cards VALUES(?1,?2,?3,?4,?5,?6)", params![card, id, project, asked, now, changed])?;
        if !(changed && newest) {
            continue;
        }
        let change = applied.then_some((card, revision, asked, now));
        c.execute(
            "UPDATE improvement_advisories SET card=?2, revision=?3, asked_at=?4, applied_at=?5, result=NULL, told_at=NULL, pending=NULL WHERE id=?1",
            params![id, change.map(|c| c.0), change.map(|c| c.1), change.map(|c| c.2), change.map(|c| c.3)],
        )?;
    }
    Ok(())
}

struct Comparison {
    before: Measure,
    after: Measure,
    result: Outcome,
    /// Why nothing can be said, if so.
    why: &'static str,
}

/// The same count for the two weeks before a change and the two weeks after it. Only said once
/// those are over, have settled and are known in full. None while no change is confirmed.
fn outcome(c: &Connection, project: &str, a: &Advisory, now: i64) -> Result<Option<Comparison>> {
    let Some(change) = &a.change else { return Ok(None) };
    let (from, to) = (change.asked - WINDOW, change.applied + WINDOW);
    let before = measure(c, project, a.pattern, from, change.asked, now)?;
    let after = measure(c, project, a.pattern, change.applied, to, now)?;
    // Something about these threads that this hasn't read yet.
    let changed: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads t LEFT JOIN improvement_facts f ON f.thread=t.id
          WHERE t.project_id=?1 AND t.kind='worker' AND coalesce(t.updated_at, t.started_at, 0)>=?2
            AND (f.thread IS NULL OR ((f.rev<>t.history_rev OR f.status<>t.status) AND f.at<?3)))",
        params![project, from, to],
        |r| r.get(0),
    )?;
    // Another revision, or another improvement, that came or went in that time.
    let mixed: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM improvement_cards WHERE project=?1 AND read_at>=?2 AND asked<?3 AND changed=1 AND card<>?4)",
        params![project, from, to, change.card],
        |r| r.get(0),
    )?;
    let why = if now < to + SETTLED {
        "the two weeks after the change and the three days for them to settle aren't over"
    } else if from < now - RETAIN {
        "the records of the time before the change are no longer kept"
    } else if before.from > from {
        "Council didn't follow the queue for all of that time"
    } else if mixed {
        "another confirmed change falls in that time"
    } else if changed {
        "some threads changed and haven't been read again"
    } else if before.unread + after.unread > 0 {
        "some records are missing or couldn't be read in full"
    } else if before.open + after.open > 0 {
        "some of the work isn't over"
    } else if before.total.min(after.total) < COMPARED {
        "fewer than 10 on one side"
    } else {
        ""
    };
    let result = if why.is_empty() { compare(&before, &after) } else { Outcome::Unknown };
    Ok(Some(Comparison { before, after, result, why }))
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

/// What the proposal itself has to say, so that whoever reads only that knows who decides on what.
const IN_THE_PROPOSAL: &str = "The proposal itself must end with this, filled in: \"Needs your final approval, for exactly this: <scope> at revision <commit or version>. \
An earlier yes, a passed review or no answer doesn't count. If the scope or the revision changes, I'll ask you again.\" Without a revision yet, say so there, and ask for the final approval once there is one.";

/// How many of these lost reviews left no verdict on the worker they reviewed, and of how many that
/// can't be told: only the newest entries of a limited number of workers are searched.
fn without_verdict(c: &Connection, project: &str, hits: &[Hit]) -> Result<(usize, usize)> {
    let mut found: HashMap<&str, Option<HashSet<String>>> = HashMap::new();
    let (mut none, mut unknown) = (0, 0);
    // The newest cases first, which are the ones the note names.
    for h in hits.iter().rev() {
        let (Some(subject), Some(review)) = (h.subject.as_deref(), h.review.as_deref()) else { continue };
        if !found.contains_key(subject) {
            let near = found.len() < SCANS
                && c.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND project_id=?2)", [subject, project], |r| r.get::<_, bool>(0))?;
            found.insert(subject, if near { Some(verdicts_by(c, subject)?) } else { None });
        }
        match &found[subject] {
            Some(by) if by.contains(review) => {}
            // An empty name stands for entries that weren't read.
            Some(by) if !by.contains("") => none += 1,
            _ => unknown += 1,
        }
    }
    Ok((none, unknown))
}

/// The reviewers that gave a verdict among a worker's newest entries, and "" when that isn't all.
fn verdicts_by(c: &Connection, worker: &str) -> Result<HashSet<String>> {
    let mut by = HashSet::new();
    for (data, _) in entries(c, worker, "n.kind='review'")? {
        let d: Value = data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
        by.insert(d["by_thread"].as_str().unwrap_or_default().to_owned());
    }
    if longer(c, worker)? {
        by.insert(String::new());
    }
    Ok(by)
}

fn advice(id: i64, pattern: Pattern, m: &Measure, (none, untold): (usize, usize)) -> String {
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
        text.push_str(&format!(" First loss as Council saw it: {}. Impact: {none} of them have no recorded verdict.", causes.join(", ")));
        if untold > 0 {
            text.push_str(&format!(" For {untold} more Council didn't search far enough back to tell."));
        }
    }
    text.push_str(&format!("\nNot known: {}", pattern.unknown()));
    if m.unrelated > 0 {
        text.push_str(&format!(" Not counted as lost: {} next to a restart of Council, with a result it couldn't save, or where Codex named a sign-in problem or a limit.", m.unrelated));
    }
    if m.unread > 0 {
        text.push_str(&match pattern {
            Pattern::QueueStalls => format!(" Left out: {} whose wait wasn't checked all through, so they may have stalled too.", m.unread),
            Pattern::ReviewStreams => format!(" Left out: {} whose records couldn't be read in full, or don't show whether there was a stream to lose.", m.unread),
            Pattern::Corrections => format!(" Left out: {} whose records couldn't be read in full.", m.unread),
        });
    }
    text.push_str(&format!(
        "\nNext: read these with read_worker and {}. If the evidence holds, write the user one short proposal in project chat: dated references, \
these counts, the impact, the likely cause and what else it could be, the smallest fix, its risk, how to verify it and how to undo it. {IN_THE_PROPOSAL} If the evidence doesn't hold, leave it.\n{NOT_APPROVAL}\n\
Once the user has approved a change and it is in use, ask them with ask_user exactly \"{QUESTION}{id} applied at revision <commit or version>?\" with the options \"{APPLIED}\" and \"Not applied\". \
Council then compares the two weeks before with the two weeks after (improvement_advisories shows it).",
        pattern.look()
    ));
    text
}

fn report(a: &Advisory, revision: &str, r: &Comparison) -> String {
    let (says, next) = match r.result {
        Outcome::Regression => ("it got worse", "Tell the user now, with the way to undo the change. Don't undo it yourself: that is a change too, and needs their final approval for its exact scope and revision."),
        Outcome::Improved => ("it got better", "Mention it to the user when you next report."),
        _ => ("no clear change", "Mention it to the user when you next report, and whether keeping the change is still worth it."),
    };
    let side = |m: &Measure| format!("{} of {} from {} to {}", m.hits.len(), m.total, day(m.from), day(m.to));
    let crossing = r.before.crossing + r.after.crossing;
    format!(
        "[Council] Improvement IMP-{} at revision {revision}: {says}. Counted: {}. Before the change {}, after it {} (UTC). \
Left out on both sides alike: {crossing} that went on past the end of their two weeks. \
Other things changed in that time too, so this doesn't prove what the change did. {next}\n{NOT_APPROVAL}",
        a.id, a.pattern.counted(), side(&r.before), side(&r.after),
    )
}

/// Whether this pattern has already been brought up and nothing new calls for saying it again.
/// What an advisory or the result of a change already reported isn't new.
fn said(past: &[Advisory], pattern: Pattern, m: &Measure, now: i64) -> bool {
    let of = || past.iter().filter(|a| a.pattern == pattern);
    // Its result will say it.
    if of().any(|a| a.told.is_none() && a.change.as_ref().is_some_and(|c| now < c.applied + WINDOW + SETTLED)) {
        return true;
    }
    let last = of().map(|a| match (&a.told, &a.change) {
        (Some(t), _) => (t.at, share(t.after.0, t.after.1)),
        (None, Some(c)) => (c.applied.max(a.given), share(a.hits, a.total)),
        (None, None) => (a.sent_at.max(a.given), share(a.hits, a.total)),
    }).max_by_key(|(at, _)| *at);
    let Some((since, known)) = last else { return false };
    now - since < AGAIN || m.hits.iter().filter(|h| h.at > since).count() < MIN_HITS || m.share() < WORSE * known
}

/// One step for one project, from the heartbeat's full pass. At most one thing to say a day comes
/// out of it, and it only waits: nobody is started, woken or notified.
pub(super) fn pass(st: &AppState, seat: &Thread, now: i64) -> Result<()> {
    let project = seat.project_id.as_str();
    let (stalled, held) = {
        let queue = st.dispatch_health.lock().unwrap_or_else(|p| p.into_inner());
        (queue.stalled(STALLED), queue.held())
    };
    let mut db = st.store.conn();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    init(&tx, now)?;
    let complete = follow_waits(&tx, &stalled, &held)? & refresh(&tx, project, now, now - REREAD)?;
    tx.execute("DELETE FROM improvement_facts WHERE project=?1 AND checked_at<?2", params![project, now - RETAIN])?;
    tx.execute("DELETE FROM improvement_waits WHERE project=?1 AND at<?2", params![project, now - RETAIN])?;
    confirmations(&tx, project, now)?;
    // Half-read records can only mislead, and a coordinator that nobody has used has nothing to improve.
    if complete && !seat.session_id.as_deref().unwrap_or_default().is_empty() {
        decide(&tx, project, now)?;
    }
    tx.commit()?;
    Ok(())
}

/// What waits for this coordinator, to go with the result of a Council tool it just called. That is
/// the only way it gets there, so it never starts a turn, a process or a report about waiting notes.
pub(crate) fn take(st: &AppState, sink: &super::Sink, coordinator: &str) -> Option<String> {
    take_at(st, sink, coordinator, crate::store::now_ms())
}

fn take_at(st: &AppState, sink: &super::Sink, coordinator: &str, now: i64) -> Option<String> {
    let t = st.store.thread(coordinator).ok().filter(|t| t.kind == "coordinator")?;
    let text = {
        let c = st.store.conn();
        if !c.table_exists(None, "improvement_advisories").ok()? {
            return None;
        }
        let (id, text): (i64, String) = c
            // Advice also expires while Council is closed. The next pass clears it away.
            .query_row(
                "SELECT id, pending FROM improvement_advisories WHERE project=?1 AND pending IS NOT NULL AND (result IS NOT NULL OR sent_at>=?2) ORDER BY id LIMIT 1",
                params![t.project_id, now - STALE],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()??;
        c.execute("UPDATE improvement_advisories SET pending=NULL, given_at=?2 WHERE id=?1", params![id, now]).ok()?;
        text
    };
    if let Ok(it) = st.store.add_item(&t.id, "note", "Council", &text, None, None, None) {
        super::worker::emit_item(sink, &it);
    }
    Some(text)
}

/// The patterns that call for advice, going by what has been read.
fn patterns(c: &Connection, project: &str, past: &[Advisory], now: i64) -> Result<Vec<(Pattern, Measure)>> {
    let mut found = vec![];
    for pattern in Pattern::ALL {
        let m = measure(c, project, pattern, now - WINDOW, now, now)?;
        if m.recurs(pattern, now) && !said(past, pattern, &m, now) {
            found.push((pattern, m));
        }
    }
    Ok(found)
}

/// The one thing worth saying now, recorded to wait for the coordinator.
fn decide(c: &Connection, project: &str, now: i64) -> Result<()> {
    // Advice that nobody took in time would be old news. Nobody saw it, so it wasn't said either.
    c.execute("DELETE FROM improvement_advisories WHERE project=?1 AND pending IS NOT NULL AND result IS NULL AND sent_at<?2", params![project, now - STALE])?;
    let past = advisories(c, project)?;
    let waiting: Option<(i64, bool)> = c
        .query_row("SELECT id, result IS NOT NULL FROM improvement_advisories WHERE project=?1 AND pending IS NOT NULL", [project], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((id, result)) = waiting {
        // Advice that no longer holds, for example because a verdict was withdrawn, is taken back.
        if let Some(a) = past.iter().find(|a| a.id == id && !result) {
            if refresh(c, project, now, now)? && !measure(c, project, a.pattern, now - WINDOW, now, now)?.recurs(a.pattern, now) {
                c.execute("DELETE FROM improvement_advisories WHERE id=?1", [id])?;
            }
        }
        return Ok(());
    }
    let last: Option<i64> = c.query_row(
        "SELECT max(max(sent_at, coalesce(told_at,0), coalesce(given_at,0))) FROM improvement_advisories WHERE project=?1",
        [project],
        |r| r.get(0),
    )?;
    if last.is_some_and(|at| now - at < QUIET) {
        return Ok(());
    }
    // Threads that change all the time are only read once an hour. Before anything is said, all that
    // changed is read, in this same transaction, or it waits for a later pass.
    let due = past.iter().any(|a| a.told.is_none() && a.change.as_ref().is_some_and(|c| now >= c.applied + WINDOW + SETTLED && now <= c.asked - WINDOW + RETAIN));
    if !due && patterns(c, project, &past, now)?.is_empty() || !refresh(c, project, now, now)? {
        return Ok(());
    }
    let mut results = vec![];
    for a in past.iter().filter(|a| a.told.is_none()) {
        let (Some(change), Some(r)) = (&a.change, outcome(c, project, a, now)?) else { continue };
        if r.result != Outcome::Unknown {
            results.push((a, change, r));
        }
    }
    results.sort_by_key(|(a, _, r)| (r.result != Outcome::Regression, a.id));
    if let Some((a, change, r)) = results.first() {
        let n = |n: usize| n as i64;
        c.execute(
            "UPDATE improvement_advisories SET result=?2, told_at=?3, before_hits=?4, before_total=?5, after_hits=?6, after_total=?7, pending=?8 WHERE id=?1",
            params![a.id, r.result.key(), now, n(r.before.hits.len()), n(r.before.total), n(r.after.hits.len()), n(r.after.total), report(a, &change.revision, r)],
        )?;
        return Ok(());
    }
    let found = patterns(c, project, &past, now)?;
    let Some((pattern, m)) = found.into_iter().max_by(|a, b| a.1.share().total_cmp(&b.1.share())) else { return Ok(()) };
    c.execute(
        "INSERT INTO improvement_advisories(project, pattern, sent_at, hits, total) VALUES(?1,?2,?3,?4,?5)",
        params![project, pattern.key(), now, m.hits.len() as i64, m.total as i64],
    )?;
    let id = c.last_insert_rowid();
    c.execute("UPDATE improvement_advisories SET pending=?2 WHERE id=?1", params![id, advice(id, pattern, &m, without_verdict(c, project, &m.hits)?)])?;
    c.execute(
        "DELETE FROM improvement_advisories WHERE project=?1 AND id NOT IN (SELECT id FROM improvement_advisories WHERE project=?1 ORDER BY id DESC LIMIT ?2)",
        params![project, KEEP],
    )?;
    Ok(())
}

/// This project's advisories and what followed, for its coordinator. Reads only.
pub(crate) fn list(st: &AppState, project: &str, now: i64) -> Result<Value> {
    let c = st.store.conn();
    let mut out = vec![];
    if c.table_exists(None, "improvement_advisories")? {
        for a in &advisories(&c, project)? {
            let mut row = json!({"id": format!("IMP-{}", a.id), "pattern": a.pattern.title(), "sent": day(a.sent_at),
                "counted": a.pattern.counted(), "found": {"cases": a.hits, "of": a.total}, "change": "none confirmed by the user", "result": Outcome::Unknown.key()});
            if let Some(change) = &a.change {
                row["change"] = json!({"revision": change.revision, "confirmed": day(change.applied)});
            }
            if let Some(t) = &a.told {
                row["result"] = json!(t.result.key());
                row["compared"] = json!(day(t.at));
                row["before"] = json!({"cases": t.before.0, "of": t.before.1});
                row["after"] = json!({"cases": t.after.0, "of": t.after.1});
            } else if let Some(r) = outcome(&c, project, a, now)? {
                let side = |m: &Measure| json!({"from": day(m.from), "to": day(m.to), "cases": m.hits.len(), "of": m.total, "unknown": m.unread, "not_over": m.open, "went_on_past_the_end": m.crossing});
                (row["before"], row["after"]) = (side(&r.before), side(&r.after));
                row["result"] = json!(r.result.key());
                if !r.why.is_empty() {
                    row["unknown_because"] = json!(r.why);
                }
            }
            out.push(row);
        }
    }
    Ok(json!({"advisories": out, "note": NOT_APPROVAL}))
}

#[cfg(test)]
#[path = "improvement_tests.rs"]
mod tests;
