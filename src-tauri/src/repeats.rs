//! Log lines for something that stays wrong, or has to wait, for as long as it lasts.
//!
//! The heartbeat and the queue look at the same things again every few seconds or minutes. Without a limit each look
//! writes the same line. Here the first one is written, then one an hour that says how many were held back, and one when
//! it is over. A reason that wasn't there before is written at once.
//!
//! Only for what is looked at again and again. Starts, stops, restarts, recoveries, and failures to save something
//! keep using `eprintln!`, so each one is written.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(60 * 60);
/// Places and subjects remembered at once. The one that was quiet longest goes first.
const MOST: usize = 512;
/// Reasons remembered for each, so that two taking turns don't count as new every time.
const REASONS: usize = 8;
/// Of a line that is kept to be written again, and of a reason.
const LONGEST: usize = 600;

struct Entry {
    reasons: Vec<String>,
    /// The last line, without "council: ".
    line: String,
    held: u32,
    /// When a line was last written.
    written: Instant,
    /// When it last happened.
    seen: Instant,
}

impl Entry {
    fn held_back(&self, now: Instant) -> String {
        let minutes = now.saturating_duration_since(self.written).as_secs().div_ceil(60).max(1);
        format!("{} ({} more times in {minutes} min)", self.line, self.held)
    }
}

