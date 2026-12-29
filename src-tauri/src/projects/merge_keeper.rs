//! Keeps the merge robot of a project's repository going.
//!
//! In a repository that merges `cleared` pull requests by a workflow of its own, that robot can stop
//! short: GitHub drops most runs of its timer, it gives up on checks that failed long ago, and nobody
//! watches it. Council never merges. It only does what gets the robot there:
//!
//! 1. A cleared pull request that sits finished and unmerged gets a new pass of the robot.
//! 2. When that doesn't help, GitHub merges the main branch into it once, so its checks run afresh.
//! 3. When it is stuck after that too, or clashes with main, the coordinator is told once.
//!
//! What the robot makes of a pull request stays its own decision. One on hold is left alone.
use super::{auto_publish, autopilot, clear_sweep, coordinator, instructions, player_reports, AppState, Sink};
use crate::github::clearance;
use crate::github::publication::Destination;
use crate::github::robot::{self, Checks, Pr};
use crate::store::{now_ms, Project, Thread};
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension};
use std::sync::Arc;

const MINUTE: i64 = 60_000;
/// How often one repository is looked at.
const EVERY: i64 = 5 * MINUTE;
/// The robot acts by itself on checks that have just finished.
const ITS_TURN: i64 = 20 * MINUTE;
/// Between two passes, whoever started them.
const PASS: i64 = 30 * MINUTE;
/// How long passes alone get, from when the checks ended or Council first saw this commit. With
/// failed checks the robot may be running them again; a green one may wait in a merge queue.
const RED: i64 = 120 * MINUTE;
const GREEN: i64 = 180 * MINUTE;
/// A pull request that got main and is stuck again within this time has a problem of its own.
const DAY: i64 = 24 * 60 * MINUTE;
/// Pull requests that get main within `PASS`: each one costs a full run of the checks.
const UPDATES: i64 = 2;
/// Updates one pull request gets in `WEEKS`, however its checks end. More won't help it.
const TRIES: i64 = 2;
const WEEKS: i64 = 14 * DAY;
/// Checks that haven't ended by then most likely have no runner.
const QUEUED: i64 = 6 * 60 * MINUTE;
/// How often a pull request that was reported is read again: its checks may have been run again.
const REPORTED: i64 = 60 * MINUTE;
/// A pass that hasn't ended by then has no runner.
const HUNG: i64 = 60 * MINUTE;

#[cfg(not(test))]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(test)]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(10);

/// What was done, by repository and pull request (0 for the repository itself).
fn table(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS merge_keeper(
            repo TEXT NOT NULL, number INTEGER NOT NULL, key TEXT NOT NULL, action TEXT NOT NULL, at INTEGER NOT NULL,
            PRIMARY KEY(repo, number, key, action))",
    )?;
    Ok(())
}

struct Book<'a> {
    st: &'a AppState,
    repo: &'a str,
    /// The name the project has for it, which GitHub may redirect.
    configured: &'a str,
    now: i64,
}

