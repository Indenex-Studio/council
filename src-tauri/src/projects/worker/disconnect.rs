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
    /// When the cause was first seen, not when the monitor detached.
    pub at: i64,
    /// The provider progress known at that moment.
    pub last_progress: Option<i64>,
    /// A fixed description of the launcher's own diagnostic, if it matched one.
    /// Shown once in a launch error. Never stored on the monitor.
    pub said: Option<&'static str>,
}

impl Lost {
    pub(super) fn new(cause: Cause, at: i64, last_progress: Option<i64>) -> Self {
        Self { cause, exit_code: None, at, last_progress, said: None }
    }
}

/// The words of one prompt. A CLI can echo its argument, whole, cut short
/// or reshaped, so nothing that could be such an echo is ever read as a
/// diagnosis.
pub(super) struct Echo(std::collections::BTreeSet<String>);

impl Echo {
    pub(super) fn new(prompt: &str) -> Self {
        Self(prompt.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect())
    }

    // A word of the prompt, or the start of one where an echo was cut off.
    fn holds(&self, word: &str) -> bool {
        self.0.range::<str, _>((std::ops::Bound::Included(word), std::ops::Bound::Unbounded)).next().is_some_and(|w| w.starts_with(word))
    }

    /// What the launcher printed, reduced to the plain prose of a diagnostic
    /// that the prompt cannot account for.
    pub(super) fn diagnostic(&self, text: &str) -> Diagnostic {
        Diagnostic(text.lines().map(|line| self.line(line)).collect())
    }

    /// Stands for every character of a quoted span, spaces included.
    const QUOTED: char = '\u{1}';

    /// Blank out quoted spans wherever they start: at a word, after `key=`,
    /// inside brackets. A quoted span is a value the launcher repeats, never
    /// its own statement. Inside a span a backslash escapes the next
    /// character. A span that never closes runs to the end of the line. An
    /// apostrophe directly after a letter or digit is part of a word.
    fn unquoted(line: &str) -> String {
        let mut out = String::with_capacity(line.len());
        let (mut quote, mut escaped, mut before) = (None, false, ' ');
        for c in line.chars() {
            match quote {
                Some(_) if escaped => escaped = false,
                Some(_) if c == '\\' => escaped = true,
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if matches!(c, '"' | '`') || (c == '\'' && !before.is_alphanumeric()) => quote = Some(c),
                None => {
                    out.push(c);
                    before = c;
                    continue;
                }
            }
            out.push(Self::QUOTED);
            before = c;
        }
        out
    }

    fn line(&self, line: &str) -> Line {
        let line = Self::unquoted(line);
        let raw: Vec<&str> = line.split_whitespace().collect();
        // Where an unquoted value starts, nobody can say where it ends: a path
        // or a `key=value` may run on with spaces. The rest of the line is not read.
        let mut value = false;
        let words: Vec<Option<String>> = raw.iter().map(|raw| {
            value |= raw.contains(['=', '/', '\\', Self::QUOTED]);
            if value { return None; }
            // Plain prose only: one run of letters or of digits. A path, a file
            // name, an identifier, a `key=value` or a token is none of these.
            let word = raw.trim_matches(['(', ')', '[', ']', '.', ',', ';', ':', '!', '?']).to_lowercase();
            let prose = !word.is_empty() && (word.chars().all(char::is_alphabetic) || word.bytes().all(|b| b.is_ascii_digit()));
            let own = if prose { !self.holds(&word) } else { word == "rate-limited" && !self.holds("rate") && !self.holds("limited") };
            own.then_some(word)
        }).collect();
        // A stated limit has exactly one of two shapes: `(limit N)`, or
        // `limit N` / `limit: N` ending the line. N is 1 to 9999 as written.
        let number = |raw: &str| (raw.len() <= 4 && !raw.starts_with('0') && !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
            .then(|| raw.parse::<u32>().ok()).flatten();
        let limit = (0..raw.len().saturating_sub(1)).find_map(|i| {
            if words[i].is_none() || words[i + 1].is_none() { return None; }
            let (name, value) = (raw[i].to_ascii_lowercase(), raw[i + 1]);
            if name == "(limit" {
                number(value.trim_end_matches(['.', ',', ';']).strip_suffix(')')?)
            } else if (name == "limit" || name == "limit:") && i + 2 == raw.len() {
                number(value.strip_suffix('.').unwrap_or(value))
            } else {
                None
            }
        });
        Line { words, limit }
    }
}

struct Line {
    /// None stands where something was that is not the launcher's own plain
    /// prose, so its neighbours never join into a phrase.
    words: Vec<Option<String>>,
    limit: Option<u32>,
}

impl Line {
    // A trailing `*` accepts any ending of that word.
    fn has(&self, phrases: &[&[&str]]) -> bool {
        phrases.iter().any(|phrase| self.words.windows(phrase.len()).any(|at| {
            at.iter().zip(*phrase).all(|(word, want)| word.as_deref().is_some_and(|word| match want.strip_suffix('*') {
                Some(stem) => word.starts_with(stem),
                None => word == *want,
            }))
        }))
    }
}

/// The launcher's own statements, line by line. Only the structure of a
/// diagnostic is trusted: whole plain words in order, on one line, before
/// any value. Quoted spans, paths, `key=value` pairs and everything after
/// them, file names, identifiers and anything the prompt contains are not
/// words here, so `reconnect.json`, `limit-7341-x` or
/// `token="x (limit 7341) y"` says nothing.
/// That can cost a specific description. It never produces a wrong one.
/// Nothing kept here leaves this type: callers get fixed descriptions and
/// one validated number.
pub(super) struct Diagnostic(Vec<Line>);

impl Diagnostic {
    const CAPACITY: &'static [&'static [&'static str]] = &[&["usage", "limit"], &["rate", "limit*"], &["rate-limited"],
        &["too", "many"], &["quota"]];

