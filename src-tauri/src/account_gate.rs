//! Keeps an account's sign-in and its work apart. While a sign-in is open, new work on that account
//! waits and goes on afterwards; while something uses the account, a sign-in can't start.
//!
//! Workers are the exception: being registered in `st.workers` is what marks them as using an account.
//! A sign-in closes the gate first and looks for them second, and a worker registers first and looks at
//! the gate second, so one of the two always sees the other.

use crate::backends::Account;
use crate::store::Thread;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(crate) const REASON: &str = "account_sign_in";
const POLL: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    /// The account being signed in to. The time is when the gate opens by itself.
    closed: Option<(String, Option<Instant>)>,
    uses: HashMap<String, usize>,
}

impl State {
    fn is_closed(&self, account: &str) -> bool {
        self.closed.as_ref().is_some_and(|(id, until)| id == account && until.is_none_or(|t| Instant::now() < t))
    }
}

#[derive(Default, Clone)]
pub struct Gate(Arc<Mutex<State>>);

/// The account is in use while this lives.
pub(crate) struct Use(Gate, String);

/// Nothing new uses the account while this lives, or until `open_after` has passed.
pub(crate) struct Closed(Gate);

impl Gate {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn is_closed(&self, account: &str) -> bool {
        self.state().is_closed(account)
    }

    /// None while a sign-in to this account is open.
    pub(crate) fn try_enter(&self, account: &str) -> Option<Use> {
        let mut s = self.state();
        if s.is_closed(account) {
            return None;
        }
        *s.uses.entry(account.to_string()).or_default() += 1;
        Some(Use(self.clone(), account.to_string()))
    }

    /// Waits for a sign-in to this account to end.
    pub(crate) async fn enter(&self, account: &str) -> Use {
        loop {
            if let Some(u) = self.try_enter(account) {
                return u;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// None while something uses the account. There is one sign-in at a time, so the caller must have
    /// dropped the last one's.
    pub(crate) fn close(&self, account: &str) -> Option<Closed> {
        let mut s = self.state();
        if s.closed.is_some() || s.uses.contains_key(account) {
            return None;
        }
        s.closed = Some((account.to_string(), None));
        Some(Closed(self.clone()))
    }
}

impl Closed {
    /// For a step that only the user can end, and may forget.
    pub(crate) fn open_after(&self, wait: Duration) {
        if let Some((_, until)) = &mut self.0.state().closed {
            *until = Some(Instant::now() + wait);
        }
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        self.0.state().closed = None;
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut s = self.0.state();
        if let Some(n) = s.uses.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                s.uses.remove(&self.1);
            }
        }
    }
}

/// The planner's answer for new work on an account that is being signed in to.
pub(crate) fn plan(t: &Thread) -> Value {
    json!({"ready": [], "assignments": {}, "reviews": [], "briefs": {}, "reason": REASON,
        "blocked": [{"id": t.id, "reason": REASON, "action": "The user is signing in to this account in Settings. This starts by itself when they finish or cancel."}]})
}

pub(crate) fn held(account: &Account) -> anyhow::Error {
    crate::orchestration::dispatch::Held(json!([{"reason": REASON, "account": account.name}]).to_string()).into()
}

/// Whether `e` only says that the account is being signed in to.
pub(crate) fn caused(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<crate::orchestration::dispatch::Held>())
        .any(|h| h.0 == REASON || serde_json::from_str::<Value>(&h.0).is_ok_and(|v| v.as_array().is_some_and(|a| a.iter().any(|b| b["reason"] == REASON))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_sign_in_and_other_use_exclude_each_other() {
        let g = Gate::default();
        let used = g.try_enter("a").unwrap();
        assert!(g.close("a").is_none());
        drop(used);
        let closed = g.close("a").unwrap();
        assert!(g.is_closed("a") && !g.is_closed("b"));
        assert!(g.try_enter("a").is_none());
        assert!(g.try_enter("b").is_some());
        let g2 = g.clone();
        let waiting = tokio::spawn(async move { drop(g2.enter("a").await) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        drop(closed);
        tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap();
        let closed = g.close("a").unwrap();
        closed.open_after(Duration::ZERO);
        assert!(!g.is_closed("a"), "opens by itself");
    }
}