impl Book<'_> {
    fn at(&self, number: i64, key: &str, action: &str) -> Result<Option<i64>> {
        Ok(self.st.store.conn().query_row(
            "SELECT at FROM merge_keeper WHERE repo=?1 AND number=?2 AND key=?3 AND action=?4",
            params![self.repo, number, key, action],
            |r| r.get(0),
        ).optional()?)
    }

    fn write(&self, number: i64, key: &str, action: &str) -> Result<()> {
        self.st.store.conn().execute("INSERT OR REPLACE INTO merge_keeper VALUES(?1,?2,?3,?4,?5)", params![self.repo, number, key, action, self.now])?;
        Ok(())
    }

    fn drop(&self, number: i64, key: &str, action: &str) -> Result<()> {
        self.st.store.conn().execute("DELETE FROM merge_keeper WHERE repo=?1 AND number=?2 AND key=?3 AND action=?4", params![self.repo, number, key, action])?;
        Ok(())
    }

    /// The workers of a pull request. They can belong to another project with the same repository,
    /// and know that by an older name.
    fn workers(&self, number: i64, url: &str) -> Result<Vec<Thread>> {
        let saved = [url.to_owned(), format!("https://github.com/{}/pull/{number}", self.configured)];
        Ok(self.st.store.threads(None)?.into_iter()
            .filter(|t| t.kind == "worker" && t.pr_url.as_ref().is_some_and(|u| {
                let before = t.proven_original(self.configured).ok().flatten().map(|old| format!("https://github.com/{old}/pull/{number}"));
                saved.iter().chain(&before).any(|s| s.eq_ignore_ascii_case(u))
            })).collect())
    }

    /// When Council first saw this commit waiting.
    fn seen(&self, number: i64, head: &str) -> Result<i64> {
        if let Some(at) = self.at(number, head, "seen")? {
            return Ok(at);
        }
        self.write(number, head, "seen")?;
        Ok(self.now)
    }

    /// Whether this pull request has had its updates with main, whatever its commit was then.
    fn updated_enough(&self, number: i64) -> Result<bool> {
        let (last, lately): (Option<i64>, i64) = self.st.store.conn().query_row(
            "SELECT max(at), count(*) FROM merge_keeper WHERE repo=?1 AND number=?2 AND action='updated' AND at>?3",
            params![self.repo, number, self.now - WEEKS],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(last.is_some_and(|at| self.now - at < DAY) || lately >= TRIES)
    }

    fn updated_ever(&self, number: i64) -> Result<bool> {
        Ok(self.st.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM merge_keeper WHERE repo=?1 AND number=?2 AND action='updated')", params![self.repo, number], |r| r.get(0))?)
    }

    fn updates_since(&self, since: i64) -> Result<i64> {
        Ok(self.st.store.conn().query_row("SELECT count(*) FROM merge_keeper WHERE repo=?1 AND action='updated' AND at>?2", params![self.repo, since], |r| r.get(0))?)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Wait,
    Pass,
    Update,
    Report(String),
}

/// `seen` is when Council first saw this commit, `updated` whether main went in lately or often enough.
fn decide(pr: &Pr, robot: bool, seen: i64, updated: bool, now: i64) -> Step {
    if pr.conflict {
        // The robot, or the worker, may settle the clash.
        return if now - seen < RED { Step::Wait } else { Step::Report("it clashes with the main branch. Its worker has to merge main and settle that".into()) };
    }
    let (ended, limit, problem) = match &pr.checks {
        Checks::Running => return Step::Wait,
        Checks::Red(names, ended) => (*ended, RED, format!("these checks fail: {}", some(names))),
        Checks::Green(ended) => (ended.unwrap_or(0), GREEN, "its checks pass, but the repository's merge robot doesn't merge it".to_owned()),
    };
    let idle = now - ended.max(seen);
    if idle < ITS_TURN {
        return Step::Wait;
    }
    if idle < limit {
        return Step::Pass;
    }
    if !robot && matches!(pr.checks, Checks::Green(_)) {
        return Step::Report("its checks pass, but the repository has no active auto-merge workflow, so nothing merges it".into());
    }
    if updated { Step::Report(format!("{problem}, also after the main branch was merged in")) } else { Step::Update }
}

fn some(names: &[String]) -> String {
    let more = names.len().saturating_sub(5);
    let shown = names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{shown} and {more} more") } else { shown }
}

pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    run_at(st, sink, now_ms()).await
}

pub(super) async fn run_at(st: &Arc<AppState>, sink: &Sink, now: i64) {
    if !clear_sweep::allowed(st) {
        return;
    }
    let mut done = std::collections::HashSet::new();
    let mut projects = st.store.projects().unwrap_or_default();
    // Of several projects with one repository, one with a coordinator hears about it.
    projects.sort_by_key(|p| !matches!(st.store.seat_thread(&p.id, "coordinator"), Ok(Some(_))));
    for p in projects {
        let Some(repo) = p.github_repo.clone() else { continue };
        if !done.insert(repo.to_lowercase()) || !due(st, &repo, now, EVERY) {
            continue;
        }
        if let Err(e) = keep(st, sink, &p, &repo, now).await {
            eprintln!("council: couldn't look after the merge robot of {repo}: {e:#}");
        }
    }
}

fn due(st: &AppState, what: &str, now: i64, every: i64) -> bool {
    let mut polls = st.claude_polls.lock().unwrap_or_else(|p| p.into_inner());
    let key = format!("robot:{what}");
    if polls.get(&key).is_some_and(|at| now - at < every) {
        return false;
    }
    polls.insert(key, now);
    true
}

