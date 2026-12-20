//! Pure admission advice for the T191 owner. Supply one coherent snapshot after
//! dependency, authorization and T17 checks. Recheck those gates and atomically
//! acquire all leases before acting. Never merge advice from separate snapshots.
//! IDs are canonical, opaque and globally unique per attempt. Times share one
//! millisecond epoch. A new snapshot replaces all pending decisions and joins.
//! No result cache: only fresh, successful evidence for a still-current key may
//! be copied into each separately authorized isolated output by the owner.

use std::cmp::Reverse;
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Resources {
    pub cpu_millis: u64,
    pub memory_mib: u64,
    pub disk_mib: u64,
    pub io_slots: u64,
    pub gpu_slots: u64,
    pub network_slots: u64,
    pub compile_slots: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Request<'a> {
    /// Fixed authorized placement. Use "" for Council's local device.
    pub device: &'a str,
    pub needs: Resources,
    /// One concurrent permit. None means no provider use.
    pub provider: Option<&'a str>,
    /// Global canonical lock, including shared build directories.
    pub exclusive: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub struct Device {
    pub available: bool,
    pub capacity: Resources,
    /// Deduct before worker leases. Include external CI runner consumption.
    pub reserved: Resources,
}

/// A digest must bind the full source/dirty tree, inputs, command, environment,
/// toolchain, target, policy and output contract. None for any unknown component.
/// Only side-effect-free verification with no dependence on another job qualifies.
#[derive(Clone, Copy, Debug)]
pub struct Verification<'a> {
    pub digest: Option<[u8; 32]>,
    pub trusted: bool,
    pub independent: bool,
    pub share_authorized: bool,
    /// Owner-attested unique sandbox ID, never a path supplied by the job.
    pub isolated_output: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Eligible,
    Held,
    Unauthorized,
    Cancelled,
    /// Explicit owner proof that this pending attempt is obsolete. Never infer from age.
    Superseded,
    /// Requires reconciliation and fresh authorization under a new attempt ID.
    Interrupted,
}

#[derive(Clone, Copy, Debug)]
pub struct Job<'a> {
    pub id: &'a str,
    pub project: &'a str,
    pub domain: &'a str,
    pub state: State,
    pub ready_ms: u64,
    pub critical_path_ms: u64,
    pub request: Request<'a>,
    pub verification: Option<Verification<'a>>,
}

/// Include all outstanding claims on restart, even interrupted or expired ones.
/// Remove only after confirmed release. Reservations may also take worker slots.
#[derive(Clone, Copy, Debug)]
pub struct Lease<'a> {
    pub id: &'a str,
    pub request: Request<'a>,
    pub expires_ms: u64,
    pub interrupted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot<'a> {
    pub now_ms: u64,
    pub enabled: bool,
    pub coalesce: bool,
    /// False while recovering or if the lease inventory is incomplete.
    pub reconciled: bool,
    pub max_workers: usize,
    pub devices: Map<&'a str, Device>,
    /// Total safe concurrency before leases. Missing or None blocks provider use.
    pub providers: Map<&'a str, Option<usize>>,
    pub leases: Vec<Lease<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Block {
    Disabled,
    Recovery,
    Invalid,
    NotReady,
    Outstanding,
    Workers,
    Device,
    UnknownProvider,
    Provider,
    Exclusive,
    Cpu,
    Memory,
    Disk,
    Io,
    Gpu,
    Network,
    Compile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action<'a> {
    Admit,
    /// Wait only for this batch's leader. Cancellation detaches just this waiter.
    WaitFor(&'a str),
    Defer(Block),
    Skip(State),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision<'a> {
    pub id: &'a str,
    pub wait_ms: u64,
    pub action: Action<'a>,
}

#[derive(Debug, Default)]
pub struct Report<'a> {
    pub decisions: Vec<Decision<'a>>,
    /// First limiting resource per deferred job, in stable check order.
    pub bottlenecks: Map<Block, usize>,
    pub reconcile: Set<&'a str>,
    pub elapsed_us: u128,
}

