//! A Stop click targets the process the user saw. Its generation can be
//! older than the stored seat after a settings change.
use super::worker::Cmd;
use crate::{state::AppState, store::Thread};
use anyhow::{bail, Context, Result};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Runner {
    pub id: String,
    pub account_id: String,
    pub generation: i64,
}

pub async fn snapshot(st: &AppState, project: &str) -> Result<[(Option<Thread>, Option<Runner>); 2]> {
    let workers = st.workers.lock().await;
    let read = |kind: &str| -> Result<_> {
        let seat = st.store.seat_thread(project, kind)?;
        let runner = seat.as_ref().and_then(|t| {
            let (owner, generation, _) = workers.get(&t.id)?;
            Some(Runner { id: t.id.clone(), account_id: owner.clone(), generation: *generation })
        });
        Ok((seat, runner))
    };
    Ok([read("coordinator")?, read("reviewer")?])
}

pub async fn control(st: &AppState, project: &str, kind: &str, runner: Runner, cmd: Cmd) -> Result<()> {
    if !matches!(kind, "coordinator" | "reviewer") || !matches!(&cmd, Cmd::Stop | Cmd::Interrupt) {
        bail!("Invalid seat control");
    }
    // Hold the registry lock through dispatch. Stop is allowed on a previous
    // runner, but never transfer an old request to its replacement.
    let workers = st.workers.lock().await;
    let seat = st.store.seat_thread(project, kind)?.context("Seat no longer exists")?;
    let (owner, generation, tx) = workers.get(&seat.id).context("Seat is no longer running")?;
    if runner.id != seat.id || &runner.account_id != owner || runner.generation != *generation {
        bail!("That seat changed. Refresh before trying again.");
    }
    if matches!(&cmd, Cmd::Interrupt) {
        if seat.generation != *generation {
            bail!("Stop the previous session before using the new seat.");
        }
        crate::outgoing::authorize(&st.store, &seat.id, owner)?;
    }
    tx.send(cmd).map_err(|_| anyhow::anyhow!("Seat has stopped"))
}

#[cfg(test)]
pub(crate) async fn stop_fixture(st: &AppState, project: &str) {
    let [(_, runner), _] = snapshot(st, project).await.unwrap();
    if let Some(runner) = runner {
        let _ = control(st, project, "coordinator", runner, Cmd::Stop).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{backends::BackendKind, paths::Paths, projects::coordinator, store::{ProjectInput, Store}};
    use std::path::Path;
    use tokio::sync::mpsc::unbounded_channel;

    #[tokio::test]
    async fn stop_reaches_previous_runner_but_never_a_replacement() {
        let root = Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = AppState::new(Paths::under(root), Store::in_memory().unwrap(), Default::default());
        let s = &st.store;
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let mut config = ProjectInput {
            name: "Controls".into(), short: "ctrl".into(), coordinator_account_id: Some(a.id.clone()),
            reviewer_account_id: Some(b.id.clone()), ..Default::default()
        };
        let p = s.create_project(&config).unwrap();
        for (kind, account) in [("reviewer", &b.id), ("coordinator", &a.id)] {
            let seat = s.acquire_seat(&p.id, kind, account, "/fixture").unwrap();
            let old = s.begin_run(&seat, account).unwrap();
            let (tx, mut rx) = unbounded_channel();
            st.workers.lock().await.insert(seat.id.clone(), (account.clone(), old.generation, tx));
            if kind == "reviewer" {
                config.reviewer_account_id = None;
                s.update_project(&p.id, &config).unwrap();
            } else {
                config.coordinator_account_id = Some(b.id.clone());
                let changed = s.update_project(&p.id, &config).unwrap();
                assert!(coordinator::seat(&st, &changed, kind).is_err());
                config.coordinator_account_id = Some(a.id.clone());
                s.update_project(&p.id, &config).unwrap();
            }
            let view = coordinator::chat_view(&st, &p.id).await.unwrap();
            let shown = if kind == "reviewer" {
                assert!(view.reviewer_running);
                view.reviewer_runner.unwrap()
            } else {
                assert!(view.coordinator_running);
                view.coordinator_runner.unwrap()
            };
            assert_eq!(shown.generation, old.generation);
            let request = || Runner { id: seat.id.clone(), account_id: account.clone(), generation: old.generation };
            assert!(control(&st, &p.id, kind, request(), Cmd::Interrupt).await.is_err());
            assert!(control(&st, "other", kind, request(), Cmd::Stop).await.is_err());
            assert!(control(&st, &p.id, kind, Runner { account_id: "wrong".into(), ..request() }, Cmd::Stop).await.is_err());
            assert!(rx.try_recv().is_err());
            control(&st, &p.id, kind, shown, Cmd::Stop).await.unwrap();
            assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
            st.workers.lock().await.remove(&seat.id);
            config.reviewer_account_id = Some(b.id.clone());
            s.update_project(&p.id, &config).unwrap();
            let new = s.begin_run(&s.thread(&seat.id).unwrap(), account).unwrap();
            let (tx, mut replacement) = unbounded_channel();
            st.workers.lock().await.insert(seat.id.clone(), (account.clone(), new.generation, tx));
            assert!(control(&st, &p.id, kind, request(), Cmd::Stop).await.is_err());
            assert!(replacement.try_recv().is_err());
            control(&st, &p.id, kind, Runner { generation: new.generation, ..request() }, Cmd::Stop).await.unwrap();
            assert!(matches!(replacement.try_recv(), Ok(Cmd::Stop)));
            st.workers.lock().await.remove(&seat.id);
        }
    }
}
