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
use super::{autopilot, clear_sweep, coordinator, instructions, AppState, Sink};
use crate::github::publication::Destination;
use crate::github::robot::{self, Checks, Pr};
use crate::store::{now_ms, Project, Thread};
use anyhow::Result;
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
/// A pass that hasn't ended by then has no runner.
const HUNG: i64 = 60 * MINUTE;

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

    /// When Council first saw this commit waiting.
    fn seen(&self, number: i64, head: &str) -> Result<i64> {
        if let Some(at) = self.at(number, head, "seen")? {
            return Ok(at);
        }
        self.write(number, head, "seen")?;
        Ok(self.now)
    }

    /// The latest update of this pull request with main, whatever its commit was.
    fn updated(&self, number: i64) -> Result<Option<i64>> {
        Ok(self.st.store.conn().query_row("SELECT max(at) FROM merge_keeper WHERE repo=?1 AND number=?2 AND action='updated'", params![self.repo, number], |r| r.get(0))?)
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

/// `seen` is when Council first saw this commit, `updated` when it last had main merged into the
/// pull request.
fn decide(pr: &Pr, robot: bool, seen: i64, updated: Option<i64>, now: i64) -> Step {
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
    match updated {
        Some(at) if now - at < DAY => Step::Report(format!("{problem}, also after the main branch was merged in")),
        _ => Step::Update,
    }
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
        if !done.insert(repo.to_lowercase()) || !due(st, &repo, now) {
            continue;
        }
        if let Err(e) = keep(st, sink, &p, &repo, now).await {
            eprintln!("council: couldn't look after the merge robot of {repo}: {e:#}");
        }
    }
}

fn due(st: &AppState, repo: &str, now: i64) -> bool {
    let mut polls = st.claude_polls.lock().unwrap_or_else(|p| p.into_inner());
    let key = format!("robot:{repo}");
    if polls.get(&key).is_some_and(|at| now - at < EVERY) {
        return false;
    }
    polls.insert(key, now);
    true
}