/// The same with a clock passed in. Every call returns the lines to write.
#[derive(Default)]
struct Repeats(HashMap<(&'static str, String), Entry>);

impl Repeats {
    fn note(&mut self, place: &'static str, subject: &str, reason: &str, line: String, now: Instant) -> Vec<String> {
        let mut out = self.settle(now);
        let (reason, kept) = (kind(reason), cut(&line));
        let key = (place, subject.to_string());
        if let Some(e) = self.0.get_mut(&key) {
            e.seen = now;
            if e.reasons.contains(&reason) {
                e.held += 1;
                e.line = kept;
                if now.saturating_duration_since(e.written) >= EVERY {
                    out.push(e.held_back(now));
                    (e.held, e.written) = (0, now);
                }
                return out;
            }
            if e.held > 0 {
                out.push(e.held_back(now));
            }
            if e.reasons.len() == REASONS {
                e.reasons.remove(0);
            }
            e.reasons.push(reason);
            (e.held, e.written, e.line) = (0, now, kept);
            out.push(line);
            return out;
        }
        if self.0.len() >= MOST {
            if let Some(oldest) = self.0.iter().min_by_key(|(_, e)| e.seen).map(|(k, _)| k.clone()) {
                out.extend(self.0.remove(&oldest).filter(|e| e.held > 0).map(|e| e.held_back(now)));
            }
        }
        self.0.insert(key, Entry { reasons: vec![reason], line: kept, held: 0, written: now, seen: now });
        out.push(line);
        out
    }

    fn over(&mut self, place: &'static str, subject: &str, now: Instant) -> Vec<String> {
        self.0.remove(&(place, subject.to_string())).map(|e| format!("over: {}", if e.held > 0 { e.held_back(now) } else { e.line })).into_iter().collect()
    }

    /// What nobody said was over, but hasn't happened for an hour: write what was held back, and forget it.
    fn settle(&mut self, now: Instant) -> Vec<String> {
        let mut out = vec![];
        self.0.retain(|_, e| {
            let keep = now.saturating_duration_since(e.seen) < EVERY;
            if !keep && e.held > 0 {
                out.push(format!("{}, and not for the last hour", e.held_back(e.seen)));
            }
            keep
        });
        out
    }
}

fn cut(text: &str) -> String {
    text.chars().take(LONGEST).collect()
}

/// A reason without what differs each time it is given: times, durations, sizes, ids and long numbers. A short number
/// stays, as it can be the whole difference: exit code 1 or 125, HTTP 404 or 500.
fn kind(reason: &str) -> String {
    const UNITS: [&str; 13] = ["ms", "s", "sec", "secs", "second", "seconds", "min", "mins", "minute", "minutes", "bytes", "kb", "mb"];
    let mut words: Vec<String> = vec![];
    for word in reason.split_whitespace() {
        let core = word.trim_matches(|c: char| !c.is_alphanumeric());
        let digits = core.chars().filter(char::is_ascii_digit).count();
        let unit = core.trim_start_matches(|c: char| c.is_ascii_digit() || ".:".contains(c)).to_lowercase();
        let varies = digits > 3 // 4217, 2026-12-28T05:40:56Z
            || core.starts_with(|c: char| c.is_ascii_digit()) && (UNITS.contains(&unit.as_str()) || core.contains([':', '.'])) // 45ms, 1.25s, 10:31:07
            || digits > 0 && core.len() > 6 && core.chars().all(|c| c.is_ascii_hexdigit() || c == '-') // 6f1e2c9a
            || digits > 0 && words.last().is_some_and(|w| ["task", "request", "pid"].contains(&w.as_str()));
        if UNITS.contains(&core.to_lowercase().as_str()) {
            if let Some(last) = words.last_mut().filter(|w| w.chars().all(|c| c.is_ascii_digit())) {
                *last = "#".into();
            }
        }
        words.push(if varies { "#".into() } else { word.to_lowercase() });
    }
    cut(&words.join(" "))
}

static ALL: LazyLock<Mutex<Repeats>> = LazyLock::new(Mutex::default);

fn write(with: impl FnOnce(&mut Repeats, Instant) -> Vec<String>) {
    let lines = with(&mut ALL.lock().unwrap_or_else(|p| p.into_inner()), Instant::now());
    // After the lock: what reads these lines can be slow.
    for line in lines {
        eprintln!("council: {line}");
    }
}

/// `line` is about `subject` at `place`, because of `reason`. Write it unless that was said already.
pub(crate) fn note(place: &'static str, subject: &str, reason: &str, line: String) {
    write(|all, now| all.note(place, subject, reason, line, now));
}

/// That is over, if it was there.
pub(crate) fn over(place: &'static str, subject: &str) {
    write(|all, now| all.over(place, subject, now));
}

/// [`note`] for an error, [`over`] for anything else.
pub(crate) fn check<T>(place: &'static str, subject: &str, result: &anyhow::Result<T>, what: impl FnOnce() -> String) {
    match result {
        Ok(_) => over(place, subject),
        Err(e) => note(place, subject, &format!("{e:#}"), format!("{}: {e:#}", what())),
    }
}

/// Once per heartbeat, so that counts are written also when nothing else is.
pub(crate) fn settle() {
    write(|all, now| all.settle(now));
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Duration = Duration::from_secs(30);

    fn say(r: &mut Repeats, subject: &str, reason: &str, now: Instant) -> Vec<String> {
        r.note("handoff", subject, reason, format!("thread {subject} waits: {reason}"), now)
    }

    #[test]
    fn a_thousand_looks_write_one_line_and_one_an_hour() {
        let (mut r, mut now, mut out) = (Repeats::default(), Instant::now(), vec![]);
        for _ in 0..1000 {
            out.extend(say(&mut r, "12", "no free slot", now));
            now += LOOK;
        }
        // 999 looks after the first take 8.3 hours.
        assert_eq!(out.len(), 1 + 8, "{out:#?}");
        assert_eq!(out[0], "thread 12 waits: no free slot");
        assert!(out[1..].iter().all(|l| l == "thread 12 waits: no free slot (120 more times in 60 min)"));
        // Nothing is lost: what is left is told when it ends, once.
        assert_eq!(r.over("handoff", "12", now), ["over: thread 12 waits: no free slot (39 more times in 20 min)"]);
        assert!(r.over("handoff", "12", now).is_empty());
        // And it is news again.
        assert_eq!(say(&mut r, "12", "no free slot", now).len(), 1);
        assert_eq!(r.over("handoff", "12", now), ["over: thread 12 waits: no free slot"]);
    }

    #[test]
    fn a_new_reason_is_written_at_once_and_the_count_before_it() {
        let (mut r, now) = (Repeats::default(), Instant::now());
        for _ in 0..3 {
            say(&mut r, "12", "exit code 1", now);
        }
        assert_eq!(say(&mut r, "12", "exit code 125", now), ["thread 12 waits: exit code 1 (2 more times in 1 min)", "thread 12 waits: exit code 125"]);
        // Taking turns, neither is new.
        for _ in 0..50 {
            assert!(say(&mut r, "12", "exit code 1", now).is_empty());
            assert!(say(&mut r, "12", "exit code 125", now).is_empty());
        }
    }

    #[test]
    fn subjects_and_places_do_not_hide_each_other() {
        let (mut r, now) = (Repeats::default(), Instant::now());
        assert_eq!(say(&mut r, "1", "no free slot", now).len(), 1);
        assert_eq!(say(&mut r, "2", "no free slot", now).len(), 1);
        assert_eq!(r.note("overflow", "1", "no free slot", "other".into(), now), ["other"]);
        r.over("handoff", "1", now);
        assert!(say(&mut r, "2", "no free slot", now).is_empty());
    }

    #[test]
    fn what_differs_each_time_is_no_new_reason() {
        for (a, b) in [
            ("timed out after 31 s", "timed out after 9 s"),
            ("took 1.25s", "took 31.5s"),
            ("took 45ms, request 7", "took 9ms, request 12"),
            ("at 10:31:07 no answer", "at 10:31:37 no answer"),
            ("[2026-12-28T05:40:56Z] refused", "[2026-12-29T01:02:03Z] refused"),
            ("request req_011CPqzABC failed", "request req_02DQraXYZ failed"),
            ("task 41 panicked with message \"no\"", "task 977 panicked with message \"no\""),
            ("can't read 6f1e2c9a", "can't read 00aabb17"),
        ] {
            assert_eq!(kind(a), kind(b));
        }
        for (a, b) in [
            ("exit code 1", "exit code 125"),
            ("HTTP 404", "HTTP 500"),
            ("os error 2", "os error 28"),
            ("no route", "refused"),
            ("task 41 panicked with message \"no\"", "task 41 panicked with message \"yes\""),
            ("", "refused"),
        ] {
            assert_ne!(kind(a), kind(b));
        }
    }

    #[test]
    fn memory_stays_small_and_no_count_is_lost() {
        let (mut r, mut now, mut lines, looks) = (Repeats::default(), Instant::now(), vec![], 2 * MOST);
        for n in 0..looks {
            for _ in 0..3 {
                lines.extend(say(&mut r, &format!("n{n}"), &"long ".repeat(1000), now));
            }
            now += Duration::from_millis(1);
            assert!(r.0.len() <= MOST);
        }
        assert_eq!(lines.iter().filter(|l| l.contains("(2 more times")).count(), looks - MOST);
        assert!(r.0.values().all(|e| e.line.len() <= LONGEST && e.reasons.iter().all(|x| x.len() <= LONGEST)));
        // One that changes its reason all the time is written each time, as new errors must be, but isn't collected.
        for word in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"] {
            assert!(!say(&mut r, "n1023", word, now).is_empty());
        }
        assert!(r.0.values().all(|e| e.reasons.len() <= REASONS));
        // Nobody says that these are over: an hour later their counts are written, and they are forgotten.
        let end = r.settle(now + EVERY);
        assert_eq!(end.len(), MOST - 1);
        assert!(end[0].ends_with("(2 more times in 1 min), and not for the last hour"), "{}", end[0]);
        assert!(r.0.is_empty());
    }
}
