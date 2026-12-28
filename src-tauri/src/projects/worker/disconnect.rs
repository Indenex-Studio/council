//! Why a Codex cloud turn's local stream was lost.
//!
//! Council records what it saw itself: a label, a time and the IDs of the
//! turn. It never keeps what the CLI printed, and it never guesses at the
//! network or at what the task did afterwards. A user stop, a provider
//! failure and a busy rejection have their own outcomes and record nothing.

use crate::backends::codex::rejected_busy;
use crate::store::{CloudDisconnect, CloudDisconnectCause as Cause, CloudFirstLoss, CloudMonitor, CloudPhase as Phase, CloudReason as Reason};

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
    /// Shown once, in a launch error or beside the notice. Never stored on the monitor.
    pub said: Option<&'static str>,
    pub phase: Option<Phase>,
    /// From the start of the launcher to `at`.
    pub elapsed_ms: Option<i64>,
    pub reason: Option<Reason>,
}

impl Lost {
    pub(super) fn new(cause: Cause, at: i64, last_progress: Option<i64>) -> Self {
        Self { cause, exit_code: None, at, last_progress, said: None, phase: None, elapsed_ms: None, reason: None }
    }
}

/// The words of one prompt, in order. A CLI can echo its argument, so a
/// statement the prompt itself contains is never read as the launcher's
/// own. Sharing some of its words with the prompt is not containing it.
pub(super) struct Echo {
    words: Vec<String>,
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
        Some(Self { kind, words, limit, whole: rest.is_empty() || rest == "." })
    }
}

impl Echo {
    pub(super) fn new(prompt: &str) -> Self {
        Self { words: words(prompt).collect() }
    }

    /// Whether a line that reads as a statement may be the prompt coming
    /// back. It may be whenever the prompt holds the statement's words in
    /// order, wherever, and whatever the line says after them: an echo can
    /// be cut anywhere and the launcher can go on in its own words right
    /// after it, which nothing tells apart from a statement of its own. An
    /// echo can also be cut inside a word, so the statement's first word may
    /// be the end of a prompt word and its last word the beginning of one.
    /// A prompt that only uses some of the same words, or all of them apart
    /// from each other, does not hold the statement.
    fn repeats(&self, statement: &Statement) -> bool {
        let said: Vec<String> = words(statement.words).collect();
        let last = said.len() - 1;
        self.words.windows(said.len()).any(|prompt| (0..=last).all(|i| {
            let (prompt, word) = (prompt[i].as_str(), said[i].as_str());
            // One word can be cut at both ends: `reconnecting` out of `isReconnectingNow`.
            prompt == word || (last == 0 && prompt.contains(word)) || (i == 0 && prompt.ends_with(word)) || (i == last && prompt.starts_with(word))
        }))
    }

    /// One of its lines is Codex's busy sentence, and the prompt doesn't hold that sentence.
    fn busy(&self, text: &str) -> bool {
        let words = "remote thread already has an active turn";
        rejected_busy(text) && !self.repeats(&Statement { kind: Kind::Stream, words, limit: None, whole: true })
    }

    /// Codex verifiably refused the message as busy: the sentence is all there is, and it can't be
    /// the prompt coming back. Only this shows that sending again can't start a second turn.
    pub(super) fn rejection(&self, text: &str) -> bool {
        text.trim().lines().count() == 1 && self.busy(text)
    }