async fn keep(st: &Arc<AppState>, sink: &Sink, p: &Project, repo: &str, now: i64) -> Result<()> {
    table(&st.store.conn())?;
    let destination = Destination::resolve(st, repo).await?;
    let repo = destination.canonical();
    let base = robot::default_branch(st, repo).await?;
    let book = Book { st, repo, configured: destination.configured(), now };
    let mut waiting = vec![];
    for (number, url, head) in robot::cleared(st, repo, &base).await? {
        if book.at(number, &head, "reported")?.is_none() {
            waiting.push(url);
        }
    }
    if waiting.is_empty() {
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

/// See to one pull request. True when it needs a pass of the robot.
async fn look(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, base: &str, robot: bool, url: &str) -> Result<bool> {
    let Some(pr) = robot::read(st, book.repo, base, url).await? else { return Ok(false) };
    let seen = book.seen(pr.number, &pr.head)?;
    // Its worker can belong to another project with the same repository, and know that by an older name.
    let saved = [url.to_owned(), format!("https://github.com/{}/pull/{}", book.configured, pr.number)];
    let workers: Vec<Thread> = st.store.threads(None)?.into_iter()
        .filter(|t| t.kind == "worker" && t.pr_url.as_ref().is_some_and(|u| saved.iter().any(|s| s.eq_ignore_ascii_case(u)))).collect();
    let owner = workers.last().and_then(|t| st.store.project(&t.project_id).ok());
    let p = owner.as_ref().unwrap_or(p);
    match decide(&pr, robot, seen, book.updated(pr.number)?, book.now) {
        Step::Wait => Ok(false),
        Step::Pass => Ok(true),
        // Its worker is about to push, and a merge would get in the way of that.
        _ if busy(st, &workers)? => Ok(false),
        Step::Update => {
            if book.updates_since(book.now - PASS)? >= UPDATES {
                return Ok(false);
            }
            // Written first: an update whose answer got lost may have gone through.
            book.write(pr.number, &pr.head, "updated")?;
            match robot::update(st, book.repo, &pr).await {
                Ok(()) => {
                    let why = match &pr.checks {
                        Checks::Red(names, _) => format!("these checks had failed: {}", some(names)),
                        _ => "it was green but didn't merge".into(),
                    };
                    tell(st, sink, p, format!("Had GitHub merge {base} into {url} ({}), because {why}. Its checks run again on that, and the repository merges it once they pass.", pr.title)).await;
                }
                Err(e) if autopilot::may_pass(&e) => {
                    book.drop(pr.number, &pr.head, "updated")?;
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

/// Said once for each commit.
async fn report(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, pr: &Pr, workers: &[Thread], problem: &str) -> Result<()> {
    book.write(pr.number, &pr.head, "reported")?;
    let who = workers.last().map(|t| format!(" It is the work of thread {}.", t.number)).unwrap_or_default();
    tell(st, sink, p, format!("{} ({}) is cleared but doesn't merge: {problem}.{who} Council leaves it alone until it has a new commit, so see that it gets fixed.", pr.url, pr.title)).await;
    Ok(())
}

/// Start a pass of the robot, unless there was one lately.
async fn start(st: &Arc<AppState>, sink: &Sink, p: &Project, book: &Book<'_>, robot: i64, base: &str) -> Result<()> {
    if book.at(0, "", "pass")?.is_some_and(|at| book.now - at < PASS) {
        return Ok(());
    }
    let runs = robot::passes(st, book.repo, robot).await?;
    if let Some(run) = runs.iter().find(|r| !r.ended) {
        if book.now - run.at >= HUNG && book.at(0, &run.id.to_string(), "hung")?.is_none() {
            book.write(0, &run.id.to_string(), "hung")?;
            tell(st, sink, p, format!("The merge robot of {} has been in one pass for over an hour ({}). Cleared pull requests don't merge until it ends. Most likely no runner takes the job.", book.repo, run.url)).await;
        }
        return Ok(());
    }
    if runs.first().is_some_and(|r| book.now - r.at < PASS) {
        return Ok(());
    }
    if runs.len() >= 3 && runs.iter().take(3).all(|r| r.failed) && book.at(0, "", "failing")?.is_none_or(|at| book.now - at >= DAY) {
        book.write(0, "", "failing")?;
        tell(st, sink, p, format!("The last three passes of {}'s merge robot failed ({}). Cleared pull requests don't merge until that is fixed.", book.repo, runs[0].url)).await;
    }
    book.write(0, "", "pass")?;
    match robot::start(st, book.repo, robot, base).await {
        Err(e) if !autopilot::may_pass(&e) => {
            if book.at(0, "", "no-start")?.is_none_or(|at| book.now - at >= DAY) {
                book.write(0, "", "no-start")?;
                tell(st, sink, p, format!("Council can't start the merge robot of {}: {e:#}. Cleared pull requests wait for its own timer.", book.repo)).await;
            }
            Ok(())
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
        let step = |pr: &Pr, minutes: i64, updated: Option<i64>| decide(pr, true, 0, updated, minutes * MINUTE);
        assert_eq!(step(&red(), 19, None), Step::Wait);
        assert_eq!(step(&red(), 20, None), Step::Pass);
        assert_eq!(step(&red(), 120, None), Step::Update);
        assert_eq!(step(&pr(Checks::Green(Some(0))), 120, None), Step::Pass);
        assert_eq!(step(&pr(Checks::Green(None)), 180, None), Step::Update);
        assert_eq!(step(&pr(Checks::Running), 9999, None), Step::Wait);
        // Stuck again after main went in, and long after that.
        assert!(matches!(step(&red(), 300, Some(60 * MINUTE)), Step::Report(t) if t.contains("Build")));
        assert_eq!(step(&red(), 3000, Some(60 * MINUTE)), Step::Update);
        // Checks that failed days ago still get the robot's own passes first.
        assert_eq!(decide(&red(), true, 1000 * MINUTE, None, 1030 * MINUTE), Step::Pass);
        // Nothing would merge a green one without a robot, so main is no help.
        assert!(matches!(decide(&pr(Checks::Green(None)), false, 0, None, GREEN), Step::Report(_)));
        let clash = Pr { conflict: true, ..red() };
        assert_eq!(step(&clash, 119, None), Step::Wait);
        assert!(matches!(step(&clash, 120, None), Step::Report(_)));
    }
}