async fn keep(st: &Arc<AppState>, sink: &Sink, p: &Project, repo: &str, now: i64) -> Result<()> {
    {
        let c = st.store.conn();
        table(&c)?;
        // `turned_down` reads it, and takes a missing table for a commit that was turned down.
        autopilot::init(&c)?;
    }
    let destination = Destination::resolve(st, repo).await?;
    let repo = destination.canonical();
    let base = robot::default_branch(st, repo).await?;
    let book = Book { st, repo, configured: destination.configured(), now };
    let mut waiting = vec![];
    let mut stuck = false;
    let mut paused = super::pause::is(st, &p.id);
    for (number, url, head) in robot::cleared(st, repo, &base).await? {
        // A pass merges whatever has the label, so what must not merge loses it first.
        let workers = book.workers(number, &url)?;
        let owner = workers.last().and_then(|t| st.store.project(&t.project_id).ok());
        let p = owner.as_ref().unwrap_or(p);
        // One pass merges every cleared pull request, so none runs while one of them has to wait.
        paused |= super::pause::is(st, &p.id);
        match unlabel(st, sink, p, &book, &workers, (number, &url, &head)).await {
            Ok(taken) => {
                book.drop(number, "", "label-fails")?;
                if taken {
                    continue;
                }
            }
            Err(e) => {
                stuck = true;
                eprintln!("council: couldn't take `cleared` off {url}: {e:#}");
                let since = book.at(number, "", "label-fails")?;
                if since.is_none() {
                    book.write(number, "", "label-fails")?;
                }
                // GitHub being away for a moment, or a commit pushed just now, is no news.
                if since.is_some_and(|at| now - at >= HUNG) {
                    tell_daily(st, sink, p, &book, &format!("label-on:{number}"), format!("{url} must not merge now, but Council can't take `cleared` off it ({e:#}). Until that label is off, Council doesn't start the merge robot of {repo} or help its other cleared pull requests, because the robot would merge this one too. Have the label taken off on GitHub.")).await?;
                }
            }
        }
        if book.at(number, &head, "reported")?.is_none() || due(st, &url, now, REPORTED) {
            waiting.push(url);
        }
    }
    if stuck || paused || waiting.is_empty() {
        return Ok(());
    }
    let robot = robot::find(st, repo).await?;
    let mut pass = false;
    for url in waiting {
        match look(st, sink, p, &book, &base, robot.is_some(), &url).await {
            Ok(wants) => pass |= wants,
            // The others don't wait for this one.
            Err(e) => eprintln!("council: couldn't look after {url}: {e:#}"),
        }
    }
    match robot {
        Some(id) if pass => start(st, sink, p, &book, id, &base).await,
        _ => Ok(()),
    }
}

/// The worker this commit was turned down for, unless Council cleared the same commit for another.
fn refused<'a>(st: &AppState, workers: &'a [Thread], head: &str) -> Option<&'a Thread> {
    if workers.iter().any(|t| autopilot::cleared(st, &t.id, head)) {
        return None;
    }
    workers.iter().find(|t| autopilot::turned_down(st, &t.id, head))
}

/// Take `cleared` off a pull request that Council knows must not merge: GitHub may have been away
/// when that was to happen. True when it was such a one; an error means that the label may still be on.
async fn unlabel(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, workers: &[Thread], (number, url, head): (i64, &str, &str)) -> Result<bool> {
    // A fix for a player's report that waits for the user's yes.
    let mut waits = false;
    for t in workers {
        if player_reports::ensure_may_merge(st, t).is_err() {
            player_reports::keep_uncleared(st, sink, t, book.repo, url).await?;
            waits = true;
        }
    }
    if waits {
        return Ok(true);
    }
    if let Some((t, why)) = workers.iter().find_map(|t| auto_publish::held(st, &t.id).map(|why| (t, why))) {
        let now = clearance::look(st, book.repo, url).await?;
        if now.open && now.labelled {
            // Otherwise it would look as if somebody had taken Council's own label off.
            for t in workers {
                autopilot::unsettle(st, &t.id, &now.head);
            }
            clearance::remove(st, book.repo, url).await?;
            tell(st, sink, p, format!("Took `cleared` off {url}: thread {} is on hold ({why}). If it should merge after all, call hold_pr with hold=false for that thread.", t.number)).await;
        }
        return Ok(true);
    }
    let Some(t) = refused(st, workers, head) else { return Ok(false) };
    // Taken off once for each commit: whoever puts it back means it.
    if book.at(number, head, "unlabelled")?.is_some() {
        return Ok(false);
    }
    if let Some(now) = clearance::remove_at(st, book.repo, url, head).await? {
        ensure!(!now.open || !now.labelled, "it has just got a new commit");
        return Ok(true);
    }
    let text = format!("Took `cleared` off {url}: its commit {head} was turned down after a review or by the user (thread {}). If somebody cleared it on purpose, they can put the label back, and Council leaves it on for this commit.", t.number);
    tell_once(st, sink, p, book, (number, head, "unlabelled"), text).await?;
    Ok(true)
}

