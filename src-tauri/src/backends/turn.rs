//! One turn = one CLI process: prompt on stdin, events streamed back, process exits.
//! Used for Ask seats (Claude `--resume`, Codex `exec resume`), group-chat turns and setup checks.
//! Long-running worker sessions (milestone 5) are separate.

use super::*;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Done,
    Failed,
    Stopped,
    UsageLimit,
    NotSignedIn,
    TimedOut,
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnOutcome {
    pub status: TurnStatus,
    /// Final reply text (the CLI's own final answer when it gives one, else the streamed text).
    pub text: String,
    pub session_id: Option<String>,
    pub message: Option<String>,
    pub elapsed_ms: u64,
    pub resets_at: Option<i64>,
    pub used_pct: Option<f64>,
    pub usage_resets_at: Option<i64>,
}

impl TurnOutcome {
    /// Stopped by the user before a program was started.
    pub fn stopped() -> Self {
        Self { status: TurnStatus::Stopped, text: String::new(), session_id: None, message: None, elapsed_ms: 0, resets_at: None, used_pct: None, usage_resets_at: None }
    }
}

fn parser(kind: BackendKind) -> fn(&str) -> Vec<BackendEvent> {
    match kind {
        BackendKind::Claude => claude::parse_line,
        BackendKind::Codex => codex::parse_exec_line,
    }
}

/// Send SIGTERM to the whole process group (the CLI and anything it started).
fn terminate_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        // SAFETY: plain syscall on a process group we created (`process_group(0)` in `to_command`).
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGTERM);
        }
    }
}

/// Run one turn. `on_event` gets each raw stdout line and the events parsed from it, as they arrive.
pub async fn run(
    spec: &LaunchSpec,
    prompt: &str,
    cancel: CancellationToken,
    timeout: Duration,
    on_event: impl FnMut(&str, &[BackendEvent]),
) -> Result<TurnOutcome> {
    run_prompt(spec, &prompt.into(), cancel, timeout, on_event).await
}

fn prepare(spec: &LaunchSpec, prompt: &Prompt) -> Result<(CommandPlan, String)> {
    let mut cmd = plan(spec);
    if prompt.images.is_empty() {
        return Ok((cmd, prompt.text.clone()));
    }
    if spec.remote.is_some() {
        bail!("Image attachments are unavailable for one-shot device sessions");
    }
    let body = match spec.account.kind {
        BackendKind::Claude => {
            cmd.args.extend([OsString::from("--input-format"), "stream-json".into()]);
            claude::user_message_line(prompt)?
        }
        BackendKind::Codex => {
            // Before the session ID (resume) and the stdin placeholder.
            let pos = cmd.args.len() - 1 - usize::from(spec.resume.is_some());
            for path in prompt.images.iter().rev() {
                std::fs::File::open(path)?;
                // Fresh exec's variadic --image would also consume the stdin "-".
                let mut arg = OsString::from("--image=");
                arg.push(path);
                cmd.args.insert(pos, arg);
            }
            prompt.body().to_owned()
        }
    };
    Ok((cmd, body))
}

pub async fn run_prompt(
    spec: &LaunchSpec,
    prompt: &Prompt,
    cancel: CancellationToken,
    timeout: Duration,
    mut on_event: impl FnMut(&str, &[BackendEvent]),
) -> Result<TurnOutcome> {
    let with_images = !prompt.images.is_empty();
    let (plan, prompt) = prepare(spec, prompt)?;
    let parse = parser(spec.account.kind);
    let started = Instant::now();
    let mut child = plan.spawn_piped().await.map_err(|e| anyhow::anyhow!("could not start {}: {e}", plan.program.display()))?;
    let pid = child.id();

    let mut stdin = child.stdin.take().expect("piped");

    // Write in the background: a long prompt must not block reading stdout.
    let writer = tokio::spawn(async move {
        stdin.write_all(prompt.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.shutdown().await
    });

    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let stderr_task = tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        s
    });

    let mut acc = Acc::default();
    let mut lines = BufReader::new(stdout).lines();
    let mut ended_by: Option<TurnStatus> = None;
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    let ev = parse(&l);
                    acc.take(&ev);
                    on_event(&l, &ev);
                }
                _ => break,
            },
            _ = cancel.cancelled() => { ended_by = Some(TurnStatus::Stopped); break; }
            _ = &mut deadline => { ended_by = Some(TurnStatus::TimedOut); break; }
        }
    }
    if ended_by.is_some() {
        terminate_group(pid);
        if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }
    let _ = child.wait().await;
    let stderr_text = stderr_task.await.unwrap_or_default();
    let outcome = acc.finish(ended_by, &stderr_text, started.elapsed());
    if with_images && outcome.status == TurnStatus::Done {
        // A partial write must never count as a delivered attachment.
        writer.await??;
    } else {
        writer.abort();
    }
    Ok(outcome)
}

#[derive(Default)]
struct Acc {
    session_id: Option<String>,
    streamed: String,
    last_message: Option<String>,
    final_text: Option<String>,
    done: Option<(bool, Option<BackendError>, Option<String>)>,
    error: Option<(BackendError, String)>,
    limited: bool,
    resets_at: Option<i64>,
    used_pct: Option<f64>,
    usage_resets_at: Option<i64>,
}

