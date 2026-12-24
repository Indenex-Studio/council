//! Why a Codex cloud turn's local stream was lost.
//!
//! Council records what it saw itself: a label, a time and the IDs of the
//! turn. It never keeps what the CLI printed, and it never guesses at the
//! network or at what the task did afterwards. A user stop, a provider
//! failure and a busy rejection have their own outcomes and record nothing.

use crate::store::{CloudDisconnect, CloudDisconnectCause as Cause, CloudMonitor};

/// One lost stream, as handed from the reader to the monitor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Lost {
    pub cause: Cause,
    pub exit_code: Option<i32>,
}

impl From<Cause> for Lost {
    fn from(cause: Cause) -> Self {
        Self { cause, exit_code: None }
    }
}

/// How the launcher's output and process ended, once reading stopped.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct End {
    /// Output closed. False when reading stopped for another reason.
    pub eof: bool,
    /// The launcher's exit, if it exited in time: success, and its code if it has one.
    pub exit: Option<(bool, Option<i32>)>,
    /// The launcher's own diagnostic named a lost stream. Only this fact is kept.
    pub stream_error: bool,
    /// A verified result was read but could not be committed.
    pub unrecorded: bool,
}

/// What one exec stream showed. The first sign of trouble is the cause:
/// whatever follows a broken stream is a consequence of it.
#[derive(Debug, Default)]
pub(super) struct Tracker(Option<Cause>);

impl Tracker {
    pub(super) fn note(&mut self, cause: Cause) {
        self.0.get_or_insert(cause);
    }

    /// Only for a stream that ended without a usable terminal event.
    pub(super) fn finish(&self, end: End) -> Lost {
        if let Some(cause) = self.0 { return cause.into(); }
        if end.unrecorded { return Cause::OutcomeNotRecorded.into(); }
        if end.stream_error { return Cause::StreamError.into(); }
        match end.exit {
            Some((false, exit_code)) => Lost { cause: Cause::LauncherExit, exit_code },
            // A clean exit, or a launcher still running behind closed output.
            _ if end.eof => Cause::EofWithoutTerminal.into(),
            _ => Cause::AmbiguousStream.into(),
        }
    }
}

/// Record the loss on the monitor. One turn keeps its first cause and time,
/// so a later consequence in the same stream cannot rewrite them. Nothing
/// else on the monitor changes: progress, activity and bindings stay as seen.
pub(super) fn record(monitor: &mut CloudMonitor, lost: Lost, turn: &str, item: Option<&str>, task: Option<&str>, now: i64) {
    if monitor.disconnect.as_ref().is_some_and(|d| d.turn.as_deref() == Some(turn)) { return; }
    monitor.disconnect = Some(CloudDisconnect::new(lost.cause, now, Some(turn), item, task,
        monitor.last_activity, lost.exit_code));
}

/// A new turn's own receipt ends the previous turn's record. A repeated
/// receipt inside the stream that was lost does not.
pub(super) fn new_turn(monitor: &mut CloudMonitor, turn: &str) {
    if monitor.disconnect.as_ref().is_some_and(|d| d.turn.as_deref() != Some(turn)) {
        monitor.disconnect = None;
    }
}

/// The disconnect notice. Fixed wording per cause, plus at most an exit code.
pub(super) fn notice(disconnect: Option<&CloudDisconnect>) -> String {
    let why = match disconnect.map(|d| (d.cause, d.exit_code)) {
        None => String::new(),
        Some((Cause::StreamError, _)) => ": Codex reported that its stream was lost".into(),
        Some((Cause::EofWithoutTerminal, _)) => ": the stream closed without a result".into(),
        Some((Cause::MalformedStream, _)) => ": the stream had unreadable output".into(),
        Some((Cause::AmbiguousStream, _)) => ": the stream's output could not be matched to this task".into(),
        Some((Cause::ReadFailure, _)) => ": the stream could not be read".into(),
        Some((Cause::LauncherExit, Some(code))) => format!(": the Codex launcher exited with code {code} before a result"),
        Some((Cause::LauncherExit, None)) => ": the Codex launcher exited before a result".into(),
        Some((Cause::OutcomeNotRecorded, _)) => ": the result could not be recorded".into(),
        Some((Cause::Unknown, _)) => String::new(),
    };
    format!("No live cloud stream{why}. Task status unknown. Council cannot passively reconnect or replay missed messages and logs. Check chatgpt.com/codex. Sending a message starts a follow-up turn.")
}

#[cfg(test)]
mod tests;
