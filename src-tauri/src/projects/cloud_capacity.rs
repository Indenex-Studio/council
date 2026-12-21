//! How many new Codex cloud tasks each account may start, and what to do when Codex refuses one.
//!
//! Codex limits how many cloud tasks one account can run at once, and its CLI says so only on
//! stderr, with no task ID on stdout. Before this module Council launched every waiting cloud
//! worker at once, so past that limit each launch failed for good ("No cloud task ID received").
//!
//! * A new cloud task starts only while its account runs fewer than `cloud_task_limit` Codex
//!   cloud tasks (Settings → Workers). The rest wait in the queue, as local work does for a slot.
//! * A launch that Codex refused outright (no output on stdout at all, so nothing was created)
//!   puts its account in a cooldown that doubles with each further refusal (1, 2, 4 … 30 min).
//!   New launches on that account wait until it ends. The limit it hit is remembered for half an
//!   hour, so the queue stops one task short of it, then climbs back as tasks are accepted again.
//! * The refused worker goes back into the cloud queue as the same worker (`cloud_rescue`) and
//!   launches again after the cooldown, as often as it takes. It never falls back to this
//!   computer: local is a last resort, for work that has no cloud path at all.
//!
//! The state is per app (`AppState::cloud_capacity`), never a process-wide static.
use super::{status, AppState, Thread};
use crate::store::now_ms;
use std::collections::HashMap;

/// Default for `cloud_task_limit`: running Codex cloud tasks per account.
pub const DEFAULT_LIMIT: u32 = 12;
/// Starts every error a refused launch leaves on its worker, so the autopilot can recognize it.
pub const REFUSED: &str = "Codex did not accept the cloud task";
/// Older builds failed a launch without any task ID with this text.
pub const LEGACY_NO_ID: &str = "No cloud task ID received";
/// How long a limit learned from a refusal holds.
const LEARNED_MS: i64 = 30 * 60_000;

#[cfg(not(test))]
const BACKOFF_MS: i64 = 60_000;
#[cfg(test)]
const BACKOFF_MS: i64 = 40;
const MAX_BACKOFF_MS: i64 = 30 * 60_000;

#[derive(Default)]
pub(crate) struct Book {
    accounts: HashMap<String, Account>,
}

#[derive(Default, Clone)]
struct Account {
    /// Refusals since the last accepted launch.
    strikes: u32,
    /// No new launch on this account before this time.
    until: i64,
    /// Running tasks that Codex accepted at most, as learned from a refusal, and when.
    learned: Option<(usize, i64)>,
}

fn book(st: &AppState) -> std::sync::MutexGuard<'_, Book> {
    st.cloud_capacity.lock().unwrap_or_else(|p| p.into_inner())
}

/// Wait after the `strikes`-th refusal in a row.
pub fn backoff(strikes: u32) -> i64 {
    (BACKOFF_MS << strikes.saturating_sub(1).min(10)).min(MAX_BACKOFF_MS)
}

/// Codex cloud tasks on this account that are starting or running now. Idle tasks have finished
/// their turn in Codex, and queued ones haven't started.
pub fn running(st: &AppState, account: &str) -> usize {
    st.store
        .threads(None)
        .unwrap_or_default()
        .iter()
        .filter(|t| {
            t.kind == "worker"
                && t.cloud
                && t.backend == "codex"
                && t.account_id.as_deref() == Some(account)
                && status::RUNNING.contains(&t.status.as_str())
        })
        .count()
}

/// The running-task limit for an account now: the setting, or one below the count Codex last
/// refused at, while that is recent.
pub fn limit(st: &AppState, account: &str) -> usize {
    let configured = st.settings().cloud_task_limit.max(1) as usize;
    let now = now_ms();
    match book(st).accounts.get(account).and_then(|a| a.learned) {
        Some((learned, at)) if now - at < LEARNED_MS => configured.min(learned.max(1)),
        _ => configured,
    }
}

/// A worker that would create a new Codex cloud task (rather than follow up on one).
pub fn creates(t: &Thread) -> bool {
    t.cloud && t.backend == "codex" && t.session_id.is_none() && t.generation == 0
}

/// Why a new Codex cloud task can't start on this account now, or None when it can.
pub fn hold(st: &AppState, t: &Thread) -> Option<String> {
    if !creates(t) {
        return None;
    }
    let account = t.account_id.as_deref()?;
    let until = book(st).accounts.get(account).map_or(0, |a| a.until);
    let now = now_ms();
    if until > now {
        let mins = ((until - now) + 59_999) / 60_000;
        return Some(format!("Codex refused a new cloud task on this account; waiting {mins} min before starting more"));
    }
    let (running, limit) = (running(st, account), limit(st, account));
    (running >= limit).then(|| format!("{running} Codex cloud tasks are running on this account (limit {limit})"))
}

