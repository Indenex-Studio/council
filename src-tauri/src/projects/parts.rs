//! Parts: separable work that another worker does for the owner of a deliverable (`delivery`).
//!
//! A part gets no review and no pull request of its own. Once its worker hands it in, Council gives
//! the commit to the owner, who takes it into the one branch that is reviewed. The handover stays
//! open until the commit really is in the owner's branch, or the coordinator settles it, and the
//! owner's work isn't reviewed before that.
use super::{autopilot, coordinator, delivery, git, note, Sink, Thread};
use crate::orchestration::{dispatch, planner};
use crate::state::AppState;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

/// Check a proposed part before anything starts: it needs an owner that can still take it in, an
/// output, a reason to run at the same time, and files that the owner doesn't write itself.
pub(crate) fn check(st: &AppState, project: &str, args: &Value, owner: &Thread) -> Result<()> {
    let has = |k: &str| args[k].as_str().is_some_and(|v| !v.trim().is_empty());
    ensure!(has("output") && has("why_parallel"), "A part needs `output` (what it hands over) and `why_parallel` (what doing it at the same time saves). Without a real reason, leave the work with its owner");
    ensure!(args["dependencies"].as_array().is_none_or(Vec::is_empty) || !args["dependencies"].as_array().unwrap().iter().any(|d| d == &json!(owner.id)), "A part can't wait for its own owner to finish");
    ensure!(owner.project_id == project && delivery::enrolled(&st.store, &owner.id)?, "Thread {} doesn't own a deliverable, so nobody would take the part in", owner.number);
    ensure!(owner.status != "done", "Thread {} is already done", owner.number);
    ensure!(owner.pr_url.is_none(), "Thread {} already has its pull request, which could merge without the part. Give the work to it with message_worker, or start separate work", owner.number);
    ensure!(delivery::part(&st.store, &owner.id)?.is_none(), "Thread {} is a part itself. Give the work to the owner of the whole", owner.number);
    let files = |v: &Value| -> Vec<String> { v["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(String::from)).collect() };
    let mine = files(args);
    ensure!(!mine.is_empty(), "A part needs `files`: the paths only it writes");
    let mut theirs = files(&dispatch::facts(&st.store, &owner.id)?);
    ensure!(!theirs.is_empty(), "Thread {} reserves the whole project, so nothing can run beside it. Leave this with it", owner.number);
    theirs.extend(delivery::extra_files(&st.store, &owner.id)?);
    if let Some((a, b)) = mine.iter().find_map(|a| theirs.iter().find(|b| planner::shares(a, b)).map(|b| (a, b))) {
        anyhow::bail!("{a} overlaps {b}, which thread {} writes itself, so the part would only wait for it. Leave this with the owner, or pick a part with files of its own", owner.number);
    }
    Ok(())
}

/// Whether both workers commit to the project's repository on this computer.
fn local_here(t: &Thread) -> bool {
    !t.cloud && t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_none())
}

/// A part was handed in at `head`: get the commit to where its owner can reach it, and tell the
/// owner. Safe to run again: each commit goes over once, and a failure is tried again later.
pub(super) async fn hand_over(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str) -> Result<()> {
    let part = delivery::part(&st.store, &t.id)?.context("Not a part")?;
    if !part.open() {
        if part.sha.as_deref() == Some(head) {
            if part.state == "integrated" {
                super::mark_done_if(st, sink, t).await?;
            }
            return Ok(());
        }
        // Settled by hand before it handed anything in, or dropped: nobody wants more of it unless the
        // coordinator says so. Newer work of a part that is in goes to the owner like the first did.
        if part.state != "integrated" || part.sha.is_none() {
            let text = format!("Thread {} handed in {} for its part ({}), which was already settled as {}. Nobody takes that commit in. If it is needed, start a worker for it. Otherwise mark the thread done.", t.number, &head[..8], part.output, part.state);
            autopilot::report_once(st, sink, t, head, "part-settled", &text)?;
            return Ok(());
        }
    }
    let owner = st.store.thread(&part.owner_id)?;
    if owner.status == "done" {
        let text = format!("Thread {} finished its part ({}) at {}, but its owner, thread {}, is already done. Nobody takes it in: start a worker for it, or settle it with settle_part.", t.number, part.output, &head[..8], owner.number);
        autopilot::report_once(st, sink, t, head, "part-orphan", &text)?;
        return Ok(());
    }
    if part.state == "handed" && part.sha.as_deref() == Some(head) {
        return Ok(());
    }
    let project = st.store.project(&t.project_id)?;
    let branch = t.branch.as_deref().context("Missing branch")?;
    let moved: Result<()> = match (local_here(&owner), local_here(t)) {
        (true, true) => Ok(()),
        (true, false) if t.cloud => {
            let repo = project.repo_path.clone().context("The project needs its local repository")?;
            let (part, sha) = (t.clone(), head.to_string());
            tokio::task::spawn_blocking(move || autopilot::fetch_cloud_commit(Path::new(&repo), &part, &sha).map(|_| ())).await?
        }
        (_, true) => autopilot::push_for_review(st, t, head).await,
        _ if t.cloud => Ok(()),
        _ => Err(anyhow::anyhow!("it ran on another computer")),
    };
    if let Err(e) = moved {
        let text = format!("Thread {} finished its part ({}) at {}, but Council couldn't get that commit to its owner, thread {} ({e:#}). It is still outstanding, and Council keeps trying.", t.number, part.output, &head[..8], owner.number);
        autopilot::report_once(st, sink, t, head, "part-blocked", &text)?;
        return Err(e);
    }
    let how = if local_here(&owner) { format!("`git merge {head}`: the commit is already in your repository") } else { format!("`git fetch origin {branch} && git merge {head}`") };
    let text = format!(
        "Part of your deliverable is ready: {} (thread {}, commit {head}). Take it into your branch now with {how}. Keep it as a merge so Council can see that it is in. Then run the tests it touches and go on. Your work is reviewed as a whole once every part is in.",
        part.output, t.number,
    );
    if owner.cloud {
        let step = format!("part:{}", t.id);
        if !autopilot::claim(st, &owner.id, head, &step, None)? {
            return Ok(());
        }
        autopilot::send_step(st, sink, &owner.id, &text, || autopilot::release(st, &owner.id, head, &step)).await?;
        autopilot::complete(st, &owner.id, head, &step);
    } else {
        // Kept until the owner reads it, across restarts. A newer commit of the part replaces it.
        let (key, request) = (format!("part:{}", t.id), format!("part:{}:{head}", t.id));
        super::instructions::issue(st, sink, &owner, &super::instructions::Request {
            sender: "Council", text: &text, key: Some(&key), request_id: Some(&request), for_commit: None, max_attempts: Some(10),
        }).await?;
    }
    delivery::set_part(&st.store, &t.id, "handed", Some(head))?;
    note(st, sink, &t.id, &format!("Handed {} to thread {}, which takes it into its branch.", &head[..8], owner.number));
    Ok(())
}

async fn contains(st: &AppState, owner: &Thread, head: &str, sha: &str) -> Result<bool> {
    if local_here(owner) {
        let wt = owner.worktree_path.clone().context("Missing worktree")?;
        let (head, sha) = (head.to_string(), sha.to_string());
        // An unknown commit isn't in the branch either.
        return Ok(tokio::task::spawn_blocking(move || git::git(Path::new(&wt), &["merge-base", "--is-ancestor", &sha, &head]).is_ok()).await?);
    }
    let project = st.store.project(&owner.project_id)?;
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let path = format!("repos/{repo}/compare/{sha}...{head}");
    Ok(crate::github::gh(st, &["api", &path, "-q", ".behind_by"].map(String::from)).await?.trim() == "0")
}

/// Settle the parts whose commit is in the owner's branch at `head`. Returns how many are still out.
pub(super) async fn take_in(st: &Arc<AppState>, sink: &Sink, owner: &Thread, head: &str) -> Result<usize> {
    let mut out = 0;
    for p in delivery::parts_of(&st.store, &owner.id)?.into_iter().filter(delivery::Part::open) {
        let sha = match (&p.state[..], &p.sha) {
            ("handed", Some(sha)) => sha.clone(),
            _ => { out += 1; continue }
        };
        if !contains(st, owner, head, &sha).await? {
            out += 1;
            continue;
        }
        settle(st, sink, &p, "integrated", &format!("Thread {} took it into its branch.", owner.number)).await?;
    }
    Ok(out)
}

/// End a part. Its worker is done with it, and its files are free.
pub(crate) async fn settle(st: &Arc<AppState>, sink: &Sink, p: &delivery::Part, state: &str, why: &str) -> Result<()> {
    if !delivery::set_part(&st.store, &p.thread_id, state, None)? {
        return Ok(());
    }
    note(st, sink, &p.thread_id, why);
    let t = st.store.thread(&p.thread_id)?;
    if t.status != "done" && !super::mark_done_if(st, sink, &t).await? {
        // It works on something newer. Its next pass finishes it, or hands that over.
        eprintln!("council: thread {} goes on after its part was settled", t.number);
    }
    Ok(())
}

/// Tell the coordinator once that the owner is ready but a part isn't in.
pub(super) fn report_missing(st: &AppState, sink: &Sink, owner: &Thread, head: &str) -> Result<()> {
    let open: Vec<String> = delivery::parts_of(&st.store, &owner.id)?.iter().filter(|p| p.open())
        .map(|p| format!("{} (thread {}, {})", p.output, st.store.thread(&p.thread_id).map_or(0, |t| t.number), p.state)).collect();
    let text = format!("Thread {} \"{}\" handed in {}, but it isn't reviewed yet: these parts aren't in its branch: {}. If one was taken in some other way or isn't needed, say so with settle_part.", owner.number, owner.title, &head[..8], open.join("; "));
    autopilot::report_once(st, sink, owner, head, "parts-missing", &text).map(|_| ())
}

/// For the coordinator's `settle_part`.
pub(crate) async fn settle_by_hand(st: &Arc<AppState>, sink: &Sink, t: &Thread, state: &str, reason: &str) -> Result<String> {
    ensure!(matches!(state, "integrated" | "dropped"), "state must be integrated or dropped");
    let p = delivery::part(&st.store, &t.id)?.with_context(|| format!("Thread {} isn't a part of anything", t.number))?;
    settle(st, sink, &p, state, &format!("The coordinator settled this part as {state}: {reason}")).await?;
    let (st2, sink2, owner) = (st.clone(), sink.clone(), p.owner_id.clone());
    autopilot::spawn_advance(st2, sink2, owner);
    coordinator::start_queued(st, sink).await;
    Ok(format!("Thread {} ({}) is settled as {state}.", t.number, t.title))
}