    /// The kind of reason the launcher gave in this text. Only a label for the
    /// record: it decides neither the cause nor whether anything is sent again.
    pub(super) fn reason(&self, text: &str) -> Reason {
        if text.trim().is_empty() { return Reason::None; }
        let read = self.diagnostic(text);
        if read.sign_in {
            Reason::SignIn
        } else if read.capacity {
            Reason::Capacity
        } else if read.stream_error() {
            Reason::StreamLost
        } else if self.busy(text) {
            Reason::Busy
        } else {
            Reason::Unrecognized
        }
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
            // Where this line ends in the text, to date it by when it arrived.
            let end = line.as_ptr() as usize - text.as_ptr() as usize + line.len();
            let Some(statement) = Statement::read(line) else { break };
            // An echo proves nothing, and nothing after it is the launcher's for certain.
            if self.repeats(&statement) { break; }
            match statement.kind {
                Kind::Stream => { read.stream.get_or_insert(end); }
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
    /// Where the first line stating a lost stream ends.
    stream: Option<usize>,
    sign_in: bool,
    capacity: bool,
    limit: Option<u32>,
}

impl Diagnostic {
    /// The launcher itself stated that its stream was lost. Unlike
    /// `codex::stream_error`, which keeps deciding how the turn ends, this
    /// never searches free text.
    pub(super) fn stream_error(&self) -> bool {
        self.stream.is_some()
    }

    /// How many bytes of the text had to arrive before that statement was complete.
    pub(super) fn stream_error_after(&self) -> Option<usize> {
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

/// When something was observed, and the provider progress known then.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct When {
    pub at: i64,
    pub last_progress: Option<i64>,
}

/// What the launcher has written to its diagnostic channel so far, shared
/// between the task that reads it and the turn. It stays here: the turn
/// only ever takes fixed facts and times out of it.
#[derive(Default)]
pub(super) struct Stderr {
    pub bytes: Vec<u8>,
    /// How much had arrived by when, with the provider progress known then.
    pub arrived: Vec<(usize, When)>,
    pub truncated: bool,
}

impl Stderr {
    /// What it says so far. While the launcher is still writing, only whole
    /// lines count: the end of an unfinished line could still change what it says.
    fn text(&self, finished: bool) -> Option<&str> {
        if self.truncated { return None; }
        let whole = if finished { self.bytes.len() } else { self.bytes.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1) };
        std::str::from_utf8(&self.bytes[..whole]).ok()
    }

    /// The reason it gives, and Council's words for it. Of a diagnostic that
    /// didn't end, only a recognized reason is known.
    pub(super) fn reason(&self, echo: &Echo, finished: bool) -> (Option<Reason>, Option<&'static str>) {
        let Some(text) = self.text(finished) else {
            return (Some(Reason::Unrecognized).filter(|_| finished), None);
        };
        let reason = Some(echo.reason(text)).filter(|r| finished || !matches!(r, Reason::None | Reason::Unrecognized));
        (reason, echo.diagnostic(text).said())
    }

    /// When the launcher stated that its stream was lost, if it has.
    pub(super) fn stream_error(&self, echo: &Echo, finished: bool) -> Option<When> {
        let text = self.text(finished)?;
        let after = echo.diagnostic(text).stream_error_after()?;
        self.arrived.iter().find(|(total, _)| *total >= after).map(|(_, when)| *when)
    }
}

/// How the launcher's output and process ended. Each part carries the time
/// it was itself observed: output can close long before the launcher exits,
/// or after it, and a diagnostic can arrive long before either.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct End {
    /// Output closed. False when reading stopped for another reason.
    pub eof: bool,
    /// The launcher's exit, if it exited in time: success, its code if it
    /// has one, and when the exit was seen.
    pub exit: Option<(bool, Option<i32>, When)>,
    /// The launcher's own diagnostic named a lost stream, and when that
    /// statement arrived. Only this is kept.
    pub stream_error: Option<When>,
    /// A verified result was read but could not be committed.
    pub unrecorded: bool,
    /// See [Diagnostic::said].
    pub said: Option<&'static str>,
    /// See [Echo::reason]. None when the diagnostic wasn't read to its end.
    pub reason: Option<Reason>,
    /// When reading stopped, and the provider progress known then.
    pub at: i64,
    pub last_progress: Option<i64>,
}

/// What one exec stream showed. The first sign of trouble is the cause:
/// whatever follows a broken stream is a consequence of it. Its time and the
/// progress known then are taken with it, so later events cannot move them.
#[derive(Debug, Default)]
pub(super) struct Tracker {
    first: Option<(Cause, i64, Option<i64>, Option<Phase>)>,
    /// When the launcher was started.
    since: Option<i64>,
    /// How far the turn had got by when.
    reached: Vec<(Phase, i64)>,
}

impl Tracker {
    pub(super) fn started(at: i64) -> Self {
        Self { first: None, since: Some(at), reached: vec![(Phase::NoOutput, at)] }
    }

