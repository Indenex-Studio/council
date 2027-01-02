//! A copy of unapproved work on GitHub, so that a broken disk doesn't take it along.
//!
//! A local worker's commits leave this computer when their review or pull request needs them. Work
//! that waits for the user's answer can sit here for days before that. So the heartbeat copies each
//! such worker's newest commit to a ref of its own, under `refs/council/unapproved/`.
//!
//! It is a copy and nothing more. It isn't a branch, so GitHub doesn't list it, runs no workflow for
//! it and can't open a pull request from it; and Council's reviews and publishing never look there.
//! It goes only to the project's own repository, only while GitHub says that one is private, and only
//! when Council may write to GitHub without asking. Commits that the worker started from and that the
//! user never pushed are the user's to publish: such work isn't copied.
//!
//! A copy is never forced or deleted. After a rewrite, the new history gets a ref of its own beside the
//! old one. Uncommitted changes, and workers on other computers, aren't covered.
use super::{autopilot, git, publication, AppState, Sink, Thread};
use crate::github::publication::{push_copy, Destination, NotPrivate, COPIES};
use crate::store::now_ms;
use anyhow::{Context, Result};
use rusqlite::params;
use std::path::Path;
use std::sync::Arc;

/// Of this worker's steps, the ones that say which commit is copied, and where to.
const COPIED: &str = "work-copy";
/// Why there is no copy was said, once for each reason.
const WHY_NOT: &str = "no-work-copy:";
/// Workers looked at in one heartbeat pass (every 30 seconds). A look takes Git about half a second.
const PER_PASS: usize = 5;
/// A commit that isn't copied is looked at again after this: its base may have been pushed since.
const LOOK_AGAIN_MS: i64 = 10 * 60_000;

fn allowed(st: &AppState) -> bool {
    let s = st.settings();
    s.copy_unapproved_work && s.github_enabled && !s.github_confirm_writes
}

/// A local worker whose commits may be waiting for somebody.
fn covers(st: &AppState, t: &Thread) -> bool {
    t.kind == "worker" && !t.cloud && t.status != "done" && t.branch.is_some()
        && matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push")
        && t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_none() && Path::new(w).is_dir())
        && st.store.project(&t.project_id).is_ok_and(|p| p.github_repo.is_some())
        && !super::pause::is(st, &t.project_id)
        && !crate::orchestration::archive::is_archived(&st.store.conn(), &t.id)
}

#[derive(Debug, PartialEq)]
enum Work {
    /// Nothing that isn't on GitHub, as far as this checkout knows.
    Safe,
    /// It builds on commits that the user never pushed, or that can't be ruled out.
    OnLocalBase,
    Here { head: String, commits: i64 },
}

fn work(t: &Thread) -> Result<Work> {
    let wt = Path::new(t.worktree_path.as_deref().context("Missing worktree")?);
    let head = publication::local_head(t)?;
    let missing = |commit: &str| -> Result<i64> {
        git::git(wt, &["rev-list", "--count", commit, "--not", "--remotes=origin"])?.trim().parse().context("Invalid Git commit count")
    };
    let commits = missing(&head)?;
    if commits == 0 {
        return Ok(Work::Safe);
    }
    let lines = |args: &[&str]| -> Result<Vec<String>> { Ok(git::git(wt, args)?.lines().map(|l| l.trim().to_owned()).collect()) };
    // Where the worker's branch began. Without that, nobody can tell whose its commits are.
    let branch = format!("refs/heads/{}", t.branch.as_deref().context("Missing branch")?);
    let Some(mut began) = lines(&["rev-list", "-g", &branch, "--"])?.pop().map(|first| vec![first]) else { return Ok(Work::OnLocalBase) };
    let base = format!("refs/heads/{}", t.base.as_deref().context("Missing base")?);
    // It was there when the worker started. Renamed or deleted, it can't say any more what was the user's.
    if lines(&["for-each-ref", "--format=%(refname)", &base])?.is_empty() {
        return Ok(Work::OnLocalBase);
    }
    // All of them, for histories that were merged more than once.
    began.extend(lines(&["merge-base", "--all", &base, &head])?);
    // And wherever the base has been: the user may have taken commits off it since, which the
    // worker had started from or merged.
    let own: std::collections::HashSet<String> = lines(&["rev-list", &head, "--not", "--remotes=origin"])?.into_iter().collect();
    if lines(&["rev-list", "-g", &base, "--"])?.iter().any(|tip| own.contains(tip)) {
        return Ok(Work::OnLocalBase);
    }
    for start in began {
        if missing(&start)? > 0 {
            return Ok(Work::OnLocalBase);
        }
    }
    Ok(Work::Here { head, commits })
}

