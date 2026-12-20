# Worker verification architecture

The [lifecycle audit](audit.md) describes Studio main. The design below places
an observer alongside that path. The observer has **no control over work**.
It can report that evidence is missing even when a job passed. It cannot
launch a job, satisfy a review, dismiss a failure or change a required check.

```text
Existing path
    brief → worker → committed branch → independent review → Council draft gate
    GitHub checks and owner decisions retain authority over their own stages
    version tag → Release tests → build → sign → publish to triggering repo
    installed updater → configured release feed → signature check → installation

Proposed read-only path
    pinned candidate + trusted check selection → Council adapter → v1 plan
    separately measured executions + private artifact references → v1 results
    fresh expectations + independent evidence → v1 assessment → check audit
    matched task windows with measured attempt compute → comparison dashboard
```

## Implementation boundaries

Each link pins a Studio Git object inspected for this handoff. These are
**parallel candidates**, with different ancestry and schema histories.
T215 installs none of them. They have not been tested here as a combined release.
No repository CODEOWNERS file assigned these paths at the baseline.

| Owner and inspected source | Responsibility and limit |
| --- | --- |
| [T19 private storage](https://github.com/Indenex-Studio/council/blob/6dab4b08f0734dae353ea52a4b9091035a941a89/docs/worker-artifacts.md) | Private host SQLite, recoverable transfers, scoped shares and verified bytes. A sealed patch and bundle ticket can identify an unpublished base/head for review. It proves neither execution nor a passed check. The worker outbox, host copy and restart handling belong here. No cache eviction of user files. |
| [T186 recovery](https://github.com/Indenex-Studio/council/blob/90d40cb96e103a3b7bab4b297ae8224af2c76e30/docs/codex-queue-pr2.md) and [T208 combined launch](https://github.com/Indenex-Studio/council/blob/7a114722301abff2ca3b7f13192d3c68b8c50515/docs/codex-queue-pr2.md) | Passive Codex restore, ordered follow-ups and delivery uncertainty. T208 combines launch claims with planner and generation checks. Preserve oldest unresolved message, retry only explicit busy rejection under its bounds, never replay ambiguous delivery. Keep Claude web handling separate. |
| [T191 orchestration](https://github.com/Indenex-Studio/council/blob/a4448d45534c4cfabbe22c3eb7146e28b04b4607/docs/orchestration-contract.md) | Routing, permission constraints, reservations, dependencies, attempts and independent reviewer assignment. Planner readiness and model confirmation cannot verify tests. Preserve stricter critical-review requirements when integrating. Reconcile verdict fields with main's mandatory `expected_sha`. |
| [T199 contract](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/README.md) and [observer](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/verify.py) | Shared plan, per-check result and decision semantics. No Council path rules, command runner, production trust provider or approvals. |
| [T202 evidence](https://github.com/Indenex-Studio/council/blob/9860ec139f35c56f5e17843d5cb32c72f8b026c5/src-tauri/src/optimization/evidence.rs) | Separate project and trust domain, bound run and prerequisite keys, verified artifact reads, scoped cache economics and independent, expiring aggregate approval. Head generation advances even on rewind. The host supplies trust. No concrete T19 wiring implied. |
| [T203 metrics](https://github.com/Indenex-Studio/council/blob/2031e3a13fc6bdb95cb13cd02ef39ca6876102c3/src-tauri/src/optimization/metrics.rs) | Project evaluated exchanges into check-only observations. Task comparisons require independent matched windows. Reported check durations cannot populate attempt compute. |
| [T211 observation bridge](https://github.com/Indenex-Studio/council/blob/6ab27394295408c899d6e73e8fd5a8986df363b4/src-tauri/src/optimization/mod.rs) and [comparison projection](https://github.com/Indenex-Studio/council/blob/6ab27394295408c899d6e73e8fd5a8986df363b4/src-tauri/src/optimization/comparisons.rs) | Bounded host snapshots, discovery replay and redacted T203 task comparisons. Evidence health is an independent input. The comparison projection rejects v1 exchanges. Leave FIFO and dispatch intact. |
| [T209 migration preflight](https://github.com/Indenex-Studio/council/blob/8ed75db80a4376ee8cc651b68418f3642784c537/scripts/migration-preflight/README.md) | Compare pinned literal migration slots before combining storage changes. Report unknown for unsupported input or changed runners. No SQL execution, schema approval or upgrade proof. |
| [T214 Council adapter](https://github.com/Indenex-Studio/council/blob/a990893e2ff83f9eec7d3a807cee6d9cbf71d496/scripts/verification/council/README.md) and [recipe definitions](https://github.com/Indenex-Studio/council/blob/a990893e2ff83f9eec7d3a807cee6d9cbf71d496/scripts/verification/council/adapter.py) | Owns `scripts/verification/council/`, Council check selection, exclusions, dependencies, artifact expectations and recipe fingerprints. The planner reads local Git metadata. Unknown or structural changes expand selection. Missing pins defer. Recipes describe commands and external obligations without running them. |
| [T216 mediated cloud review](https://github.com/Indenex-Studio/council/blob/2fe06e401a596660216e6b2642de66dcefb047c7/src-tauri/src/optimization/cloud_review.rs) | Bind distinct principals and live runs to both refs, candidate, policy and artifacts. Recheck after asynchronous work and revoke on stop, lost tracking or supersession. A one-use coordinator proposal counts as zero formal reviews. The slot is volatile and needs authoritative change notifications to detect moves between observations. |
| [T217 execution receipts](https://github.com/Indenex-Studio/council/blob/469f46ced7869c8a43f4b7fd7a4134df5bbc32df/src-tauri/src/optimization/execution.rs) | A disconnected host interface requires a one-use grant, independent measurement and revalidation at handoff to T202. Spent attempts cannot be resumed. Durable challenge consumption and isolation need a real independent host. A wire result conveys no authority. |
| Shadow gate owner, proposed | Compare authoritative coverage with the current T199/T202 assessment. Report missing IDs, disagreements, superseded evidence and uncertainty outside the publication transaction. No merge or release authority. |
| Replay owner, proposed | Supply bounded, redacted cases with fixed clocks and known outcomes to the observer. Keep replay data apart from T211 discovery state, actual task windows and worker recovery. |
| T215 documentation | Owns this directory only. Track handoffs and discrepancies in the [tracker](README.md) and [decisions](decisions.md). Keep generic infrastructure, project recipes and application wiring with their owners. |

**Integration hazard.** [Main](../../src-tauri/src/store/schema.rs) ends at
migration 22. The [T19 application store](https://github.com/Indenex-Studio/council/blob/6dab4b08f0734dae353ea52a4b9091035a941a89/src-tauri/src/store/schema.rs)
ends at 16 with a cloud creation table. [T186](https://github.com/Indenex-Studio/council/blob/90d40cb96e103a3b7bab4b297ae8224af2c76e30/src-tauri/src/store/schema.rs) and [T191](https://github.com/Indenex-Studio/council/blob/a4448d45534c4cfabbe22c3eb7146e28b04b4607/src-tauri/src/store/schema.rs) assign different changes to slot 23.
[T208's runner](https://github.com/Indenex-Studio/council/blob/7a114722301abff2ca3b7f13192d3c68b8c50515/src-tauri/src/store/schema.rs) preserves the
launch conversion at 23 and reconciles monitor and standalone layouts at 24.
It handles a T198 layout too. Reconcile actual pins and any intervening work
with the store owners. A number alone cannot establish compatibility. A
changed runner needs manual review and synthetic upgrade, interruption and
reopen tests even if literal slots agree. No database was opened for this audit.

## Evidence sequence for the pilot

1. **Identify the candidate.** The adapter needs the canonical repository,
   exact source, base, actual integration candidate and tree, current trusted
   policy, complete selection and input fingerprints. Resolve each independently.
   Keep every required ID, give reasons for exclusions and check the dependency
   graph. If a pin, policy fact or prerequisite output is unavailable, defer
   the whole exchange. No placeholder, branch-tip substitution or partial plan.
   A shallow cloud launcher may lack the history T214 needs. The host must
   supply a complete local view and independently verify any explicit tree.
   T214's [deferral](https://github.com/Indenex-Studio/council/blob/a990893e2ff83f9eec7d3a807cee6d9cbf71d496/scripts/verification/council/examples/deferred.json) is a local diagnostic. The planner specifies exit 2 and no plan on stdout.
2. **Observe the worker.** Keep launch identity, delivery, task outcome,
   snapshot receipt, execution result and review verdict separate. Bind a
   potential receipt privately to project, reserved repo and branches, thread,
   generation, attempt, source/base/candidate, check and run. Before temporary
   cleanup, retain only bounded, redacted evidence and verified artifact IDs,
   sizes and digests. Use T19 for bytes and access. Keep authentication outside
   worker JSON. Never persist raw prompts, logs, secrets or device paths here.
3. **Emit measured facts.** Use T199 at
   `8190d326fa1348724210f754a79a8094839ee63b` on
   `codex/council-t199-verification-v1-hearthwood-contract-and`. It supersedes
   `34b3b5a9` with compatible examples. Pin the
   [plan](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/plan.schema.json), [result](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/result.schema.json)
   and [decision](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/decision.schema.json) schemas together.
   Keep each document separate. With a complete plan, omit any result lacking
   required measurements and retain its check. All six inputs are measured
   digests of `source_tree`, `dependencies`, `environment`, `toolchain`, `flags`
   and `recipe`. Expected inputs must never stand in for measurements.
4. **Assess in shadow.** Independently rederive the full plan. Authenticate
   each whole result and execution, verify inputs against actual prerequisite
   outputs, match recipe, platform and fingerprint, and verify required bytes.
   Reuse requires a pass with `completed_at <= now < valid_until`.
   T202 additionally requires independent approval of the exact aggregate.
   Retrieval plus validation must beat recomputation for its artifact reuse.
   Poor economics cannot suppress proof of failure. No current worker summary,
   status, receipt, example, CLI exit code or previous decision grants trust.
5. **Keep gates independent.** The local reviewer still reads the full change,
   resolves both refs again and submits the inspected SHA. Council still checks
   its current review and visual decisions at publication. The shadow result
   never calls `record_review`, answers a prompt or alters GitHub. Even a
   `ready` observation leaves all checks, owner decisions and signing intact.

## Replay cases for gate and replay owners

Replay means evaluating frozen, redacted observations in memory with an explicit
clock. Never dispatch, fetch, upload, restore a working directory or repeat a
write. Compare proposed coverage against the authoritative requirements and
actual outcomes independently. Preserve unknowns.

| Input | Expected observation |
| --- | --- |
| T214 [PR #3 fixture](https://github.com/Indenex-Studio/council/blob/a990893e2ff83f9eec7d3a807cee6d9cbf71d496/scripts/verification/council/examples/plan.json) | Git parents `7c9a347` and `5d08f5ff` differ from the merge `6100034d`. Ten selected checks, synthetic policy and environment inputs, zero proven executions. No authorization. |
| T199 [plan](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/examples/plan.json), [result](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/examples/result.json) and [decision](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/examples/decision.json) | The reported `core.test` pass without attestation is `missing` and `requires_verification`, even during its validity interval. |
| Malformed plan or incomplete candidate | Reject malformed structure without a decision. Defer incomplete planning. A contradictory selection, cycle or trusted policy conflict blocks. |
| Missing result or no independent attestation for a matching result | Keep the ID missing. Unknown or interrupted outcomes with complete authenticated records, expired results, invalid inputs or corrupt prerequisite bytes cannot be reused. |
| Malformed, duplicate or unexpected result | Invalidate the entire batch regardless of order. A current authenticated failure with verified prerequisites still wins and yields `blocked`. Otherwise require verification. |
| Nonempty, fully verified plan | Only complete coverage can yield `ready`. Every required ID occurs exactly once among reused, missing or invalidated. Exclusions never count. Empty selection requires verification. |
| Source, base or candidate change, rewind, retry or replaced decision | Recompute current identity and observations. Drop stale aggregate authority. Never replay old review, sign-off or publication. Uncertain delivery stays unresolved. |
