//! Accounts that Claude refuses a new web session.
//!
//! Council learns how much usage an account has only from that account's own command line, and only
//! while something runs there. So after a reset, or when the plan or the permission for web
//! sessions is gone, it has nothing to go by until Claude says no. That answer is kept here, and
//! [`super::launch`] and the account pickers ask it (`routing::select`), so that no worker, review or
//! fresh session is given to the account again until the hold ends. It ends with a web session
//! that starts, with a new sign-in, or after an hour. Then one launch may try the account again, and
//! each refusal after that doubles the wait, up to a day.
//!
//! Only new web sessions are held. Work on this computer and messages to open sessions go on.
use crate::store::{now_ms, Store};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

const HOUR_MS: i64 = 3_600_000;
const LONGEST_MS: i64 = 24 * HOUR_MS;

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS web_refusals(
            account_id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
            status INTEGER NOT NULL, strikes INTEGER NOT NULL, until INTEGER NOT NULL)",
    )?;
    Ok(())
}

/// No web session starts on this account now.
#[derive(Debug)]
pub(crate) struct Held(String);

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Held {}

/// Claude was asked for a session and refused, so there is none.
#[derive(Debug)]
pub(crate) struct Refused {
    pub status: u16,
    text: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refused {}

impl Refused {
    pub(crate) fn new(status: u16, account: &str) -> Self {
        Self { status, text: format!("Claude refused to open a web session on {account} (error {status}). Nothing was started") }
    }
}

/// The status with which Claude refused to create a session, when it is about the account: not
/// signed in, no plan for it, not allowed, or no usage left. The terminal output that `text` quotes
/// has lost its spaces. A server error or a lost connection says nothing about the account.
pub(crate) fn status(text: &str) -> Option<u16> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let (_, why) = text.split_once("cloudsessioncreatefailed")?;
    let (_, code) = why.split_once("statuscode")?;
    let code: String = code.chars().take_while(char::is_ascii_digit).collect();
    code.parse().ok().filter(|c| matches!(c, 401 | 402 | 403 | 429))
}

/// Claude refused this account. True when that is news, so that it is told once and not again at
/// each later try.
pub(crate) fn record(store: &Store, account: &str, status: u16) -> Result<bool> {
    let now = now_ms();
    let c = store.conn();
    let before: Option<(i64, i64)> = c.query_row("SELECT strikes,until FROM web_refusals WHERE account_id=?1", [account], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    // A launch that was on its way when the hold began is the same refusal.
    let strikes = before.map_or(1, |(n, until)| if until > now { n } else { n + 1 });
    let wait = HOUR_MS.saturating_mul(1 << (strikes - 1).clamp(0, 10)).min(LONGEST_MS);
    c.execute(
        "INSERT INTO web_refusals(account_id,status,strikes,until) VALUES(?1,?2,?3,?4)
         ON CONFLICT(account_id) DO UPDATE SET status=excluded.status,strikes=excluded.strikes,until=max(until,excluded.until)",
        params![account, status, strikes, now + wait],
    )?;
    Ok(before.is_none())
}

/// A web session started on this account, or the user signed in to it again.
pub(crate) fn clear(store: &Store, account: &str) -> Result<()> {
    store.conn().execute("DELETE FROM web_refusals WHERE account_id=?1", [account])?;
    Ok(())
}

/// Until when nothing new starts on the web with this account (unix ms).
pub(crate) fn until(store: &Store, account: &str) -> Result<Option<i64>> {
    Ok(store.conn().query_row("SELECT until FROM web_refusals WHERE account_id=?1 AND until>?2", params![account, now_ms()], |r| r.get(0)).optional()?)
}

/// For pickers, which may go on with an account they can't check: the launch asks again.
pub(crate) fn held(store: &Store, account: &str) -> bool {
    until(store, account).unwrap_or_else(|e| {
        eprintln!("council: couldn't read whether Claude refused account {account}: {e:#}");
        None
    }).is_some()
}

/// Whether `e` says that Claude refuses the account, now or a while ago. Nothing was started.
pub(crate) fn caused(e: &anyhow::Error) -> bool {
    e.is::<Refused>() || e.is::<Held>()
}

pub(crate) fn check(store: &Store, account: &str) -> Result<()> {
    let Some(until) = until(store, account)? else { return Ok(()) };
    let name = store.account(account)?.name;
    let minutes = (until - now_ms() + 59_999) / 60_000;
    Err(Held(format!("Claude refused to open a web session on {name}, so Council starts none there for now. It tries that account again in {minutes} min, or after a new sign-in to it in Settings. Use another account")).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::BackendKind;

    #[test]
    fn only_a_refusal_of_the_account_counts() {
        let said = |s: &str| status(&format!("Unexpected Claude prompt or launch output. Claude printed: \"{s}\". Check permissions"));
        assert_eq!(said("Error:Cloudsessioncreatefailed:Requestfailedwithstatuscode403"), Some(403));
        assert_eq!(said("Error: Cloud session create failed: Request failed with status code 429"), Some(429));
        for other in ["Error:Cloudsessioncreatefailed:Requestfailedwithstatuscode500", "Error:Cloudsessioncreatefailed:Requestfailedwithstatuscode4030",
            "Error:Cloudsessioncreatefailed:timeout", "Do you trust this folder? 403", "Request failed with status code 403"] {
            assert_eq!(said(other), None, "{other}");
        }
    }

    #[test]
    fn a_hold_grows_with_each_later_refusal_and_ends_with_a_start() {
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "Apple", None).unwrap().id;
        let hours = || until(&s, &a).unwrap().map(|u| (u - now_ms() + HOUR_MS / 2) / HOUR_MS);
        let wait_over = || s.conn().execute("UPDATE web_refusals SET until=1", []).unwrap();
        assert_eq!(hours(), None);
        assert!(record(&s, &a, 403).unwrap());
        assert_eq!(hours(), Some(1));
        assert!(!record(&s, &a, 403).unwrap(), "told once");
        assert_eq!(hours(), Some(1), "the same refusal");
        for next in [2, 4, 8, 16, 24, 24] {
            wait_over();
            assert!(!held(&s, &a), "one launch may try it");
            assert!(!record(&s, &a, 403).unwrap());
            assert_eq!(hours(), Some(next));
        }
        assert!(check(&s, &a).unwrap_err().is::<Held>());
        clear(&s, &a).unwrap();
        check(&s, &a).unwrap();
        assert!(record(&s, &a, 403).unwrap(), "news again");
        s.remove_account(&a).unwrap();
        assert!(!held(&s, &a));
    }
}
