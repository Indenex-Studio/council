//! Errors before the process loop owns a launch must reach the same status
//! supervisor as later process failures. The supervisor wakes the queue on
//! starting -> failed, after the caller releases the admission lock.
use super::{coordinator, emit, emit_item, status_changed, worker, AppState, Sink, Thread};
use anyhow::{Context, Result};
use serde_json::json;
use std::{future::Future, sync::Arc};

// An owned startup task can outlive its original caller. It records the
// failure itself and returns this context to prevent duplicate events.
#[derive(Debug)]
pub(super) struct Reported(pub String);

impl std::fmt::Display for Reported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub(super) async fn attempt<T>(
    st: &AppState,
    sink: &Sink,
    id: &str,
    launch: impl Future<Output = Result<T>>,
) -> Result<T> {
    let error = match launch.await {
        Ok(value) => return Ok(value),
        Err(error) if error.is::<Reported>() => return Err(error),
        Err(error) => error,
    };
    let workers = st.workers.lock().await;
    // A concurrent resume may have won. Never fail or revoke its session.
    if workers.contains_key(id) {
        return Err(error);
    }
    let t = st.store.thread(id)?;
    let msg = format!("Could not start worker {} ({}). {error:#}", t.number, id);
    st.grants.revoke_thread(id);
    st.store
        .set_thread_status(id, "failed", Some(&msg))
        .with_context(|| format!("{msg}. Could not save launch failure"))?;
    drop(workers);
    if let Ok(item) = st
        .store
        .add_item(id, "error", "Council", &msg, None, None, None)
    {
        emit_item(sink, &item);
    }
    emit(sink, id, "status", json!({"status":"failed","error":msg}));
    status_changed(st, id, &t.status, "failed");
    Err(anyhow::anyhow!(msg))
}

pub(super) async fn local(
    st: &Arc<AppState>,
    sink: &Sink,
    t: &Thread,
    first: Option<String>,
) -> Result<()> {
    let (state, thread) = (st.clone(), t.clone());
    worker::spawn(
        st.clone(),
        sink.clone(),
        t.id.clone(),
        async move { super::worker_spec(&state, &thread).await.map(Some) },
        first,
    )
    .await
}

pub(super) async fn restart(
    st: &Arc<AppState>,
    sink: &Sink,
    t: &Thread,
    first: Option<String>,
) -> Result<()> {
    attempt(st, sink, &t.id, async {
        if t.cloud {
            super::start_cloud(st.clone(), sink.clone(), t, first).await
        } else {
            local(st, sink, t, first).await
        }
    })
    .await
}

