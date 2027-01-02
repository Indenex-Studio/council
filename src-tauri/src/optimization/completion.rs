//! Only an explicit owner decision can present a verified output to T224.
//! Keep the original input and dispatch identity separate from that output.
use super::{handoff as h, notices, work_queue as q};
use crate::{
    orchestration::dispatch,
    projects,
    state::AppState,
    store::{Item, Project, Store, Thread},
};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::path::Path;

pub(crate) struct Verified {
    worker: Thread,
    attempt: q::Attempt,
    state: (Project, Option<Item>, Option<Item>, Option<String>),
    sha: String,
}

fn binding(c: &Connection, t: &Thread) -> Result<Option<q::Attempt>> {
    Ok(c.query_row(
        "SELECT d.revision,d.attempt FROM optimization_dispatch d
         JOIN optimization_work_queue q ON q.project=d.project AND q.id=d.id AND q.generation=d.attempt
         WHERE d.project=? AND d.id=? AND d.generation=? AND json_extract(q.definition,'$.owner')=?
           AND json_extract(q.definition,'$.input_revision')=d.revision
           AND q.phase IN ('running','uncertain','launch_unknown','worker_missing')",
        params![t.project_id,t.id,t.generation,t.account_id],
        |r| Ok(q::Attempt {project:t.project_id.clone(), id:t.id.clone(),input_revision:r.get(0)?,generation:r.get(1)?})
    ).optional()?)
}

/// Do external reads before the writer transaction. Any unavailable evidence
/// leaves the queue held. A receipt or the worker's own report is insufficient.
pub(crate) async fn verify(st: &AppState, t: &Thread) -> Option<Verified> {
    if !notices::enabled(st) || t.kind != "worker" {
        return None;
    }
    let attempt = binding(&st.store.conn(), t).ok()??;
    let state = Store::result_state(&st.store.conn(), t).ok()?;
    let branch = t.branch.as_deref()?;
    st.store.check_worker_target(t, None).ok()?;
    st.store.check_branch_owner(&state.0, &t.id, branch).ok()?;
    if t.cloud {
        if !st.settings().github_enabled {
            return None;
        }
        st.store.require_cloud_session(t).ok()?;
    } else if projects::worktree_cleanup::head_without_folder(st, t).ok()?.is_none() {
        let wt = Path::new(t.worktree_path.as_deref()?);
        let repo = Path::new(state.0.repo_path.as_deref()?);
        let common = |path: &Path| {
            projects::git::git(
                path,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .ok()
        };
        if common(wt)? != common(repo)? || projects::git::has_uncommitted_work(wt).ok()? {
            return None;
        }
    }
    let owned = projects::delivery::enrolled(&st.store, &t.id).ok()?;
    // A part completes when its owner has it, which only `projects::parts` can tell.
    if owned && projects::delivery::part(&st.store, &t.id).ok()?.is_some_and(|p| p.state != "integrated") {
        return None;
    }
    let part = owned && projects::delivery::part(&st.store, &t.id).ok()?.is_some();
    let reviewed = if part { None } else if owned
        || t.visual
        || state.1.is_some()
        || state.2.is_some()
        || state.3.is_some()
        || dispatch::critical(&st.store, t).ok()?
        || dispatch::review_mode(&st.store, t).ok()? == "require"
    {
        // A local-only project has no publication destination, so the publication gate can
        // never pass there. Its work completes on the same review evidence without one.
        if state.0.github_repo.is_none() && !t.cloud {
            Some(projects::local_completion_gate(st, t).await.ok()?)
        } else {
            Some(projects::review_gate(st, t).await.ok()?.commit)
        }
    } else {
        None
    };
    let sha = projects::current_head(st, t).await.ok()?;
    if reviewed.is_some_and(|expected| expected != sha) {
        return None;
    }
    if t.cloud {
        st.store.require_cloud_session(t).ok()?;
    }
    Some(Verified {
        worker: t.clone(),
        attempt,
        state,
        sha,
    })
}

/// The owner can give up a reservation while its worker is still listed. The
/// missing row must not look like a direct launch, which needs no result.
fn phase(c: &Connection, t: &Thread) -> Result<Option<String>> {
    let phase = c
        .query_row(
            "SELECT phase FROM optimization_work_queue WHERE project=? AND id=?",
            params![t.project_id, t.id],
            |r| r.get(0),
        )
        .optional()?;
    if phase.is_none() && super::holds::retired(c, &t.project_id, &t.id)? {
        return Ok(Some("retired".into()));
    }
    Ok(phase)
}

/// T208 also plans direct submissions. A missing receipt for a T222 parent
/// must hold those submissions even when the UI already shows "done".
pub(crate) fn satisfied(store: &Store, t: &Thread) -> Result<bool> {
    if t.status != "done" {
        return Ok(false);
    }
    let db = store.conn();
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='optimization_work_queue')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(true);
    }
    let Some(phase) = phase(&db, t)? else {
        return Ok(true);
    };
    if phase != "done" {
        return Ok(false);
    }
    let (revision, attempt) = notices::identity(&db, t)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM optimization_result
        WHERE project=? AND id=? AND owner=? AND generation=? AND revision=? AND attempt=?)",
        params![
            t.project_id,
            t.id,
            t.account_id,
            t.generation,
            revision,
            attempt
        ],
        |r| r.get(0),
    )?)
}

