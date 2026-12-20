//! Admission for verification runs: a heavy lane (compilers, one at a time by
//! default) and a light lane (several at once). When a slot frees, a waiting
//! run on the same source tree as the lane's last run goes first, then one
//! from the same project, so builds of one commit run back to back while the
//! build folder is warm. Otherwise first come, first served.

use super::command::Lane;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Group {
    pub project: String,
    pub tree: String,
}

struct Waiting {
    seq: u64,
    lane: Lane,
    group: Group,
}

#[derive(Default)]
struct State {
    seq: u64,
    running: HashMap<Lane, usize>,
    waiting: Vec<Waiting>,
    last: HashMap<Lane, Group>,
}

pub struct Lanes {
    caps: HashMap<Lane, usize>,
    state: Mutex<State>,
    notify: Notify,
}

pub struct Permit {
    lanes: Arc<Lanes>,
    lane: Lane,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut s = self.lanes.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = s.running.get_mut(&self.lane) {
            *n = n.saturating_sub(1);
        }
        drop(s);
        self.lanes.notify.notify_waiters();
    }
}

/// Removes a waiter whose caller gave up (dropped future) so it can't block the queue.
struct Ticket<'a> {
    lanes: &'a Lanes,
    seq: u64,
    admitted: bool,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if !self.admitted {
            let mut s = self.lanes.state.lock().unwrap_or_else(|p| p.into_inner());
            s.waiting.retain(|w| w.seq != self.seq);
            drop(s);
            self.lanes.notify.notify_waiters();
        }
    }
}

impl Lanes {
    pub fn new(heavy: usize, light: usize) -> Arc<Self> {
        Arc::new(Self {
            caps: HashMap::from([(Lane::Heavy, heavy.max(1)), (Lane::Light, light.max(1))]),
            state: Mutex::new(State::default()),
            notify: Notify::new(),
        })
    }

    pub fn cap(&self, lane: Lane) -> usize {
        self.caps[&lane]
    }

    /// (running, waiting) for a lane.
    pub fn load(&self, lane: Lane) -> (usize, usize) {
        let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        (s.running.get(&lane).copied().unwrap_or(0), s.waiting.iter().filter(|w| w.lane == lane).count())
    }

    /// Which waiter goes next in a lane: same tree as the last run, then same project, then oldest.
    fn next(s: &State, lane: Lane) -> Option<u64> {
        let last = s.last.get(&lane);
        s.waiting
            .iter()
            .filter(|w| w.lane == lane)
            .min_by_key(|w| {
                let rank = match last {
                    Some(l) if *l == w.group => 0,
                    Some(l) if l.project == w.group.project => 1,
                    _ => 2,
                };
                (rank, w.seq)
            })
            .map(|w| w.seq)
    }

    pub async fn acquire(self: &Arc<Self>, lane: Lane, group: Group) -> Permit {
        let seq = {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            s.seq += 1;
            let seq = s.seq;
            s.waiting.push(Waiting { seq, lane, group });
            seq
        };
        let mut ticket = Ticket { lanes: self, seq, admitted: false };
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let running = s.running.get(&lane).copied().unwrap_or(0);
                if running < self.caps[&lane] && Self::next(&s, lane) == Some(seq) {
                    let pos = s.waiting.iter().position(|w| w.seq == seq).expect("waiter present");
                    let w = s.waiting.remove(pos);
                    s.last.insert(lane, w.group);
                    *s.running.entry(lane).or_default() += 1;
                    ticket.admitted = true;
                    drop(s);
                    // Another lane slot may still be free for the next waiter.
                    self.notify.notify_waiters();
                    return Permit { lanes: self.clone(), lane };
                }
            }
            notified.await;
        }
    }
}