    pub(super) fn reach(&mut self, phase: Phase, now: i64) {
        if self.reached.last().is_none_or(|(last, _)| *last < phase) { self.reached.push((phase, now)); }
    }

    fn phase(&self) -> Option<Phase> {
        self.reached.last().map(|(phase, _)| *phase)
    }

    pub(super) fn note(&mut self, cause: Cause, now: i64, last_progress: Option<i64>) {
        let phase = self.phase();
        self.first.get_or_insert((cause, now, last_progress, phase));
    }

    /// Only for a stream that ended without a usable terminal event.
    pub(super) fn finish(&self, end: End) -> Lost {
        let mut lost = self.cause(end);
        lost.reason = end.reason;
        lost.elapsed_ms = self.since.map(|since| (lost.at - since).max(0));
        lost.phase = match (self.first, end.stream_error) {
            // As far as the turn was when that sign was seen.
            (Some((cause, at, _, phase)), _) if (cause, at) == (lost.cause, lost.at) => phase,
            (_, Some(when)) if lost.cause == Cause::StreamError =>
                self.reached.iter().rev().find(|(_, at)| *at <= when.at).map(|(phase, _)| *phase),
            // The exit can be seen before the last output is read. All of it came from this turn.
            _ => self.phase(),
        };
        lost
    }