impl Resources {
    fn charge(&mut self, n: Self) {
        self.cpu_millis = self.cpu_millis.saturating_sub(n.cpu_millis);
        self.memory_mib = self.memory_mib.saturating_sub(n.memory_mib);
        self.disk_mib = self.disk_mib.saturating_sub(n.disk_mib);
        self.io_slots = self.io_slots.saturating_sub(n.io_slots);
        self.gpu_slots = self.gpu_slots.saturating_sub(n.gpu_slots);
        self.network_slots = self.network_slots.saturating_sub(n.network_slots);
        self.compile_slots = self.compile_slots.saturating_sub(n.compile_slots);
    }
    fn check(self, n: Self) -> Result<(), Block> {
        for (free, need, reason) in [
            (self.cpu_millis, n.cpu_millis, Block::Cpu),
            (self.memory_mib, n.memory_mib, Block::Memory),
            (self.disk_mib, n.disk_mib, Block::Disk),
            (self.io_slots, n.io_slots, Block::Io),
            (self.gpu_slots, n.gpu_slots, Block::Gpu),
            (self.network_slots, n.network_slots, Block::Network),
            (self.compile_slots, n.compile_slots, Block::Compile),
        ] {
            if free < need {
                return Err(reason);
            }
        }
        Ok(())
    }
}

struct Budget<'a> {
    workers: usize,
    free: Map<&'a str, Resources>,
    providers: Map<&'a str, Option<usize>>,
    locks: Set<&'a str>,
}

impl<'a> Budget<'a> {
    fn check(&self, r: Request<'a>) -> Result<(), Block> {
        let free = self.free.get(r.device).ok_or(Block::Device)?;
        free.check(r.needs)?;
        if let Some(p) = r.provider {
            match self.providers.get(p) {
                Some(Some(0)) => return Err(Block::Provider),
                Some(Some(_)) => (),
                _ => return Err(Block::UnknownProvider),
            }
        }
        if r.exclusive.is_some_and(|k| self.locks.contains(k)) {
            return Err(Block::Exclusive);
        }
        if self.workers == 0 {
            return Err(Block::Workers);
        }
        Ok(())
    }
    fn charge(&mut self, r: Request<'a>) {
        self.workers = self.workers.saturating_sub(1);
        if let Some(free) = self.free.get_mut(r.device) {
            free.charge(r.needs)
        }
        if let Some(p) = r.provider {
            if let Some(Some(n)) = self.providers.get_mut(p) {
                *n = n.saturating_sub(1)
            }
        }
        if let Some(k) = r.exclusive {
            self.locks.insert(k);
        }
    }
}

fn output<'a>(j: &Job<'a>) -> Option<&'a str> {
    j.verification?
        .isolated_output
        .filter(|s| !s.trim().is_empty())
}

fn share_key<'a>(j: &Job<'a>) -> Option<(&'a str, &'a str, Request<'a>, [u8; 32])> {
    let v = j.verification?;
    output(j)?;
    let digest = v.digest?;
    (v.trusted && v.independent && v.share_authorized && digest != [0; 32])
        .then_some((j.project, j.domain, j.request, digest))
}

/// After this wait, oldest ready attempt wins over criticality and project rounds.
pub const AGING_MS: u64 = 30_000;