pub(crate) fn commit(
    tx: &Transaction<'_>,
    before: &Thread,
    proof: Option<&Verified>,
) -> Result<bool> {
    let t = Store::thread_in(tx, &before.id)?;
    let phase = phase(tx, &t)?;
    if before.status == "done" && (proof.is_none() || phase.as_deref() == Some("done")) {
        return Ok(false);
    }
    notices::invalidate_outcome(tx, &t.id)?;
    let Some(phase) = phase else {
        return Ok(before.status != "done");
    };
    if phase == "done" {
        return Ok(false);
    }
    if let Some(proof) = proof {
        if before == &proof.worker
            && binding(tx, &t)?.as_ref() == Some(&proof.attempt)
            && Store::result_state(tx, &t)? == proof.state
            && apply(tx, &t, proof)?
        {
            return Ok(true);
        }
    }
    notices::append(tx, &t, None)?;
    Ok(false)
}

/// A finished worker got more work. Its result no longer stands for what is on its branch, so work
/// that hasn't started yet waits for the next one, which is recorded as the first was.
pub(crate) fn reopen(tx: &Transaction<'_>, t: &Thread) -> Result<()> {
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='optimization_result')", [], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    tx.execute("DELETE FROM optimization_result WHERE project=? AND id=?", params![t.project_id, t.id])?;
    tx.execute("UPDATE optimization_work_queue SET phase='running' WHERE project=? AND id=? AND phase='done'", params![t.project_id, t.id])?;
    Ok(())
}

fn apply(tx: &Transaction<'_>, t: &Thread, proof: &Verified) -> Result<bool> {
    let (revision, attempt) = notices::identity(tx, t)?;
    if revision != proof.attempt.input_revision || attempt != proof.attempt.generation {
        return Ok(false);
    }
    let owner = t.account_id.as_deref().unwrap_or_default();
    let key = h::Key {
        scope: h::Scope {
            project_id: &t.project_id,
            owner_id: owner,
        },
        task_id: &t.id,
        input_revision: &revision,
        attempt_generation: attempt,
        sha: Some(&proof.sha),
        worker: Some(h::Worker {
            thread_id: &t.id,
            account_id: owner,
            generation: t.generation,
            turn_id: None,
            branch: t.branch.as_deref(),
        }),
    };
    let task = h::Task {
        key,
        version: t.updated_at.unwrap_or_default() as u64,
        work: h::Work::Active,
        status: &t.status,
        cloud: t.cloud,
        profile: &t.profile,
        available: true,
        verified_completion: Some(&key),
        latest_review: proof
            .state
            .1
            .as_ref()
            .map(|r| (r.id.as_str(), r.status.as_deref().unwrap_or_default())),
    };
    let Some(proposal) = h::inspect(task, key, h::Signal::Status("done")) else {
        return Ok(false);
    };
    if proposal.transition != h::Transition::RecordCompletion
        || proposal.expected_version != task.version
    {
        return Ok(false);
    }
    if q::record_completion_in(tx, &proof.attempt, &revision)? != q::Change::Applied {
        return Ok(false);
    }
    ensure!(
        tx.execute(
            "INSERT INTO optimization_result(id,project,owner,attempt,generation,revision,sha)
        VALUES(?,?,?,?,?,?,?)",
            params![
                t.id,
                t.project_id,
                owner,
                attempt,
                t.generation,
                revision,
                proof.sha
            ]
        )? == 1,
        "Could not save verified result"
    );
    crate::orchestration::review_host::completed_in(tx, t, &proof.sha)?;
    Ok(true)
}
