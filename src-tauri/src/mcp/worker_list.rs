//! `list_workers`. A project can have more than a thousand workers, nearly all of them finished,
//! so the plain list leaves those out and says so. Reading where commits stand starts several git
//! processes for each worker (over SSH for another computer), so that happens side by side, away
//! from the async threads, and for a limited time.
use super::tools::{with_cloud_progress, worker_of};
use super::{Grant, Owner};
use crate::projects::{self, auto_publish, git::Delivery};
use crate::state::AppState;
use crate::store::Thread;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

/// How long the whole list waits for git.
const GIT_LIMIT: Duration = Duration::from_secs(20);
/// Workers whose git state is read at the same time, in all of Council: this computer's, and each
/// other computer's. They don't share places, because git on a computer that hangs takes minutes to
/// give up. A read that outlives its list keeps its place, so asking again can't pile up processes.
const HERE: usize = 6;
const AWAY: usize = 3;
static GIT_READS: Mutex<BTreeMap<String, Arc<Semaphore>>> = Mutex::new(BTreeMap::new());
const PAGE: u64 = 30;
const MOST: u64 = 100;

pub(super) fn fields() -> Value {
    json!({
        "finished": {"type": "boolean", "description": "true lists finished workers instead (marked done), newest first"},
        "search": {"type": "string", "description": "Only workers that match all of these words, finished or not, newest first: a number (T12, PR 184), or words from the title, branch or pull request URL"},
        "before": {"type": "integer", "description": "With finished or search: go on with workers older than this number"},
        "limit": {"type": "integer", "minimum": 1, "maximum": MOST, "description": "With finished or search: how many at most. Default 30"}
    })
}