/// Codex refused a new task on this account while `running` others ran. Returns the wait before
/// the next try.
pub fn refused(st: &AppState, account: &str, running: usize) -> i64 {
    let now = now_ms();
    let mut b = book(st);
    let a = b.accounts.entry(account.to_string()).or_default();
    a.strikes += 1;
    let wait = backoff(a.strikes);
    a.until = a.until.max(now + wait);
    // A refusal with nothing else running says nothing about concurrency (sign-in, an outage).
    if running > 0 {
        let lower = a.learned.filter(|(_, at)| now - at < LEARNED_MS).map_or(running, |(n, _)| n.min(running));
        a.learned = Some((lower, now));
    }
    wait
}

/// Codex accepted a new task on this account: the cooldown ends, and a learned limit below what
/// runs now rises to it.
pub fn accepted(st: &AppState, account: &str) {
    let running = running(st, account);
    let mut b = book(st);
    let Some(a) = b.accounts.get_mut(account) else { return };
    a.strikes = 0;
    a.until = 0;
    if let Some((n, at)) = a.learned {
        if running > n {
            a.learned = Some((running, at));
        }
    }
}

/// True when the worker's error says that Codex never created its task: a refused launch, or an
/// older build's launch that ended without a task ID.
pub fn never_created(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.contains(REFUSED) || e.contains(LEGACY_NO_ID))
}

/// A short, safe summary of what the Codex CLI wrote to stderr: its last few lines, with anything
/// that looks like a credential removed, at most 300 characters. None when it wrote nothing.
pub fn excerpt(stderr: &str) -> Option<String> {
    let lines: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(scrub)
        .collect();
    if lines.is_empty() {
        return None;
    }
    let tail = lines[lines.len().saturating_sub(3)..].join(" / ");
    let mut out: String = tail.chars().take(300).collect();
    if tail.chars().count() > 300 {
        out.push('…');
    }
    Some(out)
}

/// Remove secrets from one line: bearer tokens, key=value secrets, and long opaque tokens.
fn scrub(line: &str) -> String {
    let mut out = Vec::new();
    let mut redact_next = false;
    for word in line.split_whitespace() {
        if redact_next {
            out.push("[redacted]".to_string());
            redact_next = false;
            continue;
        }
        let lower = word.to_ascii_lowercase();
        if lower.starts_with("authorization") || lower.starts_with("cookie") {
            out.push(word.to_string());
            out.push("[redacted]".to_string());
            break;
        }
        if lower == "bearer" || lower.ends_with("token:") || lower.ends_with("key:") {
            out.push(word.to_string());
            redact_next = true;
            continue;
        }
        if let Some((k, _)) = word.split_once('=') {
            let k = k.to_ascii_lowercase();
            if ["token", "key", "secret", "password", "auth", "session", "cookie"].iter().any(|s| k.contains(s)) {
                out.push(format!("{}=[redacted]", &word[..word.find('=').unwrap_or(0)]));
                continue;
            }
        }
        let opaque = word.len() >= 24
            && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+/=".contains(c))
            && word.chars().any(|c| c.is_ascii_digit())
            && word.chars().any(|c| c.is_ascii_alphabetic());
        let keyish = ["sk-", "ghp_", "gho_", "github_pat_", "eyj"].iter().any(|p| lower.starts_with(p));
        if opaque || keyish || lower.contains("secret") {
            out.push("[redacted]".to_string());
        } else {
            out.push(word.to_string());
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_keep_the_reason_and_drop_credentials() {
        let err = "Starting…\n\nError: Too many concurrent tasks (limit 30). Retry later.\nAuthorization: Bearer abc.def\nfixture-secret token=xyz sk-live123 9f8e7d6c5b4a39281706f5e4d3c2b1a0\n";
        let e = excerpt(err).unwrap();
        assert!(e.contains("Too many concurrent tasks (limit 30)"), "{e}");
        for leaked in ["abc.def", "fixture-secret", "xyz", "sk-live123", "9f8e7d6c5b4a39281706f5e4d3c2b1a0", "Starting"] {
            assert!(!e.contains(leaked), "{leaked} in {e}");
        }
        assert_eq!(excerpt(" \n\n"), None);
        assert!(excerpt(&"x".repeat(1000)).unwrap().chars().count() <= 301);
    }

    #[test]
    fn backoff_doubles_up_to_half_an_hour() {
        assert_eq!(backoff(1), BACKOFF_MS);
        assert_eq!(backoff(2), 2 * BACKOFF_MS);
        assert_eq!(backoff(3), 4 * BACKOFF_MS);
        assert!(backoff(40) <= MAX_BACKOFF_MS);
    }

    #[test]
    fn refused_and_legacy_launches_are_recognized() {
        assert!(never_created(Some("Codex did not accept the cloud task: limit")));
        assert!(never_created(Some("No cloud task ID received. Verify the task in Codex before creating another worker.")));
        assert!(!never_created(Some("Routing blocked: no route")));
        assert!(!never_created(None));
    }
}
