# Council worker verification pilot

**Shadow only.** A worker can report a check. Independent evidence is still
needed to establish what ran against the exact candidate. Existing CI, review,
owner consent and release requirements remain authoritative.

| Document | What to use it for |
| --- | --- |
| [Lifecycle audit](audit.md) | Studio triggers, visible protections, failure history, job times, dispatch, publication and deployment |
| [Architecture](architecture.md) | Pinned ownership, evidence handoff, trust boundaries and replay cases |
| [Decisions and rollback](decisions.md) | Repeated reads, possible duplicate checks, measurement limits and how to withdraw the pilot |

## Implementation tracker

T215 inspected Studio `Indenex-Studio/council` at
`6100034d5ae56d49ed46d9d32964db4b0dc84d05`. The branch pins in the architecture
are snapshots. A candidate on another branch does not establish deployment.

| Work | Status at handoff | Remaining evidence or owner action |
| --- | --- | --- |
| T215 audit and documentation | Complete within this directory | Preserve the distinction between observed run history and enforcement. Detailed protection and CodeQL setup remain inaccessible. |
| T199 v1 and T214 Council planner | Pinned examples inspected | Recheck current revisions and policy before any real observation. PR #3 inputs are synthetic. Keep deferred plans local. |
| T19 storage, T186/T208 recovery, T191 orchestration, T209 preflight | Separate candidates inspected | Reconcile migrations, restart safety, queue claims and reviewer rules before combining. No live store was tested. |
| T216 mediated cloud review | Proposal only | Require complete immutable coverage and a separately eligible reviewer. Retain the current publication and visual gates. |
| T217 worker receipts and T202 evidence | Standalone interfaces | Independent execution authority, durable replay prevention, authenticated artifact access and an external aggregate decision remain integration work. |
| Shadow gate | Proposed, no runtime integration verified | Compare coverage and current candidate identity without changing any authoritative decision. Treat mismatches as findings. |
| Offline replay, T203 metrics and T211 bridge | Local review-read count and historical timings only. No production replay verified. | Compare frozen cases, preserve missing evidence and collect separate matched compute measurements before making a savings claim. |

## Offline checks

From the repository root, use Python 3.10+ and Git supporting
`--no-lazy-fetch`. The [focused tests](test_audit.py) read local objects in
memory. They require the baseline history and the sibling commit objects linked
in the architecture and audit, including the previous T199 example revision.
Missing pins fail the checks. They never fetch or execute
sibling code.

```sh
timeout 15s python3 -I -B docs/worker-verification/test_audit.py -v
```

These checks cover link targets, pin and example consistency, release wiring,
elapsed-time arithmetic and the immutable read count. They do not validate
live GitHub settings, run the app or exercise the production trust boundary.