    fn cause(&self, end: End) -> Lost {
        let lost = |cause, when: When| Lost { said: end.said, ..Lost::new(cause, when.at, when.last_progress) };
        let stopped = When { at: end.at, last_progress: end.last_progress };
        // Trouble in the output and a loss stated in the diagnostic come on
        // two channels. Whichever was seen first is the cause.
        let stated = end.stream_error.map(|when| (Cause::StreamError, when));
        let output = self.first.map(|(cause, at, last_progress, _)| (cause, When { at, last_progress }));
        match (output, stated) {
            (Some((cause, when)), Some((_, stated))) if when.at <= stated.at => lost(cause, when),
            (Some((cause, when)), None) => lost(cause, when),
            _ if end.unrecorded && output.is_none() => lost(Cause::OutcomeNotRecorded, stopped),
            (_, Some((cause, when))) => lost(cause, when),
            (None, None) => match end.exit {
                // Dated when the exit was seen, not when the output closed.
                Some((false, exit_code, when)) => Lost { exit_code, ..lost(Cause::LauncherExit, when) },
                // A clean exit, or a launcher still running behind closed output.
                _ if end.eof => lost(Cause::EofWithoutTerminal, stopped),
                _ => lost(Cause::AmbiguousStream, stopped),
            },
        }
    }
}

/// The reason that says more. Between equals the first one stays.
pub(super) fn telling(first: Option<Reason>, later: Option<Reason>) -> Option<Reason> {
    let says = |reason: Option<Reason>| match reason {
        None | Some(Reason::Unknown) => 0,
        Some(Reason::None) => 1,
        Some(Reason::Unrecognized) => 2,
        Some(Reason::StreamLost) => 3,
        Some(Reason::Busy | Reason::Capacity | Reason::SignIn) => 4,
    };
    if says(later) > says(first) { later } else { first }
}

/// Record the loss on the monitor. One turn keeps its first cause and time,
/// so a later consequence in the same stream cannot rewrite them. Nothing
/// else on the monitor changes: progress, activity and bindings stay as seen.
pub(super) fn record(monitor: &mut CloudMonitor, lost: Lost, turn: &str, item: Option<&str>, task: Option<&str>) {
    if monitor.disconnect.as_ref().is_some_and(|d| d.turn.as_deref() == Some(turn)) {
        if let Some(task) = task { bind_task(monitor, turn, task); }
        // The launcher can give its reason after the loss was recorded.
        if let Some(d) = &mut monitor.disconnect { d.reason = telling(d.reason, lost.reason); }
        return;
    }
    let mut record = CloudDisconnect::new(lost.cause, lost.at, Some(turn), item, task, lost.last_progress, lost.exit_code);
    record.phase = lost.phase;
    record.elapsed_ms = lost.elapsed_ms;
    record.reason = lost.reason;
    // No confirmed turn ended the earlier record, so this loss follows it. Both are
    // what Council saw. That one came after the other doesn't make it the reason.
    if let Some(before) = monitor.disconnect.take().filter(|d| d.task.is_none() || task.is_none() || d.task.as_deref() == task) {
        record.earlier = before.earlier.saturating_add(1);
        record.first = Some(before.first.unwrap_or(CloudFirstLoss { cause: before.cause, at: before.at, exit_code: before.exit_code }));
    }
    monitor.disconnect = Some(record);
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

/// When and how early the launcher failed, in fixed words and numbers.
fn timing(d: &CloudDisconnect) -> String {
    let after = d.elapsed_ms.map(|ms| {
        let sending = if d.item.is_some() { "to send a follow-up" } else { "with the brief" };
        let age = match ms { 0..1000 => "less than a second".into(), 1000..120_000 => format!("{} s", ms / 1000), _ => format!("{} min", ms / 60_000) };
        format!("{age} after Council started it {sending}")
    });
    let phase = d.phase.and_then(|phase| Some(match phase {
        Phase::NoOutput => "before Codex answered",
        Phase::BeforeReceipt => "before Codex named the task",
        Phase::Receipt => "before the turn was seen to start",
        Phase::TurnStarted => "before the turn showed progress",
        Phase::Progress => "after the turn had shown progress",
        Phase::Unknown => return None,
    }));
    let parts: Vec<String> = after.into_iter().chain(phase.map(Into::into)).collect();
    if parts.is_empty() { String::new() } else { format!(", {}", parts.join(", ")) }
}

/// What else is known about the loss, in whole sentences.
fn details(d: &CloudDisconnect) -> String {
    let mut out = String::new();
    // A limit, a sign-in problem and a lost stream are told elsewhere.
    match d.reason {
        Some(Reason::Busy) => out += " Codex also said that this task has an active turn, but not clearly enough to send again. Check the task in Codex first.",
        Some(Reason::Unrecognized) if d.cause == Cause::LauncherExit => out += " It gave a reason that Council doesn't recognize.",
        Some(Reason::None) if d.cause == Cause::LauncherExit => out += " It gave no reason.",
        _ => {}
    }
    if let Some(first) = &d.first {
        let why = phrase(first.cause, first.exit_code).unwrap_or_else(|| "the reason is not known".into());
        out += &format!(" This is stream loss {} in a row. The first was a separate one: {why}.", d.earlier.saturating_add(1));
    }
    out
}

/// The disconnect notice.
pub(super) fn notice(disconnect: Option<&CloudDisconnect>) -> String {
    let why = disconnect.and_then(|d| phrase(d.cause, d.exit_code)).map(|p| format!(": {p}")).unwrap_or_default();
    let (timing, details) = disconnect.map(|d| (timing(d), details(d))).unwrap_or_default();
    format!("No live cloud stream{why}{timing}.{details} Task status unknown. Council cannot passively reconnect or replay missed messages and logs. It goes by what the task pushes. Sending a message starts a follow-up turn.")
}

#[cfg(test)]
mod tests;