pub(super) async fn drain<F: Future<Output = Result<()>>>(
    st: &AppState,
    sink: &Sink,
    mut launch: impl FnMut(Thread) -> F,
) {
    let _guard = st.queue_lock.lock().await;
    while coordinator::running_workers(st, None) < st.settings().max_workers as usize {
        let Some(t) = st
            .store
            .queued_threads()
            .unwrap_or_default()
            .into_iter()
            .next()
        else {
            return;
        };
        let id = t.id.clone();
        if attempt(st, sink, &id, launch(t)).await.is_err()
            && st.store.thread(&id).is_ok_and(|t| t.status == "queued")
        {
            // A failed persistence operation must not busy-loop on the same row.
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        paths::Paths,
        settings::Settings,
        store::{ProjectInput, Store},
    };
    use std::{path::Path, sync::Mutex};

    #[tokio::test]
    async fn initial_setup_error_wakes_the_real_queue_supervisor() -> Result<()> {
        use crate::projects::{start_thread, NewThread};
        // An invalid path forces setup to fail before any directory or CLI
        // can be created. The queued thread has no account, so it too stops
        // before any external process, but only if the supervisor wakes it.
        let st = Arc::new(AppState::new(
            Paths::under(Path::new("/\0fixture")),
            Store::in_memory()?,
            Settings {
                max_workers: 1,
                notifications: false,
                ..Default::default()
            },
        ));
        let project = st.store.create_project(&ProjectInput {
            name: "Fixture".into(),
            short: "fx".into(),
            ..Default::default()
        })?;
        let account =
            st.store
                .add_account(crate::backends::BackendKind::Claude, "fixture", None)?;
        let queued = st.store.create_thread(
            &project.id,
            "Queued",
            "Task",
            "claude",
            "missing",
            None,
            "read_only",
            "user",
        )?;
        st.store.set_thread_kind_status_queued(&queued.id)?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(tx);
        let sink = st.sink();
        let result = start_thread(
            st.clone(),
            sink.clone(),
            NewThread {
                project_id: project.id,
                title: "Initial".into(),
                task: "Task".into(),
                account_id: account.id,
                profile: "read_only".into(),
                model: None,
                created_by: "user".into(),
                issue: None,
                visual: false,
                cloud: false,
                device: Some(String::new()),
                start_from: None,
            },
        )
        .await;
        let change = rx.try_recv()?;
        assert!(result.unwrap_err().to_string().contains(&change.thread_id));
        assert_eq!(st.store.thread(&change.thread_id)?.status, "failed");
        assert_eq!(st.store.thread(&queued.id)?.status, "queued");
        coordinator::on_status(&st, &sink, &change).await;
        assert_eq!(st.store.thread(&queued.id)?.status, "failed");
        assert_eq!(
            st.store
                .items(&queued.id, None)?
                .iter()
                .filter(|i| i.kind == "error")
                .count(),
            1
        );
        assert!(st
            .store
            .thread(&queued.id)?
            .error
            .unwrap()
            .contains("account was removed"));
        assert_eq!(coordinator::running_workers(&st, None), 0);
        assert!(st.store.queued_threads()?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn failed_launch_releases_slot_and_retains_recovery_details() -> Result<()> {
        let settings = Settings {
            max_workers: 1,
            ..Default::default()
        };
        let st = Arc::new(AppState::new(
            Paths::under(Path::new("/fixture")),
            Store::in_memory()?,
            settings,
        ));
        let p = st.store.create_project(&ProjectInput {
            name: "Fixture".into(),
            short: "fx".into(),
            ..Default::default()
        })?;
        let create = |name| {
            st.store.create_thread(
                &p.id,
                name,
                "Inspect tabs\nRequired MCP: firefox",
                "codex",
                "removed",
                None,
                "read_only",
                "user",
            )
        };
        let first = create("Initial")?;
        let queued = create("Queued")?;
        let next = create("Eligible")?;
        st.store.set_thread_worktree(
            &first.id,
            "@fixture:~/work",
            Some("codex/topic"),
            Some("main"),
        )?;
        for t in [&queued, &next] {
            st.store.set_thread_kind_status_queued(&t.id)?;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *st.status_tx.lock().unwrap() = Some(tx);
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let sink: Sink = Arc::new(move |_, v| captured.lock().unwrap().push(v));
        assert_eq!(coordinator::running_workers(&st, None), 1);
        let result = attempt(&st, &sink, &first.id, async {
            let _guard = st.queue_lock.lock().await;
            let required = crate::capabilities::requirements(&first.task)?;
            crate::capabilities::Inventory::default().require(&required)
        })
        .await;
        assert!(result.unwrap_err().to_string().contains("firefox"));
        let failed = st.store.thread(&first.id)?;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.branch.as_deref(), Some("codex/topic"));
        assert_eq!(failed.worktree_path.as_deref(), Some("@fixture:~/work"));
        assert_eq!(failed.task, first.task);
        assert!(failed.error.unwrap().contains("firefox"));
        assert!(st
            .store
            .items(&first.id, None)?
            .iter()
            .any(|i| i.kind == "error" && i.text.contains("firefox")));
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e["status"] == "failed" && e["thread_id"] == first.id));
        let change = rx.try_recv()?;
        assert_eq!(
            (change.old.as_str(), change.new.as_str()),
            ("starting", "failed")
        );
        assert_eq!(coordinator::running_workers(&st, None), 0);
        // Real queued spec failure (removed account), then an eligible fake
        // launch. No CLI, network, device or filesystem setup.
        let (state, output, queued_id, next_id) = (&st, &sink, &queued.id, &next.id);
        drain(&st, &sink, |t| async move {
            if &t.id == queued_id {
                local(state, output, &t, None).await
            } else {
                assert_eq!(&t.id, next_id);
                state.store.set_thread_status(&t.id, "starting", None)
            }
        })
        .await;
        assert!(st
            .store
            .thread(&queued.id)?
            .error
            .unwrap()
            .contains("account was removed"));
        assert_eq!(st.store.thread(&next.id)?.status, "starting");
        assert_eq!(coordinator::running_workers(&st, None), 1);
        assert!(st.store.queued_threads()?.is_empty());
        assert!(restart(&st, &sink, &next, None).await.is_err());
        assert_eq!(coordinator::running_workers(&st, None), 0);
        assert!(st.workers.lock().await.is_empty());
        Ok(())
    }
}
