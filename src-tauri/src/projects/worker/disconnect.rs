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
    /// A fixed description of the launcher's own diagnostic, if it matched one.
    /// Shown once in a launch error. Never stored on the monitor.
    pub said: Option<&'static str>,
}

impl From<Cause> for Lost {
    fn from(cause: Cause) -> Self {
        Self { cause, exit_code: None, said: None }
    }
}

/// Which kind of problem the launcher's diagnostic names. Only the fixed
/// description leaves this function, never a word of the diagnostic: it can
/// hold private paths and the prompt itself.
pub(super) fn said(stderr: &str) -> Option<&'static str> {
    let e = stderr.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if has(&["unauthorized", "log in", "login", "sign in", "forbidden", "permission denied"]) {
        Some("Codex reported a sign-in or permission problem")
    } else if has(&["usage limit", "rate limit", "too many", "quota"]) {
        Some("Codex reported a usage or rate limit")
    } else {
        None
    }
}

/// For the one error that still quotes the launcher (a refused launch, where
/// the stated limit is the point): remove anything shaped like a path and
/// every echo of the prompt from an already scrubbed excerpt.
pub(super) fn mask(excerpt: &str, prompt: &str) -> String {
    const ECHO: usize = 16;
    let mut out = excerpt.to_owned();
    let mut lines: Vec<&str> = prompt.lines().map(str::trim).filter(|l| l.chars().count() >= 4).collect();
    lines.sort_by_key(|l| std::cmp::Reverse(l.len()));
    for line in lines {
        out = out.replace(line, "[prompt]");
        // The excerpt is cut to length, so an echo can end mid-line.
        let Some((cut, _)) = line.char_indices().nth(ECHO) else { continue };
        while let Some(at) = out.find(&line[..cut]) {
            let same: usize = out[at..].chars().zip(line.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
            out.replace_range(at..at + same, "[prompt]");
        }
    }
    out.split(' ').map(|word| {
        let path = word.contains(['/', '\\']) || word.trim_start_matches(['\'', '"', '(', '`']).starts_with('~');
        // A separator of the excerpt itself is not a path.
        if path && word != "/" { "[path]" } else { word }
    }).collect::<Vec<_>>().join(" ")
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
    /// See [said].
    pub said: Option<&'static str>,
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
        let (cause, exit_code) = if let Some(cause) = self.0 {
            (cause, None)
        } else if end.unrecorded {
            (Cause::OutcomeNotRecorded, None)
        } else if end.stream_error {
            (Cause::StreamError, None)
        } else {
            match end.exit {
                Some((false, exit_code)) => (Cause::LauncherExit, exit_code),
                // A clean exit, or a launcher still running behind closed output.
                _ if end.eof => (Cause::EofWithoutTerminal, None),
                _ => (Cause::AmbiguousStream, None),
            }
        };
        Lost { cause, exit_code, said: end.said }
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

/// Only a confirmed new turn ends the previous turn's record: the task has
/// started it or reported an item of it. A receipt alone confirms nothing,
/// because a busy rejection can follow it while the lost turn still runs.
/// Events of the turn that was lost itself never end its own record.
pub(super) fn new_turn(monitor: &mut CloudMonitor, turn: &str) {
    if monitor.disconnect.as_ref().is_some_and(|d| d.turn.as_deref() != Some(turn)) {
        monitor.disconnect = None;
    }
}

/// Fixed wording per cause, plus at most an exit code.
pub(super) fn phrase(cause: Cause, exit_code: Option<i32>) -> Option<String> {
    Some(match (cause, exit_code) {
        (Cause::StreamError, _) => "Codex reported that its stream was lost".into(),
        (Cause::EofWithoutTerminal, _) => "the stream closed without a result".into(),
        (Cause::MalformedStream, _) => "the stream had unreadable output".into(),
        (Cause::AmbiguousStream, _) => "the stream's output could not be matched to this task".into(),
        (Cause::ReadFailure, _) => "the stream could not be read".into(),
        (Cause::LauncherExit, Some(code)) => format!("the Codex launcher exited with code {code} before a result"),
        (Cause::LauncherExit, None) => "the Codex launcher exited before a result".into(),
        (Cause::OutcomeNotRecorded, _) => "the result could not be recorded".into(),
        (Cause::Unknown, _) => return None,
    })
}

/// The error of a launch that returned no task ID. Built from fixed wording only.
pub(super) fn no_task_id(lost: Lost) -> String {
    let why: Vec<String> = phrase(lost.cause, lost.exit_code).into_iter().chain(lost.said.map(Into::into)).collect();
    let why = if why.is_empty() { String::new() } else { format!(" ({})", why.join("; ")) };
    format!("No cloud task ID received{why}. Verify the task in Codex before creating another worker.")
}

/// The disconnect notice.
pub(super) fn notice(disconnect: Option<&CloudDisconnect>) -> String {
    let why = disconnect.and_then(|d| phrase(d.cause, d.exit_code)).map(|p| format!(": {p}")).unwrap_or_default();
    format!("No live cloud stream{why}. Task status unknown. Council cannot passively reconnect or replay missed messages and logs. Check chatgpt.com/codex. Sending a message starts a follow-up turn.")
}

#[cfg(test)]
mod tests;
