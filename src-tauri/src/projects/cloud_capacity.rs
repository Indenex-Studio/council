//! How many new Codex cloud tasks each account may start, and what to do when Codex refuses one.
//!
//! Codex limits how many cloud tasks one account can run at once, and its CLI says so only on
//! stderr, with no task ID on stdout. Before this module Council launched every waiting cloud
//! worker at once, so past that limit each launch failed for good ("No cloud task ID received").
//!
//! * A new cloud task starts only while its account runs fewer than `cloud_task_limit` Codex
//!   cloud tasks (Settings → Workers). The rest wait in the queue, as local work does for a slot.
//! * A launch that Codex refused outright (no output on stdout and an explicit concurrency or
//!   rate-limit error, so nothing was created) puts its account in a cooldown that doubles with
//!   each further refusal (1, 2, 4 … 30 min). New launches on that account wait until it ends.
//!   The limit it hit is remembered for half an hour after the last refusal, then the setting
//!   applies again.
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
    let sql = format!(
        "SELECT count(*) FROM threads WHERE kind='worker' AND cloud=1 AND backend='codex' AND account_id=?1 AND status IN ({})",
        status::RUNNING.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(",")
    );
    st.store.conn().query_row(&sql, [account], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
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
    account_hold(st, t.account_id.as_deref()?)
}

/// Why this account can't take a new Codex cloud task now (a cooldown after a refusal, or its
/// running-task limit), or None when it can.
pub fn account_hold(st: &AppState, account: &str) -> Option<String> {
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
    // Launches refused in one burst (started before this cooldown) count as one strike.
    if a.until <= now {
        a.strikes += 1;
    }
    let wait = backoff(a.strikes.max(1));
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

/// True when the worker's error says that Codex refused to create its task. A launch that ended
/// without a task ID for any other reason (including every one older builds failed with
/// "No cloud task ID received") may exist in Codex, so it is never retried by itself.
pub fn never_created(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.starts_with(REFUSED))
}

/// What the Codex CLI wrote on stderr names a capacity or rate limit, the only refusal that
/// waiting fixes. Sign-in, environment, model and usage errors don't match.
pub fn capacity_refusal(stderr: &str) -> bool {
    let e = stderr.to_ascii_lowercase();
    // A crash or a lost connection may come after Codex accepted the task: never a refusal.
    const UNCERTAIN: [&str; 14] = ["usage limit", "unauthorized", "log in", "login", "panicked", "panic", "error sending request",
        "connection", "reset", "timed out", "timeout", "broken pipe", "eof", "stream"];
    if UNCERTAIN.iter().any(|p| e.contains(p)) {
        return false;
    }
    const CAPACITY: [&str; 6] = ["too many concurrent", "concurrent task limit", "concurrent tasks limit", "rate limit", "rate-limited", "too many requests"];
    if CAPACITY.iter().any(|p| e.contains(p)) {
        return true;
    }
    // An HTTP 429 named as a status, never just the digits somewhere in an id or a path.
    let words: Vec<&str> = e.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.windows(2).any(|w| matches!(w[0], "http" | "status" | "code") && w[1] == "429")
}

/// A short, safe summary of what the Codex CLI wrote to stderr: its last few diagnostic lines (an
/// error, a limit, a refusal), with anything that looks like a credential removed, at most 300
/// characters. None when it wrote no such line.
pub fn excerpt(stderr: &str) -> Option<String> {
    // Only lines that read as a diagnostic, never arbitrary output.
    const DIAGNOSTIC: [&str; 18] = ["error", "limit", "denied", "refused", "invalid", "unknown", "not found", "failed",
        "unauthorized", "forbidden", "too many", "rate", "try again", "capacity", "429", "403", "401", "503"];
    let lines: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| { let l = l.to_ascii_lowercase(); DIAGNOSTIC.iter().any(|d| l.contains(d)) })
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