/// The newest copy: its commit and its ref.
fn latest(st: &AppState, thread: &str) -> Result<Option<(String, String)>> {
    Ok(autopilot::history(st, thread)?.into_iter().filter(|c| c.action == COPIED).max_by_key(|c| c.created_at).and_then(|c| Some((c.sha, c.detail?))))
}

/// The ref for `head`: the one of the last copy if the worker only added to that, else a new one.
fn place(t: &Thread, head: &str, last: Option<&(String, String)>) -> Result<String> {
    let wt = Path::new(t.worktree_path.as_deref().context("Missing worktree")?);
    if let Some((sha, reference)) = last {
        if git::git(wt, &["merge-base", "--is-ancestor", sha, head]).is_ok() {
            return Ok(reference.clone());
        }
    }
    let id: String = t.id.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
    Ok(format!("{COPIES}t{}-{id}/{}", t.number, &head[..12]))
}

/// Where a worker's commits are, for those who find its issue free again.
pub(super) fn whereabouts(st: &AppState, t: &Thread) -> String {
    let commits = super::delivery_of(t).map_or(0, |d| d.commits);
    if commits == 0 {
        return "Worker removed.".into();
    }
    let copy = latest(st, &t.id).ok().flatten().map(|(_, r)| format!(", copy at {r}")).unwrap_or_default();
    format!("Worker removed. {commits} commit(s) stay on branch {} on its computer{copy}.", t.branch.as_deref().unwrap_or_default())
}

pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    if !allowed(st) {
        return;
    }
    let mut looks = 0;
    for t in st.store.threads(None).unwrap_or_default() {
        if !covers(st, &t) {
            continue;
        }
        // One cheap question for each worker. Most have nothing new.
        let now = {
            let wt = t.worktree_path.clone().unwrap_or_default();
            tokio::task::spawn_blocking(move || git::git(Path::new(&wt), &["rev-parse", "--verify", "HEAD"])).await
        };
        let Ok(Ok(now)) = now else { continue };
        let now = now.trim();
        if autopilot::completed_at(st, &t.id, now, COPIED).is_some()
            || !super::clear_sweep::due_every(st, format!("copy-look:{}:{now}", t.id), LOOK_AGAIN_MS) {
            continue;
        }
        if looks == PER_PASS {
            // Not looked at after all: first in line in the next pass.
            st.claude_polls.lock().unwrap_or_else(|p| p.into_inner()).remove(&format!("copy-look:{}:{now}", t.id));
            return;
        }
        looks += 1;
        let looked = {
            let t = t.clone();
            tokio::task::spawn_blocking(move || work(&t)).await
        };
        let (head, commits) = match looked {
            Ok(Ok(Work::Here { head, commits })) => (head, commits),
            Ok(Ok(Work::OnLocalBase)) => {
                explain(st, sink, &t, "base", &format!("it seems to contain commits from your own `{}` that aren't on GitHub, and a copy would publish those too. Once those are pushed, Council makes the copy", t.base.as_deref().unwrap_or_default()));
                continue;
            }
            // Also a checkout that can't be read now, in a rebase, say: its next commit is looked at again.
            _ => continue,
        };
        let last = latest(st, &t.id).ok().flatten();
        if autopilot::completed_at(st, &t.id, &head, COPIED).is_some() || !super::clear_sweep::due(st, format!("copy:{}:{head}", t.id)) {
            continue;
        }
        match copy(st, &t, &head, last.as_ref()).await {
            Ok(url) => {
                if last.is_none() {
                    let s = if commits == 1 { "" } else { "s" };
                    super::note(st, sink, &t.id, &format!("Council keeps a copy of this worker's work on GitHub until it is approved ({commits} commit{s} so far): {url}. It is only a copy: on no branch and in no pull request, so nothing reviews or merges it. New commits are added to it."));
                }
            }
            // The worker committed again meanwhile: the next pass copies that.
            Err(_) if publication::local_head(&t).map_or(true, |now| now != head) => {}
            Err(e) => {
                eprintln!("council: couldn't copy the work of thread {}: {e:#}", t.number);
                if let Some(public) = e.downcast_ref::<NotPrivate>() {
                    explain(st, sink, &t, "public", &public.to_string());
                } else if !autopilot::may_pass(&e) || format!("{e:#}").contains("git push timed out") {
                    explain(st, sink, &t, "failed", &format!("{e:#}. Council tries again every half hour"));
                }
            }
        }
    }
}