impl Acc {
    fn take(&mut self, events: &[BackendEvent]) {
        for e in events {
            match e {
                BackendEvent::Started { session_id, .. } if !session_id.is_empty() => self.session_id = Some(session_id.clone()),
                BackendEvent::TextDelta { text } => self.streamed.push_str(text),
                BackendEvent::AssistantText { text, final_answer } => {
                    if *final_answer {
                        self.final_text = Some(text.clone());
                    }
                    self.last_message = Some(text.clone());
                }
                BackendEvent::TurnDone { ok, text, error, message } => {
                    if let Some(t) = text {
                        self.final_text = Some(t.clone());
                    }
                    self.done = Some((*ok, error.clone(), message.clone()));
                }
                BackendEvent::Error { error, message } => self.error = Some((error.clone(), message.clone())),
                BackendEvent::RateLimit { limited, resets_at, used_pct } => {
                    if used_pct.is_some() {
                        self.used_pct = *used_pct;
                        self.usage_resets_at = *resets_at;
                    }
                    self.limited |= *limited;
                    if *limited {
                        self.resets_at = self.resets_at.max(*resets_at);
                    }
                }
                _ => {}
            }
        }
    }

    fn finish(self, ended_by: Option<TurnStatus>, stderr: &str, elapsed: Duration) -> TurnOutcome {
        let text = self.final_text.or(self.last_message).unwrap_or(self.streamed);
        let mut out = TurnOutcome { status: TurnStatus::Done, text, session_id: self.session_id, message: None, elapsed_ms: elapsed.as_millis() as u64, resets_at: self.resets_at, used_pct: self.used_pct, usage_resets_at: self.usage_resets_at };
        if let Some(s) = ended_by {
            out.status = s;
            return out;
        }
        let (ok, err, msg) = match self.done {
            Some((ok, err, msg)) => (ok, err, msg),
            None => {
                // No verdict on stdout: explain with the JSON error event, else the last useful stderr line.
                let (e, m) = self.error.unwrap_or_else(|| {
                    let last = stderr.lines().rev().map(str::trim).find(|l| !l.is_empty() && !l.contains("codex_mcp") && !l.starts_with("WARNING")).unwrap_or("The program exited without a reply");
                    (classify_error_text(last), last.to_string())
                });
                (false, Some(e), Some(m))
            }
        };
        if ok {
            return out;
        }
        out.message = msg.or_else(|| Some("The turn failed".into()));
        out.status = if self.limited {
            TurnStatus::UsageLimit
        } else {
            match err {
                Some(BackendError::UsageLimit) => TurnStatus::UsageLimit,
                Some(BackendError::NotSignedIn) => TurnStatus::NotSignedIn,
                _ => TurnStatus::Failed,
            }
        };
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fake CLI: a shell script that ignores stdin and prints a file (or sleeps).
    pub fn fake_cli(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn spec_for(program: PathBuf, kind: BackendKind, cwd: &std::path::Path) -> LaunchSpec {
        let acct = Account { id: "x".into(), kind, name: "c".into(), folder: None };
        let mut s = LaunchSpec::chat_seat(program, acct, cwd.to_path_buf());
        s.input = InputMode::OneShot;
        s
    }

    #[test]
    fn image_only_turns_use_cli_input_on_fresh_and_resumed_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test image.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nfixture").unwrap();
        let prompt = Prompt { text: String::new(), images: vec![path.clone()] };
        for resume in [None, Some("session".to_owned())] {
            let mut spec = spec_for("codex".into(), BackendKind::Codex, dir.path());
            spec.resume = resume.clone();
            let (plan, stdin) = prepare(&spec, &prompt).unwrap();
            assert_eq!(stdin, "(image)");
            let mut image = OsString::from("--image=");
            image.push(&path);
            assert!(plan.args.contains(&image));
            assert_eq!(plan.args.last().unwrap(), "-");
            let mut spec = spec_for("claude".into(), BackendKind::Claude, dir.path());
            spec.resume = resume;
            let (plan, stdin) = prepare(&spec, &prompt).unwrap();
            assert!(plan.args.windows(2).any(|w| w[0] == "--input-format" && w[1] == "stream-json"));
            let value: Value = serde_json::from_str(&stdin).unwrap();
            assert_eq!(value["message"]["content"][0]["source"]["media_type"], "image/png");
            let literal = "[[council-image:/arbitrary/file]]";
            assert_eq!(prepare(&spec, &literal.into()).unwrap().1, literal);
        }
    }

    #[tokio::test]
    async fn codex_image_arguments_keep_paths_session_and_stdin_distinct() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/fake_image_seat.py");
        let paths = [
            dir.path().join("one = 1.png"),
            dir.path().join(std::ffi::OsStr::from_bytes(b"two-\xff.png")),
        ];
        for (i, path) in paths.iter().enumerate() {
            std::fs::write(path, [i as u8]).unwrap();
        }
        let mut spec = spec_for(fake.into(), BackendKind::Codex, dir.path());
        let mut expected = Vec::new();
        for resume in [None, Some("session")] {
            spec.resume = resume.map(str::to_owned);
            for count in 1..=2 {
                let text = if count == 1 { "" } else { "compare\nboth images" };
                let prompt = Prompt { text: text.into(), images: paths[..count].to_vec() };
                let (cmd, _) = prepare(&spec, &prompt).unwrap();
                let mut tail = Vec::new();
                for path in &prompt.images {
                    let mut flag = OsString::from("--image=");
                    flag.push(path);
                    tail.push(flag);
                }
                tail.extend(resume.map(OsString::from));
                tail.push("-".into());
                assert!(cmd.args.ends_with(&tail));
                let out = run_prompt(&spec, &prompt, CancellationToken::new(), Duration::from_secs(5), |_, _| {})
                    .await.unwrap();
                assert_eq!(out.status, TurnStatus::Done, "{out:?}");
                expected.push(serde_json::json!({
                    "paths": prompt.images.iter().map(|p| p.as_os_str().as_bytes()).collect::<Vec<_>>(),
                    "positionals": if resume.is_some() { vec!["session", "-"] } else { vec!["-"] },
                    "stdin": if count == 1 { "(image)\n" } else { "compare\nboth images\n" },
                }));
            }
        }
        let log = std::fs::read_to_string(dir.path().join("codex-input.jsonl")).unwrap();
        let actual: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(actual, expected);
    }