/// Remove secrets from one line. Pairs and flags come in too many shapes to parse (`a=1&token=x`,
/// `{"x":1,"password":"x"}`, `token := x`, quoted values with spaces), so the first word that
/// names a credential ends the line: its leading name is kept for the diagnosis and everything
/// from there on is redacted. Before that, URL userinfo, known token prefixes and long opaque
/// tokens are redacted word by word.
fn scrub(line: &str) -> String {
    const NAMES: [&str; 15] = ["token", "key", "secret", "password", "passwd", "pwd", "pass", "auth", "session", "cookie", "credential", "bearer", "basic", "sig=", "signature"];
    const PREFIXES: [&str; 13] = ["sk-", "sk_", "ghp_", "gho_", "ghs_", "ghu_", "ghr_", "github_pat_", "xox", "akia", "eyj", "glpat-", "rt_"];
    let mut out = Vec::new();
    for word in line.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        if NAMES.iter().any(|n| lower.contains(n)) {
            // The leading plain name (`password`, `--api-key`, `Proxy-Authorization`), never a value.
            let name: String = word.chars().take_while(|c| c.is_ascii_alphabetic() || *c == '-' || *c == '_').collect();
            let name = if name.to_ascii_lowercase().contains("secret") { String::new() } else { name };
            out.push(format!("{name}[redacted]"));
            break;
        }
        let core = word.trim_matches(|c: char| "\"'`()[]{}<>,;".contains(c));
        // scheme://user:pass@host, and user:pass@host without a scheme
        if let Some(at) = core.find("://").and_then(|i| core[i + 3..].find('@').map(|j| (i + 3, i + 3 + j))) {
            out.push(format!("{}[redacted]{}", &core[..at.0], &core[at.1..]));
            continue;
        }
        if let Some(at) = core.find('@').filter(|&at| core[..at].contains(':')) {
            out.push(format!("[redacted]{}", &core[at..]));
            continue;
        }
        let opaque = core.len() >= 16
            && core.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+/=".contains(c))
            && core.chars().any(|c| c.is_ascii_digit())
            && core.chars().any(|c| c.is_ascii_alphabetic());
        let keyish = PREFIXES.iter().any(|p| core.to_ascii_lowercase().starts_with(p));
        out.push(if opaque || keyish { "[redacted]".to_string() } else { word.to_string() });
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_credential_shapes_never_survive() {
        for line in [
            r#"{"access_token":"ghs_abcdefghijklmnop"}"#,
            "https://x-access-token:ghs_AbCdEfGhIjKl@github.com/o/r",
            "password: hunter2xyz",
            "--api-key abcdEFGHijklMNOP",
            "OPENAI_API_KEY is sk_live_abc",
            "OPENAI_API_KEY=abc",
            "token: plain",
            "password hunter2",
            r#"{"api_key": "hunter2"}"#,
            r#"{"password": "hunter2", "x": 1}"#,
            "token = hunter2",
            "password= hunter2",
            "api_key : hunter2",
            r#"{"x":1,"password":"hunter2"}"#,
            "GET https://api.example.com/v1?x=1&token=hunter2 failed",
            "user=bob&password=hunter2",
            "Proxy-Authorization: Basic dXNlcjpwYXNz",
            "token := hunter2",
            "token -> hunter2",
            "pwd=hunter2",
            "passphrase hunter2",
            r#"password="hunter 2""#,
            "x-api-key=val,password=hunter2",
            "Authorization: Bearer abc.def",
            "could not connect to bob:hunter2@db.example.com:5432",
            "https://acct.blob.core.windows.net/c/b?sv=2024&sig=hunter2%2BmNoP%3D",
            "invalid token abcd1234efgh",
            "refresh_token expired: rt_abcdefg",
            "x-api-key abc123",
            "api key 'sk1234'",
        ] {
            let e = excerpt(&format!("error: {line}")).unwrap();
            for leaked in ["ghs_", "hunter", "dXNlcjpwYXNz", "abc.def", "abcdEFGHijklMNOP", "sk_live_abc", "=abc", "plain", "abcd1234efgh", "rt_abcdefg", "abc123", "sk1234"] {
                assert!(!e.contains(leaked), "{leaked} in {e} from {line}");
            }
        }
        assert_eq!(excerpt("Error: too many concurrent tasks").unwrap(), "Error: too many concurrent tasks");
    }

    #[test]
    fn only_capacity_errors_count_as_refusals() {
        assert!(capacity_refusal("Error: too many concurrent cloud tasks (limit 30)"));
        assert!(capacity_refusal("HTTP 429: rate limit exceeded"));
        assert!(capacity_refusal("Error: request failed with status 429"));
        assert!(capacity_refusal("Error: too many concurrent tasks"));
        for other in ["Error: not logged in", "invalid --env", "unknown model", "Usage limit reached", "", "panicked at main.rs",
            "panicked at /src/lib.rs:429:17", "request 7f3a4290 failed: internal error", "req_4f429abc failed",
            "thread 'main' panicked: concurrent map access", "error sending request: connection reset; try again later",
            "rate limit: stream disconnected"] {
            assert!(!capacity_refusal(other), "{other}");
        }
    }

    #[test]
    fn excerpts_keep_the_reason_and_drop_credentials() {
        let err = "Starting…\n\nError: Too many concurrent tasks (limit 30). Retry later.\nAuthorization error: Bearer abc.def\nerror fixture-secret token=xyz sk-live123 9f8e7d6c5b4a39281706f5e4d3c2b1a0\n";
        let e = excerpt(err).unwrap();
        assert!(e.contains("Too many concurrent tasks (limit 30)"), "{e}");
        for leaked in ["abc.def", "fixture-secret", "xyz", "sk-live123", "9f8e7d6c5b4a39281706f5e4d3c2b1a0", "Starting"] {
            assert!(!e.contains(leaked), "{leaked} in {e}");
        }
        assert_eq!(excerpt(" \n\n"), None);
        assert_eq!(excerpt("secret-detail: no active turn"), None, "not a diagnostic");
        assert!(excerpt(&format!("error {}", "x ".repeat(500))).unwrap().chars().count() <= 301);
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
        assert!(!never_created(Some("No cloud task ID received. Verify the task in Codex before creating another worker.")), "may exist in Codex");
        assert!(!never_created(Some("Routing blocked: no route")));
        assert!(!never_created(None));
    }
}
