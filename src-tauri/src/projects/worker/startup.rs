//! Register before discovery. Stop and Interrupt have a separate startup
//! signal so neither can sit behind queued work or an outstanding RPC.
use super::*;
use std::future::Future;
use tokio::io::{AsyncBufRead, AsyncWrite, Lines};

pub struct Commands {
    tx: mpsc::UnboundedSender<Cmd>,
    cancel: CancellationToken,
}

impl Commands {
    pub(super) fn new(tx: mpsc::UnboundedSender<Cmd>, cancel: CancellationToken) -> Self {
        Self { tx, cancel }
    }

    pub fn send(&self, cmd: Cmd) -> Result<(), mpsc::error::SendError<Cmd>> {
        if matches!(cmd, Cmd::Stop | Cmd::Interrupt) {
            self.cancel.cancel();
        }
        self.tx.send(cmd)
    }
}

pub(super) async fn until<T>(
    cancel: &CancellationToken,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        value = work => Some(value),
    }
}

// The background task owns the registration even if the caller goes away.
// None from prepare means the thread was queued instead of admitted.
pub async fn spawn(
    st: Arc<AppState>,
    sink: Sink,
    id: String,
    prepare: impl Future<Output = Result<Option<LaunchSpec>>> + Send + 'static,
    first: Option<String>,
) -> Result<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    if let Some(text) = first {
        tx.send(Cmd::Send(text))?;
    }
    let cancel = CancellationToken::new();
    let old = {
        let mut workers = st.workers.lock().await;
        if workers.contains_key(&id) {
            bail!("This worker is already running");
        }
        let old = st.store.thread(&id)?.status;
        st.store.set_thread_status(&id, "starting", None)?;
        workers.insert(id.clone(), Commands::new(tx, cancel.clone()));
        old
    };
    emit(&sink, &id, "status", json!({"status":"starting"}));
    super::super::status_changed(&st, &id, &old, "starting");
    let (ready, wait) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut ready = Some(ready);
        let prepared = until(&cancel, prepare).await;
        let result = match prepared {
            None => Ok(()),
            Some(Ok(None)) => Ok(()),
            Some(Err(e)) => Err(e),
            Some(Ok(Some(spec))) => {
                let _ = ready.take().unwrap().send(Ok(()));
                run(
                    st.clone(),
                    sink.clone(),
                    id.clone(),
                    spec,
                    rx,
                    cancel.clone(),
                )
                .await
            }
        };
        st.grants.revoke_thread(&id);
        if ready.is_some() && cancel.is_cancelled() {
            let _ = st.store.set_thread_status(&id, "stopped", None);
            emit(&sink, &id, "status", json!({"status":"stopped"}));
            super::super::status_changed(&st, &id, "starting", "stopped");
        } else if let Err(e) = &result {
            let msg = format!("Worker {id}: {e:#}");
            let old = st.store.thread(&id).map(|t| t.status).unwrap_or_default();
            let _ = st.store.set_thread_status(&id, "failed", Some(&msg));
            super::super::status_changed(&st, &id, &old, "failed");
            if let Ok(it) = st
                .store
                .add_item(&id, "error", "Council", &msg, None, None, None)
            {
                emit_item(&sink, &it);
            }
            emit(&sink, &id, "status", json!({"status":"failed","error":msg}));
        }
        st.workers.lock().await.remove(&id);
        if let Some(ready) = ready {
            let _ = ready.send(result.map_err(|e| {
                let msg = format!("Worker {id}: {e:#}");
                e.context(super::super::launch::Reported(msg))
            }));
        }
    });
    wait.await.context("Worker startup ended unexpectedly")?
}