    fn has(&self, phrases: &[&[&str]]) -> bool {
        self.0.iter().any(|line| line.has(phrases))
    }

    /// The diagnostic itself names a lost stream. The same phrases as
    /// `codex::stream_error`, which keeps deciding how the turn ends.
    pub(super) fn stream_error(&self) -> bool {
        self.has(&[&["stream", "ended"], &["stream", "disconnected"], &["reconnect*"], &["connection", "reset"],
            &["timed", "out"], &["transport", "error"]])
    }

    /// Which kind of problem it names, in Council's words.
    pub(super) fn said(&self) -> Option<&'static str> {
        if self.has(&[&["unauthorized"], &["log", "in"], &["login"], &["sign", "in"], &["forbidden"], &["permission", "denied"]]) {
            Some("Codex reported a sign-in or permission problem")
        } else if self.has(Self::CAPACITY) {
            Some("Codex reported a usage or rate limit")
        } else {
            None
        }
    }

    /// The limit a refusal states, only from a line that is itself a
    /// capacity diagnostic and states it in one of the two exact shapes.
    pub(super) fn limit(&self) -> Option<u32> {
        self.0.iter().filter(|line| line.has(Self::CAPACITY)).find_map(|line| line.limit)
    }
}

/// The error of a launch Codex refused. Fixed wording and a validated number only.
pub(super) fn refused(limit: Option<u32>, wait_minutes: i64) -> String {
    let limit = limit.map(|n| format!(" (limit {n})")).unwrap_or_default();
    format!("{}: Codex reported a capacity or rate limit{limit}. Nothing was created in Codex. New cloud tasks on this account wait {wait_minutes} min.",
        crate::projects::cloud_capacity::REFUSED)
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
    /// See [Diagnostic::said].
    pub said: Option<&'static str>,
    /// When reading stopped, and the provider progress known then.
    pub at: i64,
    pub last_progress: Option<i64>,
}

/// What one exec stream showed. The first sign of trouble is the cause:
/// whatever follows a broken stream is a consequence of it. Its time and the
/// progress known then are taken with it, so later events cannot move them.
#[derive(Debug, Default)]
pub(super) struct Tracker(Option<(Cause, i64, Option<i64>)>);

impl Tracker {
    pub(super) fn note(&mut self, cause: Cause, now: i64, last_progress: Option<i64>) {
        self.0.get_or_insert((cause, now, last_progress));
    }

    /// Only for a stream that ended without a usable terminal event.
    pub(super) fn finish(&self, end: End) -> Lost {
        if let Some((cause, at, last_progress)) = self.0 {
            return Lost { said: end.said, ..Lost::new(cause, at, last_progress) };
        }
        let (cause, exit_code) = if end.unrecorded {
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
        Lost { exit_code, said: end.said, ..Lost::new(cause, end.at, end.last_progress) }
    }
}

/// Record the loss on the monitor. One turn keeps its first cause and time,
/// so a later consequence in the same stream cannot rewrite them. Nothing
/// else on the monitor changes: progress, activity and bindings stay as seen.
pub(super) fn record(monitor: &mut CloudMonitor, lost: Lost, turn: &str, item: Option<&str>, task: Option<&str>) {
    if monitor.disconnect.as_ref().is_some_and(|d| d.turn.as_deref() == Some(turn)) {
        if let Some(task) = task { bind_task(monitor, turn, task); }
        return;
    }
    monitor.disconnect = Some(CloudDisconnect::new(lost.cause, lost.at, Some(turn), item, task,
        lost.last_progress, lost.exit_code));
}

/// A stream can be lost before its receipt and still deliver the receipt
/// afterwards. Once that receipt has pinned the task for this same turn, the
/// record of that turn learns it. Nothing else changes: not the cause, not
/// its time, not whether its notice was written. A record of another turn,
/// or one that already names a task, is never touched.
pub(super) fn bind_task(monitor: &mut CloudMonitor, turn: &str, task: &str) -> bool {
    monitor.disconnect.as_mut().filter(|d| d.turn.as_deref() == Some(turn)).is_some_and(|d| d.bind_task(task))
}

/// The timeline reference of a record's one notice. The same record always
/// gives the same reference, which is what makes writing the notice repeatable.
pub(super) fn notice_ref(record: &CloudDisconnect) -> String {
    format!("disconnect-{}-{}", record.turn.as_deref().unwrap_or("turn"), record.at)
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
