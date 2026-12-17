//! Run one prompt through a CLI and collect the reply. Used by "Check setup"; Ask and workers use
//! long-running sessions (milestone 3 on).

use super::*;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Clone, Serialize)]
pub struct OneShotResult {
    pub ok: bool,
    pub reply: String,
    pub session_id: Option<String>,
    pub elapsed_ms: u64,
    pub error: Option<BackendError>,
    pub message: Option<String>,
}

pub async fn run(spec: &LaunchSpec, prompt: &str, timeout: Duration) -> Result<OneShotResult> {
    let plan = plan(spec);
    let parse: fn(&str) -> Vec<BackendEvent> = match spec.account.kind {
        BackendKind::Claude => claude::parse_line,
        BackendKind::Codex => codex::parse_exec_line,
    };
    let started = Instant::now();
    let mut child = plan
        .to_command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("could not start {}: {e}", plan.program.display()))?;

    let mut stdin = child.stdin.take().expect("piped");
    stdin.write_all(prompt.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    drop(stdin); // EOF: the CLI answers and exits

    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let collect = async {
        let mut lines = BufReader::new(stdout).lines();
        let mut events = vec![];
        while let Some(l) = lines.next_line().await? {
            events.extend(parse(&l));
        }
        let mut err = String::new();
        let _ = stderr.read_to_string(&mut err).await;
        let status = child.wait().await?;
        anyhow::Ok((events, err, status))
    };

    let (events, stderr_text, status) = match tokio::time::timeout(timeout, collect).await {
        Ok(r) => r?,
        Err(_) => {
            return Ok(OneShotResult {
                ok: false,
                reply: String::new(),
                session_id: None,
                elapsed_ms: started.elapsed().as_millis() as u64,
                error: Some(BackendError::Other),
                message: Some(format!("No answer within {} s", timeout.as_secs())),
            })
        }
    };
    Ok(summarize(events, &stderr_text, status.success(), started.elapsed()))
}

fn summarize(events: Vec<BackendEvent>, stderr: &str, exit_ok: bool, elapsed: Duration) -> OneShotResult {
    let mut r = OneShotResult { ok: false, reply: String::new(), session_id: None, elapsed_ms: elapsed.as_millis() as u64, error: None, message: None };
    let mut saw_done = false;
    let mut limited = false;
    for e in events {
        match e {
            BackendEvent::Started { session_id, .. } => r.session_id = Some(session_id),
            BackendEvent::AssistantText { text, .. } => r.reply = text,
            BackendEvent::TurnDone { ok, text, error, message } => {
                saw_done = true;
                r.ok = ok;
                if let Some(t) = text {
                    r.reply = t;
                }
                r.error = error;
                r.message = message;
            }
            BackendEvent::Error { error, message } => {
                r.error.get_or_insert(error);
                r.message.get_or_insert(message);
            }
            BackendEvent::RateLimit { limited: true, .. } => limited = true,
            _ => {}
        }
    }
    // A rejected rate-limit event is the most precise signal there is.
    if limited && !r.ok {
        r.error = Some(BackendError::UsageLimit);
    }
    if !saw_done {
        r.ok = false;
        // Without a JSON verdict, the last useful stderr line is the best explanation we have.
        let last = stderr.lines().rev().find(|l| !l.trim().is_empty() && !l.contains("codex_mcp")).unwrap_or("").trim();
        let msg = if last.is_empty() { format!("The CLI exited {} without a reply", if exit_ok { "normally" } else { "with an error" }) } else { last.to_string() };
        r.error.get_or_insert(classify_error_text(&msg));
        r.message.get_or_insert(msg);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_success_and_failure() {
        let ev: Vec<_> = include_str!("../../../docs/samples/claude-chat.jsonl").lines().flat_map(claude::parse_line).collect();
        let r = summarize(ev, "", true, Duration::from_millis(5));
        assert!(r.ok);
        assert_eq!(r.reply, "pong");
        assert!(r.session_id.is_some());

        let ev: Vec<_> = include_str!("../../../docs/samples/claude-usage-limit.jsonl").lines().flat_map(claude::parse_line).collect();
        let r = summarize(ev, "", false, Duration::ZERO);
        assert!(!r.ok);
        assert_eq!(r.error, Some(BackendError::UsageLimit));

        let r = summarize(vec![], "some noise\nError: Not logged in · Please run /login\n", false, Duration::ZERO);
        assert!(!r.ok);
        assert_eq!(r.error, Some(BackendError::NotSignedIn));
    }

    /// End-to-end through a real child process, with a fake CLI that prints a recorded sample.
    #[tokio::test]
    async fn runs_a_fake_cli() {
        let t = tempfile::tempdir().unwrap();
        let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/samples/codex-chat.jsonl");
        let fake = t.path().join("codex");
        std::fs::write(&fake, format!("#!/bin/sh\ncat >/dev/null\ncat '{sample}'\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let acct = Account { id: "x".into(), kind: BackendKind::Codex, name: "c".into(), folder: None };
        let mut spec = LaunchSpec::chat_seat(fake, acct, t.path().to_path_buf());
        spec.input = InputMode::OneShot;
        let r = run(&spec, "hi", Duration::from_secs(10)).await.unwrap();
        assert!(r.ok, "{r:?}");
        assert_eq!(r.reply, "pong");
    }
}