// Leave all work in the command channel until the actual process reports
// its inventory. No response handler may dispatch a turn as a side effect.
pub(super) async fn session(
    ctx: &mut Ctx,
    stdin: &mut (impl AsyncWrite + Unpin),
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
    rx: &mut mpsc::UnboundedReceiver<Cmd>,
    cancel: &CancellationToken,
) -> Result<bool> {
    let handshake = async {
        if ctx.kind == BackendKind::Codex {
            ctx.rpc_next = 1;
            ctx.init_id = 1;
            write_line(
                stdin,
                &codex::rpc_request(1, "initialize", codex::initialize_params()),
            )
            .await?;
            while ctx.codex_thread.is_none() {
                let line = lines
                    .next_line()
                    .await?
                    .context("Codex exited during startup")?;
                if let Ok(v) = serde_json::from_str(&line) {
                    codex_line(ctx, stdin, v).await?;
                }
            }
        }
        crate::capabilities::session::verify(&ctx.spec, ctx.codex_thread.as_deref(), stdin, lines)
            .await
    };
    let Some(verified) = until(cancel, handshake).await else {
        return Ok(false);
    };
    verified?;
    if cancel.is_cancelled() {
        return Ok(false);
    }
    if rx.is_empty() {
        ctx.set_status("idle", None);
    }
    for _ in 0..rx.len() {
        // The initial task and any messages submitted during discovery are
        // still pending. Check cancellation again before each write.
        match rx.try_recv()? {
            Cmd::Send(text) => {
                let Some(sent) = until(cancel, send(ctx, stdin, text)).await else {
                    return Ok(false);
                };
                sent?;
            }
            Cmd::Stop | Cmd::Interrupt => return Ok(false),
            Cmd::Answer { .. } => bail!("Unexpected approval during startup"),
        }
    }
    Ok(!cancel.is_cancelled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        paths::Paths,
        projects,
        store::{ProjectInput, Store},
    };
    use std::{path::Path, time::Duration};

    fn fixture(kind: BackendKind) -> Result<Ctx> {
        let st = Arc::new(AppState::new(
            Paths::under(Path::new("/fixture")),
            Store::in_memory()?,
            Default::default(),
        ));
        let account = st.store.add_account(kind, "fixture", None)?;
        let p = st.store.create_project(&ProjectInput {
            name: "Fixture".into(),
            short: "fx".into(),
            ..Default::default()
        })?;
        let t = st.store.create_thread(
            &p.id,
            "Test",
            "Task",
            kind.as_str(),
            &account.id,
            None,
            "read_only",
            "user",
        )?;
        let mut spec = LaunchSpec::chat_seat("unused".into(), account.clone(), "/fixture".into());
        spec.required_probes = vec![("council".into(), "share_media".into())];
        Ok(Ctx {
            sink: st.sink(),
            st,
            thread_id: t.id,
            kind,
            account_id: account.id,
            label: account.name,
            status: "starting".into(),
            interrupting: false,
            stopping: false,
            raw: vec![],
            approvals: HashMap::new(),
            rpc_next: 0,
            init_id: 0,
            thread_req_id: 0,
            resuming: false,
            codex_thread: None,
            codex_turn: None,
            queued: vec![],
            spec,
        })
    }

    #[tokio::test]
    async fn discovery_is_registered_interruptible_and_cleaned_up() -> Result<()> {
        for cmd in [Cmd::Stop, Cmd::Interrupt] {
            let ctx = fixture(BackendKind::Codex)?;
            let (st, id) = (ctx.st, ctx.thread_id);
            let (entered, waiting) = tokio::sync::oneshot::channel();
            let (release, delayed) = tokio::sync::oneshot::channel::<()>();
            let prepare = async move {
                entered.send(()).unwrap();
                delayed.await?;
                panic!("cancelled discovery must not continue");
            };
            let launch = spawn(
                st.clone(),
                st.sink(),
                id.clone(),
                prepare,
                Some("queued".into()),
            );
            let cancel = async {
                waiting.await?;
                assert!(projects::is_running(&st, &id).await);
                projects::command(&st, &id, Cmd::Send("second".into())).await?;
                projects::command(&st, &id, cmd).await
            };
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::try_join!(launch, cancel)
            })
            .await??;
            assert!(release.send(()).is_err());
            assert!(!projects::is_running(&st, &id).await);
            assert_eq!(st.store.thread(&id)?.status, "stopped");
            assert_eq!(projects::coordinator::running_workers(&st, None), 0);
        }
        Ok(())
    }

    // Use a real bidirectional line protocol and hold back a valid inventory.
    // In the race case both cancellation and the reply become ready in one poll.
    async fn delayed(kind: BackendKind, cmd: Option<Cmd>, reply: bool) -> Result<()> {
        let mut ctx = fixture(kind)?;
        let cancel = CancellationToken::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let commands = Commands::new(tx, cancel.clone());
        commands.send(Cmd::Send("pending task".into()))?;
        let (client, server) = tokio::io::duplex(65536);
        let (input, mut output) = tokio::io::split(client);
        let (reader, mut writer) = tokio::io::split(server);
        let cancelled = cmd.is_some();
        let worker = async {
            let mut lines = BufReader::new(input).lines();
            let started = session(&mut ctx, &mut output, &mut lines, &mut rx, &cancel).await?;
            assert_eq!(started, !cancelled);
            output.shutdown().await?;
            Ok::<_, anyhow::Error>(())
        };
        let fake = async {
            let mut lines = BufReader::new(reader).lines();
            loop {
                let request: Value =
                    serde_json::from_str(&lines.next_line().await?.context("missing handshake")?)?;
                let result = match request["method"].as_str() {
                    Some("initialize") => json!({}),
                    Some("initialized") => continue,
                    Some("thread/start") => json!({"thread":{"id":"fixture"}}),
                    Some("mcpServerStatus/list") => break,
                    None if request["request"]["subtype"] == "mcp_status" => break,
                    _ => panic!("work before verification"),
                };
                write_line(
                    &mut writer,
                    &json!({"id":request["id"],"result":result}).to_string(),
                )
                .await?;
            }
            if let Some(c) = cmd {
                commands.send(Cmd::Send("also pending".into()))?;
                commands.send(c)?;
            }
            if reply {
                let rows =
                    json!([{"name":"council","status":"connected","tools":{"share_media":{}}}]);
                let valid = match kind {
                    BackendKind::Claude => {
                        json!({"type":"control_response","response":{"request_id":"1000001","response":{"mcpServers":rows}}})
                    }
                    BackendKind::Codex => json!({"id":1000001,"result":{"data":rows}}),
                };
                write_line(&mut writer, &valid.to_string()).await?;
            }
            let mut count = 0;
            while let Some(line) = lines.next_line().await? {
                let frame: Value = serde_json::from_str(&line)?;
                assert!(frame["method"] == "turn/start" || frame["type"] == "user");
                count += 1;
            }
            assert_eq!(count, usize::from(!cancelled));
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(worker, fake)?;
        Ok(())
    }

    #[tokio::test]
    async fn stop_and_interrupt_beat_delayed_and_simultaneous_verification() -> Result<()> {
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            for reply in [false, true] {
                for cmd in [Cmd::Stop, Cmd::Interrupt] {
                    tokio::time::timeout(Duration::from_secs(2), delayed(kind, Some(cmd), reply))
                        .await??;
                }
            }
            tokio::time::timeout(Duration::from_secs(2), delayed(kind, None, true)).await??;
        }
        Ok(())
    }
}