/// Say once in the worker's thread why its newest commits are only on this computer.
fn explain(st: &AppState, sink: &Sink, t: &Thread, key: &str, why: &str) {
    let last = latest(st, &t.id).ok().flatten();
    // Work that had no copy when this was first said may have got one since.
    let step = format!("{WHY_NOT}{key}{}", if last.is_some() { ":newer" } else { "" });
    if autopilot::completed_at(st, &t.id, "", &step).is_some() {
        return;
    }
    autopilot::record(st, &t.id, "", &step);
    let text = match last {
        None => format!("This worker's commits are only on this computer. Council couldn't keep a copy on GitHub: {why}."),
        Some((sha, place)) if key == "public" => format!("Council stopped copying this worker's work to GitHub: {why} any more. Its earlier copy is still there, so others may be able to see that unapproved work: commit {sha} at `{place}`. `git push origin --delete {place}` takes it off the repository, but GitHub may keep showing the commit to anyone who has its address. If it contains a password or key, replace that. Newer commits are only on this computer."),
        Some((sha, _)) => format!("This worker's commits after {} are only on this computer. Council couldn't add them to the copy on GitHub: {why}.", &sha[..8.min(sha.len())]),
    };
    super::note(st, sink, &t.id, &text);
}

/// Copy `head` and return its address on GitHub.
async fn copy(st: &AppState, t: &Thread, head: &str, last: Option<&(String, String)>) -> Result<String> {
    let mut t = t.clone();
    crate::github::reservation::verify(st, &mut t).await?;
    let repo = st.store.project(&t.project_id)?.github_repo.context("The project isn't on GitHub")?;
    let destination = Destination::for_worker(st, &t, &repo).await?;
    let reference = place(&t, head, last)?;
    let (wt, branch) = (t.worktree_path.as_deref().context("Missing worktree")?, t.branch.as_deref().context("Missing branch")?);
    push_copy(st, &destination, Path::new(wt), branch, head, &reference, || {
        anyhow::ensure!(allowed(st), "Council may no longer copy work to GitHub by itself");
        super::pause::going(st, &t.project_id)?;
        st.store.check_worker_target(&t, None)
    }).await?;
    st.store.conn().execute(
        "INSERT OR REPLACE INTO autopilot_actions(thread_id,sha,action,detail,created_at,completed) VALUES(?1,?2,?3,?4,?5,1)",
        params![t.id, head, COPIED, reference, now_ms()],
    )?;
    Ok(format!("https://github.com/{}/commit/{head}", destination.canonical()))
}