    fn sample(name: &str) -> String {
        format!("{}/../docs/samples/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    #[tokio::test]
    async fn streams_events_and_finishes() {
        let t = tempfile::tempdir().unwrap();
        let cli = fake_cli(t.path(), "claude", &format!("cat >/dev/null; cat '{}'", sample("claude-chat.jsonl")));
        let mut deltas = String::new();
        let o = run(&spec_for(cli, BackendKind::Claude, t.path()), "hi", CancellationToken::new(), Duration::from_secs(10), |_, ev| {
            for e in ev {
                if let BackendEvent::TextDelta { text } = e {
                    deltas.push_str(text);
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(o.status, TurnStatus::Done);
        assert_eq!(o.text, "pong");
        assert_eq!(deltas, "pong");
        assert_eq!(o.session_id.as_deref(), Some("b8e9df57-c6de-457a-876d-653272a2ce2f"));
    }

    #[tokio::test]
    async fn usage_limit_is_its_own_status() {
        let t = tempfile::tempdir().unwrap();
        let cli = fake_cli(t.path(), "claude", &format!("cat >/dev/null; cat '{}'; exit 1", sample("claude-usage-limit.jsonl")));
        let o = run(&spec_for(cli, BackendKind::Claude, t.path()), "hi", CancellationToken::new(), Duration::from_secs(10), |_, _| {}).await.unwrap();
        assert_eq!(o.status, TurnStatus::UsageLimit);
        assert_eq!(o.resets_at, Some(1797649200));
        assert!(o.message.unwrap().contains("weekly limit"));
    }

    #[tokio::test]
    async fn stop_kills_the_process_group() {
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join("child-alive");
        // The "CLI" starts a grandchild; both must die on Stop.
        let cli = fake_cli(t.path(), "codex", &format!("(sleep 30; touch '{}') & sleep 30", marker.display()));
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            c2.cancel();
        });
        let started = Instant::now();
        let o = run(&spec_for(cli, BackendKind::Codex, t.path()), "hi", cancel, Duration::from_secs(60), |_, _| {}).await.unwrap();
        assert_eq!(o.status, TurnStatus::Stopped);
        assert!(started.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn timeout_and_stderr_explanations() {
        let t = tempfile::tempdir().unwrap();
        let cli = fake_cli(t.path(), "codex", "sleep 30");
        let o = run(&spec_for(cli, BackendKind::Codex, t.path()), "hi", CancellationToken::new(), Duration::from_millis(300), |_, _| {}).await.unwrap();
        assert_eq!(o.status, TurnStatus::TimedOut);

        let cli = fake_cli(t.path(), "codex2", "echo 'Error: Not logged in' >&2; exit 1");
        let o = run(&spec_for(cli, BackendKind::Codex, t.path()), "hi", CancellationToken::new(), Duration::from_secs(10), |_, _| {}).await.unwrap();
        assert_eq!(o.status, TurnStatus::NotSignedIn);
    }

    #[tokio::test]
    async fn codex_exec_sample() {
        let t = tempfile::tempdir().unwrap();
        let cli = fake_cli(t.path(), "codex", &format!("cat >/dev/null; cat '{}'", sample("codex-chat.jsonl")));
        let o = run(&spec_for(cli, BackendKind::Codex, t.path()), "hi", CancellationToken::new(), Duration::from_secs(10), |_, _| {}).await.unwrap();
        assert_eq!((o.status, o.text.as_str()), (TurnStatus::Done, "pong"));
        assert_eq!(o.session_id.as_deref(), Some("01a28554-36f9-7003-bb81-cba00461671b"));
    }
}