/// Deterministic except elapsed_us. Disabled means no scheduling or joining.
pub fn allocate<'a>(s: &Snapshot<'a>, jobs: &[Job<'a>]) -> Report<'a> {
    plan(s, jobs, true)
}

fn plan<'a>(s: &Snapshot<'a>, jobs: &[Job<'a>], fair: bool) -> Report<'a> {
    let start = Instant::now();
    let mut report = Report::default();
    let mut budget = Budget {
        workers: s.max_workers,
        providers: s.providers.clone(),
        locks: Set::new(),
        free: s
            .devices
            .iter()
            .filter(|(_, d)| d.available)
            .map(|(&id, d)| {
                let mut free = d.capacity;
                free.charge(d.reserved);
                (id, free)
            })
            .collect(),
    };
    let ceiling = budget.free.clone();
    let mut active = Set::new();
    for lease in &s.leases {
        budget.charge(lease.request);
        active.insert(lease.id);
        if lease.interrupted || lease.expires_ms <= s.now_ms {
            report.reconcile.insert(lease.id);
        }
    }
    let mut ids = Map::new();
    let mut outputs = Map::new();
    for j in jobs {
        *ids.entry(j.id).or_insert(0usize) += 1;
        if let Some(k) = output(j) {
            *outputs.entry(k).or_insert(0usize) += 1;
        }
    }
    let mut queue = Vec::new();
    for j in jobs {
        let r = j.request;
        let skip = if !s.enabled {
            Action::Defer(Block::Disabled)
        } else if j.state != State::Eligible {
            Action::Skip(j.state)
        } else if !s.reconciled {
            Action::Defer(Block::Recovery)
        } else if ids[j.id] != 1
            || [j.id, j.project, j.domain]
                .iter()
                .any(|v| v.trim().is_empty())
            || r.provider
                .into_iter()
                .chain(r.exclusive)
                .any(|v| v.trim().is_empty())
            || output(j).is_some_and(|k| outputs[k] != 1)
        {
            Action::Defer(Block::Invalid)
        } else if active.contains(j.id) {
            Action::Defer(Block::Outstanding)
        } else if j.ready_ms > s.now_ms {
            Action::Defer(Block::NotReady)
        } else {
            queue.push(j);
            continue;
        };
        report.decisions.push(Decision {
            id: j.id,
            wait_ms: s.now_ms.saturating_sub(j.ready_ms),
            action: skip,
        });
    }
    report.decisions.sort_by_key(|d| d.id);
    // Rank within each project first, then interleave equal ranks across projects.
    let priority = |j: &Job<'a>| {
        let aged = s.now_ms - j.ready_ms >= AGING_MS;
        (
            !aged,
            Reverse(if aged || !fair { 0 } else { j.critical_path_ms }),
            j.ready_ms,
            j.id,
        )
    };
    queue.sort_unstable_by_key(|j| priority(j));
    if fair {
        let mut rounds = Map::new();
        let mut rank = Map::new();
        for j in &queue {
            let n = rounds.entry(j.project).or_insert(0usize);
            rank.insert(j.id, *n);
            *n += 1;
        }
        queue.sort_unstable_by_key(|j| {
            let p = priority(j);
            (p.0, if p.0 { rank[j.id] } else { 0 }, p)
        });
    }
    let mut leaders = Map::new();
    for j in queue {
        let wait_ms = s.now_ms - j.ready_ms;
        let key = if s.coalesce { share_key(j) } else { None };
        let action = if let Some(&leader) = key.and_then(|k| leaders.get(&k)) {
            Action::WaitFor(leader)
        } else if let Err(reason) = budget.check(j.request) {
            // Let a feasible aged job drain its device instead of perpetually
            // backfilling with smaller work. Never reserve for unknown provider
            // capacity, an occupied lock, or a job larger than the device.
            let r = j.request;
            if fair
                && wait_ms >= AGING_MS
                && !matches!(
                    reason,
                    Block::Workers | Block::Provider | Block::UnknownProvider | Block::Exclusive
                )
                && r.provider.map_or(
                    true,
                    |p| matches!(budget.providers.get(p),Some(Some(n)) if *n>0),
                )
                && !r.exclusive.is_some_and(|k| budget.locks.contains(k))
                && ceiling
                    .get(r.device)
                    .is_some_and(|c| c.check(r.needs).is_ok())
            {
                if let Some(free) = budget.free.get_mut(r.device) {
                    free.charge(r.needs)
                }
            }
            Action::Defer(reason)
        } else {
            budget.charge(j.request);
            if let Some(k) = key {
                leaders.insert(k, j.id);
            }
            Action::Admit
        };
        report.decisions.push(Decision {
            id: j.id,
            wait_ms,
            action,
        });
    }
    for d in &report.decisions {
        if let Action::Defer(reason) = d.action {
            *report.bottlenecks.entry(reason).or_default() += 1;
        }
    }
    report.elapsed_us = start.elapsed().as_micros();
    report
}
