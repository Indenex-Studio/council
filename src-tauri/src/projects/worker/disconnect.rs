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

/// The words of one prompt, in order. A CLI can echo its argument, so a
/// line that repeats the prompt is never read as the launcher's own
/// statement. Sharing a word with the prompt is not repeating it.
pub(super) struct Echo {
    words: Vec<String>,
    /// For each word, whether it is the last of its prompt line.
    ends_line: Vec<bool>,
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}

/// What a recognized launcher statement is about.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Stream,
    SignIn,
    Capacity,
}

/// Every statement Council recognizes, as the launcher words it at the
/// start of a line. This list is the whole vocabulary: a diagnostic is one
/// of these, or it is unknown. Longer statements come before their own
/// beginnings.
const STATEMENTS: [(&str, Kind); 26] = [
    ("too many concurrent cloud tasks for this account", Kind::Capacity),
    ("too many concurrent cloud tasks", Kind::Capacity),
    ("too many concurrent tasks", Kind::Capacity),
    ("too many requests", Kind::Capacity),
    ("rate limit exceeded", Kind::Capacity),
    ("rate limit reached", Kind::Capacity),
    ("rate limited", Kind::Capacity),
    ("rate-limited", Kind::Capacity),
    ("usage limit reached", Kind::Capacity),
    ("usage limit exceeded", Kind::Capacity),
    ("quota exceeded", Kind::Capacity),
    ("app-server stream disconnected", Kind::Stream),
    ("cloud stream ended", Kind::Stream),
    ("stream disconnected", Kind::Stream),
    ("stream ended", Kind::Stream),
    ("connection reset", Kind::Stream),
    ("transport error", Kind::Stream),
    ("request timed out", Kind::Stream),
    ("timed out", Kind::Stream),
    ("reconnecting", Kind::Stream),
    ("unauthorized", Kind::SignIn),
    ("not logged in", Kind::SignIn),
    ("please log in", Kind::SignIn),
    ("login required", Kind::SignIn),
    ("permission denied", Kind::SignIn),
    ("forbidden", Kind::SignIn),
];

/// One line read as a statement.
struct Statement {
    kind: Kind,
    words: &'static str,
    limit: Option<u32>,
    /// The line is the statement and nothing else.
    whole: bool,
    /// The words of whatever follows it, only to tell an echo from a statement.
    then: Vec<String>,
}

impl Statement {
    /// A line is a statement only in this exact form, from its first character:
    ///
    /// `[error: ]<statement>[ (limit N)][. , ; :]*[<end> | <space> anything]`
    ///
    /// with single ASCII spaces, in any letter case, N from 1 to 9999 as
    /// written. The statement must end as a statement does: at the end of
    /// the line or before a space, with at most sentence punctuation in
    /// between. `reconnecting... 2/5` and `unauthorized: x` end that way,
    /// `reconnecting.json` and `unauthorized:x` do not. The statement and
    /// the limit are read from that fixed beginning only. What follows it
    /// is never read for a cause or a number, whatever it is, so no quoting,
    /// delimiter or script in it matters. A line that does not begin like
    /// this is unknown.
    fn read(line: &str) -> Option<Self> {
        let ended = |rest: &str| {
            let after = rest.trim_start_matches(['.', ',', ';', ':']);
            after.is_empty() || after.starts_with([' ', '\t'])
        };
        let line = line.to_ascii_lowercase();
        let said = line.strip_prefix("error: ").unwrap_or(&line);
        let (words, kind) = *STATEMENTS.iter().find(|(words, _)| said.strip_prefix(words).is_some_and(ended))?;
        let mut rest = &said[words.len()..];
        let mut limit = None;
        if kind == Kind::Capacity {
            let stated = rest.strip_prefix(" (limit ").and_then(|r| r.split_once(')')).filter(|(n, after)| {
                (1..=4).contains(&n.len()) && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()) && ended(after)
            });
            if let Some((n, after)) = stated {
                limit = n.parse().ok();
                rest = after;
            }
        }
        Some(Self { kind, words, limit, whole: rest.is_empty() || rest == ".", then: self::words(&said[words.len()..]).collect() })
    }
}

impl Echo {
    pub(super) fn new(prompt: &str) -> Self {
        let (mut all, mut ends_line) = (vec![], vec![]);
        for line in prompt.split(['\n', '\r']) {
            all.extend(words(line));
            ends_line.resize(all.len(), false);
            if let Some(last) = ends_line.last_mut() { *last = true; }
        }
        Self { words: all, ends_line }
    }

