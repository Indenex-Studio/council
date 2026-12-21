# Suppressing overlapping archive preparations

`claims.py` is an opt-in, import-only wrapper for [offline preflight](README.md).
Use it when several trusted processes were given **the same preparation** and
only one needs the verified archive bytes. Each actual preparation starts with
a fresh `Batch`. A later independent request starts cold, including after a
failure. A caller that needs its own bytes must make its own preparation.

## Host handoff

Use Linux, Python 3.11+ and the standard library. The host needs `fork`,
`memfd_create`, POSIX record locks and a common monotonic clock. No host
integration is enabled by this directory.

1. Authenticate the host, project, runner, trust domain, recipe and immutable
   snapshot independently. Follow the [profile rules](README.md#supplying-trusted-inputs)
   and any [scratch requirements](README.md#reuse-across-fresh-workspaces).
   Keep profiles, tool pins, paths and inputs stable, outside worker control
   for the entire group. Reads are separate and do not freeze a mutable tree.
2. Pin the approved `execution_key` from `preflight.environment`. Bind the
   non-secret host identifier independently. Neither a caller-supplied label
   nor an observed digest authenticates a host. Use the same authorization
   for the lifetime of the group and discard it on revocation or handoff.
3. In a single-threaded supervisor, create `with Session() as session:` before
   forking a bounded group of trusted preparation processes. Pass that same
   session by inheritance. Keep its private descriptor away from untrusted
   processes. Never duplicate or close the descriptor during use, or fork
   while a request is active. Join the children before leaving the context.
   The [benchmark](benchmark_claims.py) shows the complete process lifecycle.
4. In each child, use the following call with independently approved values.
   Pass `None` for `scratch_root` in standard workspace mode.

```python
from scripts.verification.environment.claims import Scope, Session

scope = Scope(project=project, trust_domain=trust_domain, runner=runner,
              host=host_id, execution_key=approved_execution_key)
report, inputs = session.prepare(scope, kind, workspace, profile_path,
                                 scratch_root=scratch_root,
                                 lease_ms=10_000, wait_ms=15_000)
```

The claim digest covers all five scope fields in a separate versioned domain.
Each caller checks the profile scope, workspace, manifest, lock, tool files
and execution identity before joining. The existing execution key covers
the dependency identity, platform, policy, flags and exact workspace and
output path. In scratch mode it also binds source and run ID. Different
scratch siblings with distinct run IDs therefore prepare independently even if their
`dependency_key` matches. The owner rechecks through `Batch.prepare` and
compares the resulting execution key before committing. T219 still requires
all 36 archives. No tool, package script or caller command runs.

| `report["status"]` | Meaning |
| --- | --- |
| `prepared` | The owner committed a complete verification. Only this process has the read-only mapping of digests to immutable bytes. |
| `suppressed` | An overlapping preparation completed. This caller has no bytes and cannot infer eligibility for use or execution. |
| `failed` | Owner verification failed. Inspect the fixed `reason` code. |
| `duplicate_failed` | The overlapping owner failed. No partial set is available. |
| `timeout` | The caller exhausted its claim wait. The existing owner keeps its lease. |
| `fenced` | Ownership expired or changed. Discard the entire local preparation. |
| `blocked` | Invalid input, unavailable claim state or exhausted attempt limit. Inspect `reason`. |

All outcomes except `prepared` return an empty mapping. Drop references when
authorization ends. No archive, writable output, test verdict or permission
to launch crosses the process boundary. No `target`, `node_modules`, mutable
cache, index or build tree is created or shared. Any subsequent execution
still needs its own authorization, fresh private writable directories and
independent checks. If the owner dies after committing but before consuming
its bytes, retry with a new request. There is no durable delivery guarantee.

Within a session and host, overlapping distinct scratch claims block on a
shared path or directory identity (`repeated_workspace`) or reuse of a run ID
under the same scratch root (`repeated_run`). This includes completions during
validation. Exact duplicates still join. The host must still reserve fresh
paths and IDs across sessions and after completion or lease expiry.

## Claim lifetime and failure handling

- One anonymous 2,320-byte record area holds at most 16 attempts, including
  failures and replacements. Waiting and suppressed requests consume no slots.
  Only scope and scratch identity digests, deadlines, completion times and state markers are stored.
  The last descriptor close releases it. There is no named store, filesystem
  cleanup or reuse across unrelated processes, restarts, hosts or sessions.
- A nonblocking process record lock serializes only short state transitions.
  A local lock protects threads in the same process. Writers stage fields and
  commit a one-byte state marker last. A process exit releases its kernel
  lock. An unfinished claim leaves an unused slot, and an unfinished result
  leaves a lease that can expire. A paused lock holder can delay other callers
  until their timeout. No caller breaks a held kernel lock.
- A waiter polls at roughly 2 ms intervals for the first matching completion
  after its arrival. At expiry a waiter can mark the old generation expired
  and claim a new slot under the lock. Published slots are never recycled.
  The original process must still own its exact active slot and meet the
  monotonic deadline at publication. A late reader may finish private I/O
  concurrently with a successor. It cannot publish over that successor.
- `wait_ms` and `lease_ms` are integers from 1 through 30,000. Waiting starts
  at request entry, including validation. The fixed lease starts on acquisition.
  There is no heartbeat. Leave enough wait time for takeover. These bounds
  govern admission and publication and cannot interrupt synchronous reads.
  Bound concurrency, memory and total runtime in the host too. The existing
  [per-request limits](README.md#result-and-lifetime) apply to each process.

## Reproduce offline from the repository root

```sh
timeout 20s python3 -EsB -m unittest discover -s scripts/verification/environment -p 'test_*.py' -v
timeout 30s python3 -EsB scripts/verification/environment/benchmark_claims.py
```

The benchmark uses three forked workers, 36 synthetic 128 KiB archives,
tiny stand-in tools and private temporary directories in `/dev/shm`. Both
arms run the same wrapper. Independent workers each have a session. Shared
workers inherit one session. Barriers synchronize start and first claim so
even fast failures overlap. The fixture counts actual `Batch.prepare` calls,
checks reasons and byte counts, and sends only bounded summaries to the parent.

One cloud Linux run measured the following times in milliseconds. Complete
rows are medians of five alternating pairs. Each failure row is one trial.
Wall time spans the first request entry through the last return. CPU sums
worker process time during requests. Both include validation and synchronization
and exclude fixture setup, fork, result checks and teardown.

| Inputs | Sessions | Preparations | Returned bytes | Wall ms | CPU ms |
| --- | --- | ---: | ---: | ---: | ---: |
| Complete | Independent | 3 | 14,155,776 | 51.007 | 119.550 |
| Complete | Shared | 1 | 4,718,592 | 50.597 | 61.502 |
| One corrupt | Independent | 3 | 0 | 43.413 | 97.134 |
| One corrupt | Shared | 1 | 0 | 39.667 | 47.789 |
| One missing | Independent | 3 | 0 | 49.017 | 117.823 |
| One missing | Shared | 1 | 0 | 42.464 | 54.509 |

Each shared failure produced one `failed` and two `duplicate_failed` responses.
The owner verified 4,587,520 bytes across 35 intact objects and returned none.
In a separate shared run the first owner exited immediately after claiming.
One waiter took over 0.223 ms after its 500 ms lease expired. The replacement
returned the complete set 511.620 ms after the first claim, and the remaining
waiter was suppressed. Tests also kill writers during staging and resume a
paused owner after replacement to check fencing.

The complete workloads saved two archive verifications per group. Wall times
were close. Every participant still hashes its approved tools. These synthetic
measurements cannot predict build speed, production latency or network savings.