pub(super) async fn list(st: &Arc<AppState>, g: &Grant, args: &Value) -> Result<String> {
    let threads = st.store.threads(Some(&g.project_id))?;
    let workers: Vec<Thread> = threads.iter()
        .filter(|t| t.kind == "worker" && (g.owner != Owner::Lead || worker_of(st, g, &t.id).is_ok()))
        .cloned().collect();
    let search = args["search"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let only_finished = args["finished"].as_bool().unwrap_or(false);

    let (picked, open, git, left_out) = if only_finished || search.is_some() {
        let before = match &args["before"] {
            Value::Null => i64::MAX,
            v => v.as_i64().or_else(|| v.as_str()?.trim().trim_start_matches(['T', 't']).parse().ok()).context("before must be a worker's number")?,
        };
        let limit = args["limit"].as_u64().unwrap_or(PAGE).clamp(1, MOST) as usize;
        let searched = workers.len();
        let mut found: Vec<Thread> = workers.into_iter().rev()
            .filter(|t| t.number < before && (!only_finished || t.status == "done") && search.is_none_or(|s| matches(t, s)))
            .collect();
        let older = found.len().saturating_sub(limit);
        found.truncate(limit);
        let missed = search.filter(|_| found.is_empty()).map(|s| json!({
            "searched": searched,
            "how": format!("No worker matches all of {s:?}{}. That doesn't prove the work was never done: try fewer or other words from its title or branch, or a number alone (T12 for a worker, #184 for a pull request or issue)", if args["before"].is_null() && !only_finished { "" } else { " with these arguments" })
        }));
        let left_out = missed.or_else(|| (older > 0).then(|| json!({"older": older, "how": format!("Call list_workers again with the same arguments and before={}", found.last().map_or(0, |t| t.number))})));
        let (open, git) = tokio::join!(auto_publish::open_now(st, &g.project_id, &found), git_states(&found, GIT_LIMIT));
        (found, open, git, left_out)
    } else {
        // A lead has a handful of workers, and sees all of them.
        let (mut picked, finished): (Vec<Thread>, Vec<Thread>) = workers.into_iter().partition(|t| t.status != "done" || g.owner == Owner::Lead);
        let (open, mut git) = tokio::join!(auto_publish::open_now(st, &g.project_id, &threads), git_states(&picked, GIT_LIMIT));
        // Finished work whose pull request is still open isn't settled yet.
        let (unsettled, finished): (Vec<Thread>, Vec<Thread>) = finished.into_iter()
            .partition(|t| t.pr_url.as_ref().is_some_and(|url| open.as_ref().is_some_and(|o| o.contains_key(url))));
        git.extend(git_states(&unsettled, GIT_LIMIT / 2).await);
        picked.extend(unsettled);
        picked.sort_by_key(|t| t.number);
        let left_out = (!finished.is_empty()).then(|| {
            let unread = open.is_none() && finished.iter().any(|t| t.pr_url.is_some());
            json!({
                "finished": finished.len(),
                "how": "These workers are done, which doesn't mean that their work is on GitHub: one that ran on a computer can have commits that were never pushed. List them with finished=true, or find one with search (T12, PR 184, or words from its title or branch), and look at delivery. read_worker and message_worker take their numbers too",
                "pull_requests": unread.then_some("Council couldn't read which pull requests are open, so some of them may still have an open pull request"),
            })
        });
        (picked, open, git, left_out)
    };
    // Reads the database a few times for each worker, and git for a queued review.
    let st = st.clone();
    tokio::task::spawn_blocking(move || {
        let rows: Vec<Value> = picked.iter().map(|t| row(&st, t, &open, git.get(&t.id))).collect();
        Ok(json!({"workers": rows, "left_out": left_out}).to_string())
    }).await?
}

/// The places for git on this worker's computer.
fn places(t: &Thread) -> Arc<Semaphore> {
    let device = t.worktree_path.as_deref().and_then(crate::devices::split).map_or("", |(d, _)| d);
    GIT_READS.lock().unwrap_or_else(|p| p.into_inner()).entry(device.into())
        .or_insert_with(|| Arc::new(Semaphore::new(if device.is_empty() { HERE } else { AWAY }))).clone()
}

/// All words have to match. A miss can make the coordinator do work twice, so numbers may be written
/// the usual ways: T12, (T12), thread 12, #184, PR 184, issue 7.
fn matches(t: &Thread, search: &str) -> bool {
    let text = [Some(t.title.as_str()), t.branch.as_deref(), t.pr_url.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ").to_lowercase();
    let pr = t.pr_url.as_deref().and_then(|u| u.rsplit('/').next()).and_then(|n| n.parse::<i64>().ok());
    let search = search.to_lowercase();
    let words: Vec<&str> = search.split_whitespace()
        .map(|w| w.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '#').trim_end_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty()).collect();
    // Its own title finds a worker, whatever numbers are in it.
    if words.len() > 1 && text.contains(search.trim()) { return true; }
    let mut rest = words.as_slice();
    while let Some((word, after)) = rest.split_first() {
        // What kind of number comes next, if these words say so.
        let kind = match rest {
            ["pull", "request", ..] => Some(("pr", 2)),
            ["thread" | "worker" | "pr" | "issue", ..] => Some((*word, 1)),
            _ => None,
        };
        let numbered = kind.and_then(|(kind, len)| Some((kind, len, rest.get(len)?.trim_start_matches(['#', 't']).parse::<i64>().ok()?)));
        if let Some((kind, len, n)) = numbered {
            let named = match kind { "pr" => pr == Some(n), "issue" => t.issue == Some(n), _ => t.number == n };
            if !named && !text.contains(&rest[..=len].join(" ")) { return false; }
            rest = &rest[len + 1..];
            continue;
        }
        rest = after;
        let any = |n: i64| t.number == n || t.issue == Some(n) || pr == Some(n);
        let found = *word == t.id || match (word.strip_prefix('t').and_then(|n| n.parse::<i64>().ok()), word.strip_prefix('#').and_then(|n| n.parse::<i64>().ok())) {
            // "T12" is one worker, not every branch with t12 in it.
            (Some(n), _) => t.number == n,
            (_, Some(n)) => any(n),
            _ => word.parse().is_ok_and(any) || text.contains(*word),
        };
        if !found { return false; }
    }
    !words.is_empty()
}

/// Where the commits of these workers stand. One that is missing here wasn't read in time.
pub(crate) async fn git_states(workers: &[Thread], limit: Duration) -> HashMap<String, Option<Delivery>> {
    let until = tokio::time::Instant::now() + limit;
    let mut states = HashMap::new();
    let mut running = tokio::task::JoinSet::new();
    for t in workers {
        if t.cloud || t.branch.is_none() {
            states.insert(t.id.clone(), None);
            continue;
        }
        let (t, places) = (t.clone(), places(t));
        running.spawn(async move {
            let place = places.acquire_owned().await.ok()?;
            tokio::task::spawn_blocking(move || {
                let _place = place;
                let state = projects::delivery_of(&t);
                (t.id, state)
            }).await.ok()
        });
    }
    while let Ok(Some(done)) = tokio::time::timeout_at(until, running.join_next()).await {
        states.extend(done.ok().flatten());
    }
    states
}

pub(crate) fn row(st: &AppState, t: &Thread, open: &auto_publish::Open, git: Option<&Option<Delivery>>) -> Value {
    let session = (projects::claude_cloud::applies(t) && t.status == "cloud_pending").then(|| projects::web_watch::summary(&st.store, t).ok()).flatten();
    let delivery = match git {
        Some(d) => json!(d.as_ref().map(|d| json!({"uncommitted": d.uncommitted, "commits": d.commits, "unpushed": d.unpushed, "pushed": d.pushed, "summary": d.summary()}))),
        None => json!({"unknown": "Council couldn't read its worktree in time. This says nothing about its work: read_worker shows its changes"}),
    };
    with_cloud_progress(t, json!({"id": t.id, "number": t.number, "title": t.title, "status": t.status, "backend": t.backend, "cloud": t.cloud, "cloud_monitor": t.cloud_monitor, "device": if t.cloud { "cloud" } else { t.worktree_path.as_deref().and_then(crate::devices::split).map(|(d, _)| d).unwrap_or("this") }, "last_activity": t.last_activity, "cloud_task": if t.cloud { t.session_id.clone() } else { None }, "branch": t.branch, "issue": t.issue, "pr_url": t.pr_url, "web_session": session, "publication": auto_publish::state(st, t, open),
        "deliverable": if projects::delivery::enrolled(&st.store, &t.id).unwrap_or(false) { projects::delivery::overview_of(st, t, crate::store::now_ms()).unwrap_or_default() } else { Value::Null },
        "leads": projects::leads::is_lead(&st.store, &t.id).unwrap_or(false).then(|| projects::leads::led(&st.store, &t.id).unwrap_or_default().iter().map(|w| w.number).collect::<Vec<_>>()),
        "led_by": projects::leads::lead_of(&st.store, &t.id).ok().flatten().map(|l| l.number),
        "look": projects::looks::summary(st, t),
        "delivery": delivery}))
}