    /// Whether a line that reads as a statement is the prompt coming back.
    /// It is when the prompt holds the statement word for word and the line
    /// then goes on as the prompt does, word for word, until the line ends
    /// (an echo may be cut short) or that line of the prompt ends (the
    /// launcher may resume after its echo). A prompt that merely uses some
    /// of the same words, or the statement in a sentence that this line
    /// does not follow, does not make it an echo.
    fn repeats(&self, statement: &Statement) -> bool {
        let said: Vec<String> = words(statement.words).collect();
        (0..self.words.len().saturating_sub(said.len() - 1)).filter(|&at| self.words[at..at + said.len()] == said[..]).any(|at| {
            // Follow the prompt from the statement on, for as long as the line has words.
            let mut at = at + said.len();
            for next in &statement.then {
                if self.ends_line[at - 1] { return true; }
                if self.words.get(at) != Some(next) { return false; }
                at += 1;
            }
            true
        })
    }

    /// Read what the launcher printed. Lines are taken in order while each
    /// is, in full, one recognized statement. The first line that is
    /// anything else is the last one looked at, and only its fixed
    /// beginning: whatever follows a statement may be a value that runs on
    /// over further lines, so nothing after it can be trusted to be the
    /// launcher's own. Unknown text therefore yields nothing, and the worker
    /// keeps its generic cause.
    pub(super) fn diagnostic(&self, text: &str) -> Diagnostic {
        let mut read = Diagnostic::default();
        for line in text.split(['\n', '\r']).map(|l| l.trim_matches([' ', '\t'])).filter(|l| !l.is_empty()) {
            let Some(statement) = Statement::read(line) else { break };
            // An echo proves nothing, and nothing after it is the launcher's for certain.
            if self.repeats(&statement) { break; }
            match statement.kind {
                Kind::Stream => read.stream = true,
                Kind::SignIn => read.sign_in = true,
                Kind::Capacity => {
                    read.capacity = true;
                    read.limit = read.limit.or(statement.limit);
                }
            }
            if !statement.whole { break; }
        }
        read
    }
}

/// Which recognized statements the launcher made. No text is kept: callers
/// get fixed descriptions and one validated number.
#[derive(Default)]
pub(super) struct Diagnostic {
    stream: bool,
    sign_in: bool,
    capacity: bool,
    limit: Option<u32>,
}

impl Diagnostic {
    /// The launcher itself stated that its stream was lost. Unlike
    /// `codex::stream_error`, which keeps deciding how the turn ends, this
    /// never searches free text.
    pub(super) fn stream_error(&self) -> bool {
        self.stream
    }

    /// Which kind of problem it stated, in Council's words.
    pub(super) fn said(&self) -> Option<&'static str> {
        if self.sign_in {
            Some("Codex reported a sign-in or permission problem")
        } else if self.capacity {
            Some("Codex reported a usage or rate limit")
        } else {
            None
        }
    }

    /// What may be said about a launch the queue treats as refused. Whether
    /// it is refused is the queue's decision (`cloud_capacity`), made on
    /// other grounds. This is only what Council may claim Codex said.
    pub(super) fn refusal(&self) -> Refusal {
        if self.capacity { Refusal::Reported(self.limit) } else { Refusal::Unverified }
    }
}

/// What the launcher verifiably said when a launch is treated as refused.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Refusal {
    /// A recognized capacity statement, with the limit it gave, if any.
    Reported(Option<u32>),
    /// Nothing recognized. No cause is claimed.
    Unverified,
}

impl Refusal {
    /// For the log. Nothing the launcher printed.
    pub(super) fn log(self, thread: i64) -> String {
        match self {
            Self::Reported(_) => format!("council: Codex refused a cloud task for thread {thread} (capacity or rate limit)"),
            Self::Unverified => format!("council: no cloud task was created for thread {thread} (reason not recognized)"),
        }
    }
}

/// The error of a launch treated as refused. Fixed wording and a validated
/// number only. A limit is claimed only when the launcher verifiably
/// reported one. Otherwise no cause is given.
pub(super) fn refused(refusal: Refusal, wait_minutes: i64) -> String {
    let why = match refusal {
        Refusal::Reported(Some(n)) => format!("Codex reported a capacity or rate limit (limit {n})"),
        Refusal::Reported(None) => "Codex reported a capacity or rate limit".to_string(),
        Refusal::Unverified => "the launcher ended without creating one, and Council did not recognize its reason".to_string(),
    };
    format!("{}: {why}. Nothing was created in Codex. New cloud tasks on this account wait {wait_minutes} min.",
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
