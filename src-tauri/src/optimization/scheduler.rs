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
    /// Owner confirms authorization, dependencies, placement and all holds cleared.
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

/// Feed one normalized utilization percentage per scope on each fresh sample.
/// Retain this state across snapshots. Missing/invalid samples never clear a pause.
/// Recovery only removes a veto, never increases an owner limit.
#[derive(Clone, Debug, Default)]
pub struct Pressure<'a> {
    paused: Set<Scope<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope<'a> {
    Builds,
    DeviceBuilds(&'a str),
    Provider(&'a str),
}

impl<'a> Pressure<'a> {
    /// Pause at 85% or higher, resume at 65% or lower.
    pub fn observe(&mut self, scope: Scope<'a>, percent: u8) {
        match percent {
            85..=100 => {
                self.paused.insert(scope);
            }
            0..=65 => {
                self.paused.remove(&scope);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot<'a> {
    pub now_ms: u64,
    pub enabled: bool,
    pub coalesce: bool,
    /// False while recovering or if the lease inventory is incomplete.
    pub reconciled: bool,
    /// Global owner ceiling across all projects, devices and providers.
    pub max_workers: usize,
    /// Additional shared compile-slot ceiling before leases, if configured.
    /// Charge every costly build at least one compile slot. Reasoning uses zero
    /// and still pays for its actual resources, worker and provider permit.
    pub max_compile_slots: Option<u64>,
    pub pressure: Pressure<'a>,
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
    GlobalCompile,
    BuildPressure,
    DeviceBuildPressure,
    ProviderPressure,
    AgingReservation,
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
    pub project: &'a str,
    pub request: Request<'a>,
    pub id: &'a str,
    pub wait_ms: u64,
    pub action: Action<'a>,
}

#[derive(Debug, Default)]
pub struct Report<'a> {
    /// Counts of Admit and Defer respectively. WaitFor and Skip are separate.
    pub ready: usize,
    pub queued: usize,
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
    compile: Option<u64>,
    pressure: Pressure<'a>,
    /// Physical headroom before temporary aging reservations.
    physical: Map<&'a str, Resources>,
    free: Map<&'a str, Resources>,
    providers: Map<&'a str, Option<usize>>,
    locks: Set<&'a str>,
}

impl<'a> Budget<'a> {
    fn check(&self, r: Request<'a>) -> Result<(), Block> {
        self.physical
            .get(r.device)
            .ok_or(Block::Device)?
            .check(r.needs)?;
        self.check_shared(r)?;
        self.free[r.device]
            .check(r.needs)
            .map_err(|_| Block::AgingReservation)
    }

    fn check_shared(&self, r: Request<'a>) -> Result<(), Block> {
        let paused = &self.pressure.paused;
        if r.needs.compile_slots > 0 {
            if self.compile.is_some_and(|n| n < r.needs.compile_slots) {
                return Err(Block::GlobalCompile);
            }
            if paused.contains(&Scope::Builds) {
                return Err(Block::BuildPressure);
            }
            if paused.contains(&Scope::DeviceBuilds(r.device)) {
                return Err(Block::DeviceBuildPressure);
            }
        }
        if let Some(p) = r.provider {
            match self.providers.get(p) {
                Some(Some(0)) => return Err(Block::Provider),
                Some(Some(_)) if paused.contains(&Scope::Provider(p)) => {
                    return Err(Block::ProviderPressure)
                }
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
        if let Some(n) = &mut self.compile {
            *n = n.saturating_sub(r.needs.compile_slots);
        }
        if let Some(free) = self.physical.get_mut(r.device) {
            free.charge(r.needs);
        }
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
        compile: s.max_compile_slots,
        pressure: s.pressure.clone(),
        physical: Map::new(),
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
    budget.physical = ceiling.clone();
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
        if j.state == State::Eligible {
            if let Some(k) = output(j) {
                *outputs.entry(k).or_insert(0usize) += 1;
            }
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
            project: j.project,
            request: j.request,
            id: j.id,
            wait_ms: s.now_ms.saturating_sub(j.ready_ms),
            action: skip,
        });
    }
    report.decisions.sort_by_key(|d| (d.id, d.wait_ms));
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
            if s.now_ms - j.ready_ms < AGING_MS {
                *n += 1;
            }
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
                && budget.check_shared(r).is_ok()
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
            project: j.project,
            request: j.request,
            id: j.id,
            wait_ms,
            action,
        });
    }
    for d in &report.decisions {
        match d.action {
            Action::Admit => report.ready += 1,
            Action::Defer(reason) => {
                report.queued += 1;
                *report.bottlenecks.entry(reason).or_default() += 1;
            }
            Action::WaitFor(_) | Action::Skip(_) => {}
        }
    }
    report.elapsed_us = start.elapsed().as_micros();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> Snapshot<'static> {
        let capacity = Resources {
            cpu_millis: 2000,
            memory_mib: 8,
            disk_mib: 10,
            io_slots: 2,
            gpu_slots: 1,
            network_slots: 1,
            compile_slots: 1,
        };
        Snapshot {
            enabled: true,
            coalesce: true,
            reconciled: true,
            max_workers: 2,
            devices: Map::from([(
                "",
                Device {
                    available: true,
                    capacity,
                    reserved: Resources::default(),
                },
            )]),
            providers: Map::from([("p", Some(1))]),
            ..Default::default()
        }
    }
    fn job(id: &str) -> Job<'_> {
        Job {
            id,
            project: "a",
            domain: "d",
            state: State::Eligible,
            ready_ms: 0,
            critical_path_ms: 1,
            request: Request {
                device: "",
                needs: Resources {
                    cpu_millis: 1000,
                    ..Default::default()
                },
                provider: None,
                exclusive: None,
            },
            verification: None,
        }
    }
    fn verify(id: &str) -> Job<'_> {
        Job {
            verification: Some(Verification {
                digest: Some([1; 32]),
                trusted: true,
                independent: true,
                share_authorized: true,
                isolated_output: Some(id),
            }),
            ..job(id)
        }
    }
    fn action<'a>(s: &Snapshot<'a>, j: Job<'a>) -> Action<'a> {
        allocate(s, &[j]).decisions[0].action
    }

    #[test]
    fn gates_recovery_and_no_implicit_retries() {
        let mut s = machine();
        let mut j = job("x");
        for state in [
            State::Held,
            State::Unauthorized,
            State::Superseded,
            State::Interrupted,
            State::Cancelled,
        ] {
            j.state = state;
            assert_eq!(action(&s, j), Action::Skip(state));
        }
        j.state = State::Eligible;
        s.enabled = false;
        assert_eq!(action(&s, j), Action::Defer(Block::Disabled));
        s.enabled = true;
        s.reconciled = false;
        assert_eq!(action(&s, j), Action::Defer(Block::Recovery));
        s.reconciled = true;
        s.max_workers = 1;
        s.leases.push(Lease {
            id: "x",
            request: j.request,
            expires_ms: 0,
            interrupted: false,
        });
        assert_eq!(action(&s, j), Action::Defer(Block::Outstanding));
        for (expires_ms, interrupted) in [(0, false), (1, true)] {
            s.leases[0].expires_ms = expires_ms;
            s.leases[0].interrupted = interrupted;
            let r = allocate(&s, &[job("y")]);
            assert!(r.reconcile.contains("x"));
            assert_eq!(r.bottlenecks[&Block::Workers], 1);
        }
        s.leases.clear();
        assert_eq!(action(&s, job("y")), Action::Admit);
        s.devices.get_mut("").unwrap().available = false;
        assert_eq!(action(&s, j), Action::Defer(Block::Device));
    }

    #[test]
    fn reservations_and_each_resource_bind() {
        let mut s = machine();
        let d = s.devices.get_mut("").unwrap();
        d.reserved = d.capacity;
        d.reserved.disk_mib = u64::MAX;
        let mut j = job("j");
        macro_rules! check {
            ($field:ident,$reason:ident) => {{
                j.request.needs = Resources {
                    $field: 1,
                    ..Default::default()
                };
                assert_eq!(action(&s, j), Action::Defer(Block::$reason));
            }};
        }
        check!(cpu_millis, Cpu);
        check!(memory_mib, Memory);
        check!(disk_mib, Disk);
        check!(io_slots, Io);
        check!(gpu_slots, Gpu);
        check!(network_slots, Network);
        check!(compile_slots, Compile);
    }

    #[test]
    fn shared_limits_span_devices_and_projects() {
        let mut s = machine();
        s.devices.insert("remote", s.devices[""]);
        let mut a = job("1");
        let mut b = job("2");
        b.project = "b";
        b.request.device = "remote";
        b.request.provider = Some("unknown");
        assert_eq!(action(&s, b), Action::Defer(Block::UnknownProvider));
        b.request.provider = Some("p");
        a.request.provider = Some("p");
        assert_eq!(
            allocate(&s, &[b, a]).decisions[1].action,
            Action::Defer(Block::Provider)
        );
        b.request.provider = None;
        a.request.exclusive = Some("target");
        b.request.exclusive = Some("target");
        assert_eq!(
            allocate(&s, &[b, a]).decisions[1].action,
            Action::Defer(Block::Exclusive)
        );
    }

    #[test]
    fn joins_require_complete_matching_attestations() {
        let mut s = machine();
        let a = verify("1");
        let b = verify("2");
        assert_eq!(
            allocate(&s, &[b, a]).decisions[1].action,
            Action::WaitFor("1")
        );
        s.coalesce = false;
        assert_eq!(allocate(&s, &[a, b]).decisions[1].action, Action::Admit);
        s.coalesce = true;
        for i in 0..10 {
            let mut other = b;
            let v = other.verification.as_mut().unwrap();
            match i {
                0 => other.project = "b",
                1 => other.domain = "private",
                2 => v.trusted = false,
                3 => v.independent = false,
                4 => v.share_authorized = false,
                5 => v.digest = None,
                6 => v.digest = Some([2; 32]),
                7 => v.isolated_output = None,
                8 => other.request.provider = Some("p"),
                _ => other.verification = None,
            }
            assert_eq!(allocate(&s, &[a, other]).decisions[1].action, Action::Admit);
        }
        let mut collision = b;
        collision.verification.as_mut().unwrap().isolated_output = Some("1");
        assert_eq!(
            allocate(&s, &[a, collision]).bottlenecks[&Block::Invalid],
            2
        );
        collision.state = State::Cancelled;
        assert_eq!(
            allocate(&s, &[a, collision]).decisions[1].action,
            Action::Admit
        );
        assert_eq!(allocate(&s, &[a, a]).bottlenecks[&Block::Invalid], 2);
        for (id, state) in [("1", State::Superseded), ("2", State::Cancelled)] {
            let pending = if id == "1" { b } else { a };
            let r = allocate(
                &s,
                &[
                    Job {
                        state,
                        ..verify(id)
                    },
                    pending,
                ],
            );
            assert_eq!(
                r.decisions[1],
                Decision {
                    id: pending.id,
                    project: pending.project,
                    request: pending.request,
                    wait_ms: 0,
                    action: Action::Admit
                }
            );
        }
    }

    #[test]
    fn stable_rounds_criticality_and_age() {
        let mut s = machine();
        s.now_ms = AGING_MS;
        let mut a = job("1");
        a.ready_ms = 1;
        a.critical_path_ms = 10;
        let mut b = Job {
            id: "2",
            critical_path_ms: 20,
            ..a
        };
        let c = Job {
            project: "b",
            ready_ms: 1,
            ..job("3")
        };
        let r = allocate(&s, &[a, b, c]);
        assert_eq!(r.decisions, allocate(&s, &[c, b, a]).decisions);
        assert_eq!(
            r.decisions.iter().map(|d| d.id).collect::<Vec<_>>(),
            ["2", "3", "1"]
        );
        b.ready_ms = 0;
        a.critical_path_ms = u64::MAX;
        assert_eq!(allocate(&s, &[a, b]).decisions[0].id, "2");
    }

    #[test]
    fn impossible_or_unknown_work_does_not_drain_capacity() {
        let mut s = machine();
        s.now_ms = AGING_MS;
        let mut a = job("a");
        a.request.needs.cpu_millis = u64::MAX;
        let b = Job {
            ready_ms: s.now_ms,
            ..job("b")
        };
        assert_eq!(allocate(&s, &[a, b]).decisions[1].action, Action::Admit);
        a.request.needs.cpu_millis = 2000;
        a.request.provider = Some("p");
        s.providers.insert("p", None);
        s.leases.push(Lease {
            id: "running",
            request: job("running").request,
            expires_ms: s.now_ms + 1,
            interrupted: false,
        });
        assert_eq!(allocate(&s, &[a, b]).decisions[1].action, Action::Admit);
        s.max_workers = 0;
        assert_eq!(action(&s, b), Action::Defer(Block::Workers));
    }

    // A staggered two-slot stream leaves only one CPU free per tick. Compare
    // work-conserving FIFO with identical gates, leases and arrival times.
    #[test]
    fn mixed_project_replay() {
        for fair in [false, true] {
            let start = Instant::now();
            let names: Vec<_> = (0..16).map(|i| format!("small-{i:02}")).collect();
            let mut s = machine();
            let mut wide = job("wide");
            wide.project = "build";
            wide.request.needs.cpu_millis = 2000;
            let mut pending = vec![wide];
            s.leases.push(Lease {
                id: "prior",
                request: job("prior").request,
                expires_ms: 10000,
                interrupted: false,
            });
            let mut wide_wait = None;
            let mut contention = 0;
            let mut max_wait = 0;
            let mut admitted = 0;
            let mut over_threshold = 0;
            for tick in 0..24 {
                s.now_ms = tick * 10000;
                // Simulated completion is confirmed at each scheduled end.
                s.leases.retain(|l| l.expires_ms > s.now_ms);
                if let Some(name) = names.get(tick as usize) {
                    pending.push(Job {
                        ready_ms: s.now_ms,
                        project: if tick % 2 == 0 { "docs" } else { "check" },
                        ..job(name)
                    });
                }
                let r = plan(&s, &pending, fair);
                contention += r.bottlenecks.values().sum::<usize>();
                for d in r.decisions {
                    if d.action == Action::Admit {
                        let j = pending.remove(pending.iter().position(|j| j.id == d.id).unwrap());
                        if j.id == "wide" {
                            wide_wait = Some(d.wait_ms)
                        }
                        max_wait = max_wait.max(d.wait_ms);
                        if d.wait_ms >= AGING_MS {
                            over_threshold += 1
                        }
                        admitted += 1;
                        s.leases.push(Lease {
                            id: j.id,
                            request: j.request,
                            expires_ms: s.now_ms + 20000,
                            interrupted: false,
                        });
                    }
                }
                assert!(
                    s.leases
                        .iter()
                        .map(|l| l.request.needs.cpu_millis)
                        .sum::<u64>()
                        <= 2000
                );
            }
            println!("fair={fair} admitted={admitted} deferrals={contention} waits_ge_30s={over_threshold} max_ms={max_wait} wide_ms={wide_wait:?} elapsed={:?}",start.elapsed());
            assert_eq!(admitted, 17);
            assert_eq!(wide_wait, Some(if fair { 40000 } else { 170000 }));
        }
    }

    fn build(id: &'static str, project: &'static str, device: &'static str) -> Job<'static> {
        let mut j = job(id);
        j.project = project;
        j.request.device = device;
        j.request.needs.compile_slots = 1;
        j
    }

    #[test]
    fn independent_devices_and_providers_still_share_owner_ceilings() {
        let mut s = machine();
        s.devices.insert("remote", s.devices[""]);
        s.providers.insert("q", Some(1));
        let mut a = build("a", "one", "");
        let mut b = build("b", "two", "remote");
        a.request.provider = Some("p");
        b.request.provider = Some("q");
        let jobs = [a, b];
        let r = allocate(&s, &jobs);
        assert_eq!((r.ready, r.queued), (2, 0));
        s.max_workers = 1;
        assert_eq!(
            allocate(&s, &jobs).decisions[1].action,
            Action::Defer(Block::Workers)
        );
        s.max_workers = 2;
        s.max_compile_slots = Some(1);
        let r = allocate(&s, &jobs);
        assert_eq!((r.ready, r.queued), (1, 1));
        assert_eq!(r.decisions[1].project, "two");
        assert_eq!(r.decisions[1].request, b.request);
        assert_eq!(r.decisions[1].action, Action::Defer(Block::GlobalCompile));
        s.leases.push(Lease {
            id: a.id,
            request: a.request,
            expires_ms: 1,
            interrupted: false,
        });
        assert_eq!(action(&s, b), Action::Defer(Block::GlobalCompile));
        s.max_compile_slots = None;
        assert_eq!(action(&s, b), Action::Admit);
        b.request.device = "";
        assert_eq!(action(&s, b), Action::Defer(Block::Compile));
        b.request.device = "remote";
        b.request.provider = Some("p");
        assert_eq!(action(&s, b), Action::Defer(Block::Provider));
    }

    #[test]
    fn pressure_is_scoped_and_hysteretic_and_never_lifts_a_cap() {
        let mut s = machine();
        s.devices.insert("remote", s.devices[""]);
        let local = build("a", "one", "");
        let remote = build("b", "two", "remote");
        let mut reasoning = job("c");
        reasoning.request.provider = Some("p");
        let scope = Scope::DeviceBuilds("");
        for (sample, paused) in [
            (84, false),
            (85, true),
            (80, true),
            (66, true),
            (255, true),
            (65, false),
            (75, false),
        ] {
            s.pressure.observe(scope, sample);
            assert_eq!(
                action(&s, local),
                if paused {
                    Action::Defer(Block::DeviceBuildPressure)
                } else {
                    Action::Admit
                }
            );
        }
        s.pressure.observe(scope, 90);
        let r = allocate(&s, &[local, remote, reasoning]);
        assert_eq!((r.ready, r.queued), (2, 1));
        assert_eq!(r.bottlenecks[&Block::DeviceBuildPressure], 1);
        s.pressure.observe(Scope::Builds, 100);
        assert_eq!(action(&s, remote), Action::Defer(Block::BuildPressure));
        assert_eq!(action(&s, reasoning), Action::Admit);
        s.pressure.observe(Scope::Provider("p"), 95);
        assert_eq!(
            action(&s, reasoning),
            Action::Defer(Block::ProviderPressure)
        );
        s.max_compile_slots = Some(0);
        s.providers.insert("p", Some(0));
        s.pressure.observe(Scope::Builds, 10);
        s.pressure.observe(Scope::Provider("p"), 10);
        assert_eq!(action(&s, remote), Action::Defer(Block::GlobalCompile));
        assert_eq!(action(&s, reasoning), Action::Defer(Block::Provider));
    }

    #[test]
    fn blocked_old_build_does_not_reserve_reasoning_capacity() {
        let mut s = machine();
        s.now_ms = AGING_MS;
        s.leases.push(Lease {
            id: "existing",
            request: job("existing").request,
            expires_ms: AGING_MS + 1,
            interrupted: false,
        });
        let mut wide = build("old", "build", "");
        wide.request.needs.cpu_millis = 2000;
        let fresh = Job {
            ready_ms: s.now_ms,
            ..job("reason")
        };
        let jobs = [wide, fresh];
        assert_eq!(
            allocate(&s, &jobs).decisions[1].action,
            Action::Defer(Block::AgingReservation)
        );
        s.pressure.observe(Scope::Builds, 90);
        let r = allocate(&s, &jobs);
        assert_eq!(r.decisions[1].action, Action::Admit);
        assert_eq!((r.ready, r.queued), (1, 1));
        let r = allocate(
            &machine(),
            &[
                verify("a"),
                verify("b"),
                Job {
                    state: State::Held,
                    ..job("held")
                },
            ],
        );
        assert_eq!((r.ready, r.queued), (1, 0));
    }

    // Test-only comparison. Keep the public allocator and its frozen FIFO control
    // intact. One protection at a time, chosen by arrival then ID across projects.
    // After AGING_MS, younger jobs must fit both now and alongside the protected
    // job once pre-existing leases drain. No timing predictions or early release.
    // This bounds bypass, not wall time: a stuck lease still requires reconciliation.
    #[derive(Default)]
    struct Guard<'a> {
        id: Option<&'a str>,
        draining: Set<&'a str>,
    }

    impl<'a> Guard<'a> {
        fn decide(&mut self, s: &Snapshot<'a>, pending: &[Job<'a>]) -> Vec<Decision<'a>> {
            // Synthetic jobs use independent outputs and unique attempt IDs.
            assert!(pending.iter().all(|j| j.verification.is_none()));
            let fifo = plan(s, pending, false);
            let mut future = s.clone();
            future.leases.clear();
            let oldest = fifo.decisions.iter().find(|d| {
                if d.wait_ms < AGING_MS || !matches!(d.action, Action::Defer(_)) {
                    return false;
                }
                let j = pending.iter().find(|j| j.id == d.id).unwrap();
                !s.leases.iter().any(|l| l.id == d.id) && plan(&future, &[*j], false).ready == 1
            });
            let Some(head) = oldest.cloned() else {
                *self = Self::default();
                return fifo.decisions;
            };
            if self.id != Some(head.id) {
                self.id = Some(head.id);
                self.draining = s.leases.iter().map(|l| l.id).collect();
            }
            let claim = |d: &Decision<'a>| Lease {
                id: d.id,
                request: d.request,
                expires_ms: u64::MAX,
                interrupted: false,
            };
            future.leases.push(claim(&head));
            future.leases.extend(
                s.leases
                    .iter()
                    .filter(|l| !self.draining.contains(l.id))
                    .copied(),
            );
            let mut now = s.clone();
            let mut after_head = false;
            let mut result = Vec::new();
            for d in fifo.decisions {
                if d.id == head.id {
                    after_head = true;
                    result.push(d);
                    continue;
                }
                if !after_head {
                    if d.action == Action::Admit {
                        now.leases.push(claim(&d));
                    }
                    result.push(d);
                    continue;
                }
                // Recheck actual constraints after every veto so smaller compatible
                // jobs can fill the gap. The future snapshot can only veto admissions.
                let j = pending.iter().find(|j| j.id == d.id).unwrap();
                let mut next = plan(&now, &[*j], false).decisions.remove(0);
                if next.action == Action::Admit {
                    if plan(&future, &[*j], false).ready == 1 {
                        now.leases.push(claim(&next));
                        future.leases.push(claim(&next));
                    } else {
                        next.action = Action::Defer(Block::AgingReservation);
                    }
                }
                result.push(next);
            }
            result
        }
    }

    #[test]
    fn guard_tracks_backfill_across_ticks_and_honors_gates() {
        let mut s = machine();
        s.now_ms = AGING_MS;
        s.max_workers = 4;
        let mut large = build("old", "one", "");
        large.request.needs.cpu_millis = 1500;
        let mut small = Job {
            ready_ms: s.now_ms,
            project: "two",
            ..job("small")
        };
        small.request.needs.cpu_millis = 500;
        let held = Job {
            state: State::Held,
            ..job("held")
        };
        s.leases.push(Lease {
            id: "prior",
            request: job("prior").request,
            expires_ms: 0,
            interrupted: true,
        });
        let mut guard = Guard::default();
        let actions = guard.decide(&s, &[large, held, small]);
        assert_eq!(actions[0].action, Action::Skip(State::Held));
        assert_eq!(actions[1].action, Action::Defer(Block::Cpu));
        assert_eq!(actions[2].action, Action::Admit);
        s.leases.push(Lease {
            id: small.id,
            request: small.request,
            expires_ms: u64::MAX,
            interrupted: false,
        });
        small.id = "later";
        s.now_ms += 1;
        assert_eq!(
            guard.decide(&s, &[large, small])[1].action,
            Action::Defer(Block::AgingReservation)
        );
        s.leases.remove(0);
        assert_eq!(guard.decide(&s, &[large, small])[0].action, Action::Admit);
        s.max_workers = 1;
        assert!(guard
            .decide(&s, &[large, small])
            .iter()
            .all(|d| d.action != Action::Admit));
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Policy {
        Fifo,
        Frozen,
        Guarded,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Trace {
        Original,
        Waves(u64),
        Uneven,
    }

    // A separate holdout with staggered arrivals, asymmetric project volumes
    // and variable service times. Tuples are (offset s, project, build, service s).
    const UNEVEN: [(u64, &str, bool, u64); 7] = [
        (0, "Council", true, 25),
        (0, "Hearthwood", false, 10),
        (5, "Council", false, 20),
        (15, "Council", false, 10),
        (35, "Hearthwood", true, 35),
        (40, "Council", true, 15),
        (55, "Hearthwood", false, 15),
    ];

    fn replay(trace: Trace, policy: Policy) {
        let orig = trace == Trace::Original;
        let n = match trace {
            Trace::Original => 17,
            Trace::Waves(_) => 80,
            Trace::Uneven => UNEVEN.len() * 12,
        };
        // Alternate the leading project for simultaneous arrivals.
        let names: Vec<_> = (0..n)
            .map(|i| match trace {
                Trace::Original if i == 16 => "wide".to_string(),
                Trace::Waves(_) => format!(
                    "{:03}-{}",
                    i / 4,
                    (i % 4) ^ if i / 4 % 2 == 1 { 2 } else { 0 }
                ),
                _ => format!("job-{i:03}"),
            })
            .collect();
        let mut arrivals = Vec::new();
        let mut durations = Map::new();
        for (i, id) in names.iter().enumerate() {
            let (ready, project, is_build, seconds) = match trace {
                Trace::Original if i == 16 => (0, "build", false, 20),
                Trace::Original => (
                    i as u64 * 10,
                    if i % 2 == 0 { "docs" } else { "check" },
                    false,
                    20,
                ),
                Trace::Waves(period) => (
                    i as u64 / 4 * period,
                    if i % 4 < 2 { "Council" } else { "Hearthwood" },
                    i % 2 == 0,
                    [20, 10, 30, 15][i % 4],
                ),
                Trace::Uneven => {
                    let (offset, p, b, t) = UNEVEN[i % UNEVEN.len()];
                    let cycle = i / UNEVEN.len();
                    let start = (cycle / 3) * 210 + [0, 60, 145][cycle % 3];
                    (start as u64 + offset, p, b, t)
                }
            };
            let mut j = job(id);
            j.project = project;
            j.ready_ms = ready * 1000;
            if orig {
                if i == 16 {
                    j.request.needs.cpu_millis = 2000;
                }
            } else {
                j.critical_path_ms = seconds * 1000;
                if is_build {
                    j.request.needs.cpu_millis = if project == "Council" { 3000 } else { 3500 };
                    j.request.needs.compile_slots = 1;
                } else {
                    j.request.needs.cpu_millis = 500;
                    j.request.provider = Some(if project == "Council" { "p" } else { "q" });
                }
            }
            arrivals.push(j);
            durations.insert(id.as_str(), seconds * 1000);
        }
        let mut s = machine();
        if orig {
            s.leases.push(Lease {
                id: "prior",
                request: job("prior").request,
                expires_ms: 10000,
                interrupted: false,
            });
        } else {
            s.devices.get_mut("").unwrap().capacity.cpu_millis = 4000;
            s.max_workers = 3;
            s.providers.insert("q", Some(1));
        }
        let mut guard = Guard::default();
        let mut pending = vec![];
        let mut waits: Map<&str, Vec<u64>> = Map::new();
        let mut reasons = Map::new();
        let mut seen = Set::new();
        let mut finish = 0;
        for t in (0..3000).step_by(if orig { 10 } else { 5 }) {
            s.now_ms = t * 1000;
            s.leases.retain(|l| l.expires_ms > s.now_ms);
            pending.extend(arrivals.iter().filter(|j| j.ready_ms == s.now_ms).copied());
            if pending.is_empty() {
                continue;
            }
            let decisions = match policy {
                Policy::Fifo => plan(&s, &pending, false).decisions,
                Policy::Frozen => allocate(&s, &pending).decisions,
                Policy::Guarded => guard.decide(&s, &pending),
            };
            assert_eq!(decisions.len(), pending.len());
            for d in decisions {
                match d.action {
                    Action::Admit => {
                        let j = pending.remove(pending.iter().position(|j| j.id == d.id).unwrap());
                        assert!(seen.insert(j.id));
                        assert_eq!(d.wait_ms, s.now_ms - j.ready_ms);
                        for group in [
                            "all",
                            j.project,
                            if orig {
                                "untyped"
                            } else if j.request.needs.compile_slots > 0 {
                                "builds"
                            } else {
                                "reasoning"
                            },
                        ] {
                            waits.entry(group).or_default().push(d.wait_ms / 1000);
                        }
                        let end = s.now_ms + durations[j.id];
                        finish = finish.max(end / 1000);
                        s.leases.push(Lease {
                            id: j.id,
                            request: j.request,
                            expires_ms: end,
                            interrupted: false,
                        });
                    }
                    Action::Defer(reason) => *reasons.entry(reason).or_insert(0usize) += 1,
                    _ => unreachable!(),
                }
            }
            assert!(s.leases.len() <= s.max_workers);
            assert!(
                s.leases
                    .iter()
                    .map(|l| l.request.needs.cpu_millis)
                    .sum::<u64>()
                    <= s.devices[""].capacity.cpu_millis
            );
            assert!(
                s.leases
                    .iter()
                    .map(|l| l.request.needs.compile_slots)
                    .sum::<u64>()
                    <= 1
            );
            for p in ["p", "q"] {
                assert!(
                    s.leases
                        .iter()
                        .filter(|l| l.request.provider == Some(p))
                        .count()
                        <= 1
                );
            }
        }
        assert_eq!(seen.len(), n);
        let events = reasons.values().sum::<usize>();
        println!(
            "{trace:?} {policy:?} end={finish} rate={:.2} defer={events}/{} {reasons:?}",
            n as f64 * 3600. / finish as f64,
            events + n
        );
        // Pin the observed regression for this experiment, including the holdout.
        // Both alternatives still delay reasoning with no throughput gain.
        if matches!(trace, Trace::Waves(40) | Trace::Uneven) {
            let long = waits["reasoning"].iter().filter(|&&w| w >= 30).count();
            let uneven = trace == Trace::Uneven;
            let expected = match policy {
                Policy::Fifo => 0,
                Policy::Frozen => {
                    if uneven {
                        21
                    } else {
                        29
                    }
                }
                Policy::Guarded => {
                    if uneven {
                        7
                    } else {
                        5
                    }
                }
            };
            assert_eq!(long, expected);
            assert_eq!(finish, if uneven { 910 } else { 1000 });
        }
        if orig && policy == Policy::Guarded {
            assert_eq!(waits["build"], [40]);
        }
        for (k, mut v) in waits {
            v.sort_unstable();
            let n = v.len();
            println!(
                "{k} n={n} med={} p95={} max={} >=30={}",
                (v[(n - 1) / 2] + v[n / 2]) as f64 / 2.,
                v[(95 * n).div_ceil(100) - 1],
                v[n - 1],
                v.iter().filter(|&&w| w >= 30).count()
            );
        }
    }

    #[test]
    fn compare_fifo_frozen_and_guarded() {
        for trace in [
            Trace::Original,
            Trace::Waves(60),
            Trace::Waves(50),
            Trace::Waves(40),
            Trace::Uneven,
        ] {
            for policy in [Policy::Fifo, Policy::Frozen, Policy::Guarded] {
                replay(trace, policy);
            }
        }
    }
}
