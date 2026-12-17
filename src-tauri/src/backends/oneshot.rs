//! Run one prompt and collect the reply, for "Check setup".

use super::turn::{self, TurnStatus};
use super::*;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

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
    let o = turn::run(spec, prompt, CancellationToken::new(), timeout, |_, _| {}).await?;
    let error = match o.status {
        TurnStatus::Done => None,
        TurnStatus::UsageLimit => Some(BackendError::UsageLimit),
        TurnStatus::NotSignedIn => Some(BackendError::NotSignedIn),
        _ => Some(BackendError::Other),
    };
    let message = match o.status {
        TurnStatus::TimedOut => Some(format!("No answer within {} s", timeout.as_secs())),
        _ => o.message,
    };
    Ok(OneShotResult { ok: o.status == TurnStatus::Done, reply: o.text, session_id: o.session_id, elapsed_ms: o.elapsed_ms, error, message })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_a_fake_cli() {
        let t = tempfile::tempdir().unwrap();
        let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/samples/codex-chat.jsonl");
        let fake = turn::tests::fake_cli(t.path(), "codex", &format!("cat >/dev/null; cat '{sample}'"));
        let acct = Account { id: "x".into(), kind: BackendKind::Codex, name: "c".into(), folder: None };
        let mut spec = LaunchSpec::chat_seat(fake, acct, t.path().to_path_buf());
        spec.input = InputMode::OneShot;
        let r = run(&spec, "hi", Duration::from_secs(10)).await.unwrap();
        assert!(r.ok, "{r:?}");
        assert_eq!(r.reply, "pong");
    }
}