/// See to one pull request. True when it needs a pass of the robot.
async fn look(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, base: &str, robot: bool, url: &str) -> Result<bool> {
    let Some(pr) = robot::read(st, book.repo, base, url).await? else { return Ok(false) };
    if let Some(at) = book.at(pr.number, &pr.head, "reported")? {
        let again = matches!(pr.checks, Checks::Red(_, ended) | Checks::Green(Some(ended)) if ended > at) && !pr.conflict;
        if !again {
            return Ok(false);
        }
        // Somebody ran its checks again, so it starts over.
        book.drop(pr.number, &pr.head, "reported")?;
        book.drop(pr.number, &pr.head, "seen")?;
    }
    let seen = book.seen(pr.number, &pr.head)?;
    let workers = book.workers(pr.number, url)?;
    let owner = workers.last().and_then(|t| st.store.project(&t.project_id).ok());
    let p = owner.as_ref().unwrap_or(p);
    // Its label should be off already. Council said so when it couldn't take it off.
    if refused(st, &workers, &pr.head).is_some() || workers.iter().any(|t| auto_publish::held(st, &t.id).is_some()) {
        return Ok(false);
    }
    if pr.checks == Checks::Running && book.now - seen >= QUEUED {
        let text = format!("The checks of {url} ({}) haven't ended for over {} hours. Most likely no runner takes them. It can't merge before they end.", pr.title, QUEUED / 60 / MINUTE);
        tell_once(st, sink, p, book, (pr.number, &pr.head, "queued"), text).await?;
    }
    match decide(&pr, robot, seen, book.updated_enough(pr.number)?, book.now) {
        Step::Wait => Ok(false),
        Step::Pass => Ok(true),
        // Its worker is about to push, and a merge would get in the way of that.
        _ if busy(st, &workers)? => Ok(false),
        // Paused since this pass began.
        _ if super::pause::is(st, &p.id) => Ok(false),
        Step::Update => {
            if book.updates_since(book.now - PASS)? >= UPDATES {
                return Ok(false);
            }
            // Written first: an update whose answer got lost may have gone through.
            book.write(pr.number, &pr.head, "updated")?;
            match robot::update(st, book.repo, &pr).await {
                Ok(()) => {
                    // Its checkout doesn't have the merge that GitHub made.
                    let local = if workers.iter().any(|t| !t.cloud) { " Before its worker pushes again, it has to merge its own branch from GitHub." } else { "" };
                    let why = match &pr.checks {
                        Checks::Red(names, _) => format!("these checks had failed: {}", some(names)),
                        _ => "it was green but didn't merge".into(),
                    };
                    tell(st, sink, p, format!("Had GitHub merge {base} into {url} ({}), because {why}. Its checks run again on that, and the repository merges it once they pass.{local}", pr.title)).await;
                }
                Err(e) if autopilot::may_pass(&e) => {
                    // The answer may have got lost on the way. A new commit shows that it went through.
                    tokio::time::sleep(LOOK_AGAIN).await;
                    if robot::read(st, book.repo, base, url).await.ok().flatten().is_none_or(|now| now.head == pr.head) {
                        book.drop(pr.number, &pr.head, "updated")?;
                    }
                    return Err(e);
                }
                Err(e) => report(st, sink, p, book, &pr, &workers, &format!("it is stuck, and GitHub couldn't merge {base} into it ({e:#})")).await?,
            }
            Ok(false)
        }
        Step::Report(problem) => {
            report(st, sink, p, book, &pr, &workers, &problem).await?;
            Ok(false)
        }
    }
}

fn busy(st: &AppState, workers: &[Thread]) -> Result<bool> {
    for t in workers {
        if clear_sweep::at_work(st, t) || t.status != "done" && autopilot::drives(st, t) || instructions::waiting(&st.store, &t.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn tell(st: &Arc<AppState>, sink: &Sink, p: &Project, text: String) {
    coordinator::note(st, sink, &p.id, format!("[Council] {text}")).await;
}

/// Say something once: the note and the record of it are stored together, and the note waits for a
/// coordinator if there is none yet.
async fn tell_once(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, (number, key, action): (i64, &str, &str), text: String) -> Result<bool> {
    let text = format!("[Council] {text}");
    let seq = {
        let c = st.store.conn();
        let tx = c.unchecked_transaction()?;
        if tx.execute("INSERT OR IGNORE INTO merge_keeper VALUES(?1,?2,?3,?4,?5)", params![book.repo, number, key, action, book.now])? == 0 {
            return Ok(false);
        }
        let seq = crate::store::insert_coordinator_note(&tx, &p.id, &text)?;
        tx.commit()?;
        seq
    };
    coordinator::hold_stored(st, &p.id, seq, text);
    if let Some(c) = st.store.seat_thread(&p.id, "coordinator")? {
        if c.status == "idle" && super::is_running(st, &c.id).await {
            coordinator::flush_notes(st, sink, &c, false).await;
        }
    }
    Ok(true)
}

/// The same, but again after a day if it still holds.
async fn tell_daily(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, action: &str, text: String) -> Result<()> {
    if book.at(0, "", action)?.is_some_and(|at| book.now - at >= DAY) {
        book.drop(0, "", action)?;
    }
    tell_once(st, sink, p, book, (0, "", action), text).await.map(|_| ())
}

/// Said once for each commit.
async fn report(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, pr: &Pr, workers: &[Thread], problem: &str) -> Result<()> {
    let who = workers.last().map(|t| format!(" It is the work of thread {}.", t.number)).unwrap_or_default();
    let local = if workers.iter().any(|t| !t.cloud) && book.updated_ever(pr.number)? { " GitHub merged the main branch into it, so that worker has to merge its own branch from GitHub before it pushes." } else { "" };
    let text = format!("{} ({}) is cleared but doesn't merge: {problem}.{who}{local} Council leaves it alone until it has a new commit or its checks ran again, so see that it gets fixed.", pr.url, pr.title);
    tell_once(st, sink, p, book, (pr.number, &pr.head, "reported"), text).await.map(|_| ())
}

/// Start a pass of the robot, unless there was one lately.
async fn start(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, robot: i64, base: &str) -> Result<()> {
    if book.at(0, "", "pass")?.is_some_and(|at| book.now - at < PASS) {
        return Ok(());
    }
    let runs = robot::passes(st, book.repo, robot).await?;
    if let Some(run) = runs.iter().find(|r| !r.ended) {
        if book.now - run.at >= HUNG {
            tell_once(st, sink, p, book, (0, &run.id.to_string(), "hung"), format!("The merge robot of {} has been in one pass for over an hour ({}). Cleared pull requests don't merge until it ends. Most likely no runner takes the job.", book.repo, run.url)).await?;
        }
        return Ok(());
    }
    if runs.first().is_some_and(|r| book.now - r.at < PASS) {
        return Ok(());
    }
    if runs.len() >= 3 && runs.iter().take(3).all(|r| r.failed) {
        tell_daily(st, sink, p, book, "failing", format!("The last three passes of {}'s merge robot failed ({}). Cleared pull requests don't merge until that is fixed.", book.repo, runs[0].url)).await?;
    }
    if super::pause::is(st, &p.id) {
        return Ok(());
    }
    book.write(0, "", "pass")?;
    match robot::start(st, book.repo, robot, base).await {
        Err(e) if !autopilot::may_pass(&e) => {
            tell_daily(st, sink, p, book, "no-start", format!("Council can't start the merge robot of {}: {e:#}. Cleared pull requests wait for its own timer.", book.repo)).await
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(checks: Checks) -> Pr {
        Pr { number: 7, url: "u".into(), title: "Work".into(), head: "a".into(), conflict: false, checks }
    }

    #[test]
    fn passes_first_then_main_then_the_coordinator() {
        let red = || pr(Checks::Red(vec!["Build".into()], 0));
        let step = |pr: &Pr, minutes: i64, updated: bool| decide(pr, true, 0, updated, minutes * MINUTE);
        assert_eq!(step(&red(), 19, false), Step::Wait);
        assert_eq!(step(&red(), 20, false), Step::Pass);
        assert_eq!(step(&red(), 120, false), Step::Update);
        assert_eq!(step(&pr(Checks::Green(Some(0))), 120, false), Step::Pass);
        assert_eq!(step(&pr(Checks::Green(None)), 180, false), Step::Update);
        assert_eq!(step(&pr(Checks::Running), 9999, false), Step::Wait);
        // Stuck again after main went in.
        assert!(matches!(step(&red(), 300, true), Step::Report(t) if t.contains("Build")));
        // Checks that failed days ago still get the robot's own passes first.
        assert_eq!(decide(&red(), true, 1000 * MINUTE, false, 1030 * MINUTE), Step::Pass);
        // Nothing would merge a green one without a robot, so main is no help.
        assert!(matches!(decide(&pr(Checks::Green(None)), false, 0, false, GREEN), Step::Report(_)));
        let clash = Pr { conflict: true, ..red() };
        assert_eq!(step(&clash, 119, false), Step::Wait);
        assert!(matches!(step(&clash, 120, false), Step::Report(_)));
    }
}
