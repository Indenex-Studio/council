# Native orchestration integration

## Candidate inputs

Studio main was v0.1.46 at `6e9e121435fa98126f341ca1e4dcf2f07d52d0b8`. The integration started on T191 at `10a307a8d25ba5bfd580099c9eab900c1f469fd7`. All four Studio tips were checked against GitHub before incorporation.

| Input | Exact commit | Contract |
| --- | --- | --- |
| T192 | `414c9fcffcb2eea1a23ebffb5f780460aada0e87` | [Policy](orchestration-policy.md) |
| T193 | `e0b7e26ce052aa9b2d7f851da0631935e83846dd` | [Planner](orchestration-planner.md) |
| T194 | `2fd6fc268cda68232c7b6944cfc6fe669d87b714` | [Benchmark](orchestration-bench.md) |
| T195 | `c14a8a63a788406a820a2c33d879bfb8b2c71f37` | [Desktop controls](../src/lib/orchestration.ts) |

The linked sibling documents describe isolated components. The behavior below applies to this candidate.

## Configure and undo

Unconfigured projects keep their existing backend, account, CLI defaults and worker queue. No automatic provider probes are triggered by opening or previewing controls. Codex discovery uses the existing account refresh. Routing settings are SQLite overrides independent of settings.toml.

1. In the desktop routing controls, select a scope. Read and retain its previous policy before replacing it. Inspect the chosen account's available models, effort levels and evidence. No model names are built in.
2. For a scheduling-only override, use the following `orchestration_set` payload with the real project ID. A zero parallel limit pauses new planned work. It leaves running processes alone.

```json
{"input":{"scope":"project","project_id":"PROJECT_ID","policy":{"max_parallel":2,"max_retries":1}}}
```

3. For routing, preview an account with `orchestration_preview`. This example needs a current, subscription-covered model with the requested capability and effort. The example IDs are placeholders.

```json
{"input":{"scope":"project","project_id":"PROJECT_ID","provider":"codex","account_id":"ACCOUNT_ID","policy":{"profile":"balanced","role_defaults":{"worker":{"effort":"medium"},"reviewer":{"effort":"high"}},"cross_provider_review":"require","max_parallel":2,"max_retries":1}}}
```

4. Check the returned status, model, effort and reason. Save the desired scope only after reviewing its effects. A provider on a project or agent input qualifies that override. For an exact pin include both `model` and `pinned:true`. A blocked preview never authorizes a launch.
5. To roll back, restore each previous policy at the same key, or use `policy:{}` to inherit. Clear agent and provider-qualified overrides too. Saving rechecks queued work, so review waiting tasks before lifting a pause. Existing thread model choices, task dependencies and execution history survive an override reset. Use the existing switch controls to change a thread choice. For code rollback, return to the prior build through normal deployment. No release or database deletion is required. The added tables and failure-count trigger remain in the database.

## Desktop IPC

All commands except `orchestration_migration_preview` accept one `{input: Value}` argument. Errors reject with a message. Scope is global, provider (requires provider), project (requires project_id) or agent (requires thread_id, including chat seat IDs). Provider is claude or codex. The local bridge has no Remote endpoint.

- `orchestration_get` returns `{policy,models,usage,agents,benchmark,supported_policy_fields}`. Policy is the stored override at that key. Destination reads include provider, account_id, project_id and, for switches, thread_id. The additional `constraints` result contains inherited pins, intersected allow lists and cumulative denials. Incompatible destinations reject the read. Both pickers wait for the current read and any pending preview before enabling submission. Models and usage carry account_id. The benchmark is the normalized T194 checked-in offline baseline through `bench::report`. It does not measure the user's projects.
- `orchestration_set` replaces the complete override using input.policy and returns the same shape. Supported fields are profile, provider, account_id, model, effort, speed, pinned, preferred, fallbacks, allowed, denied, role_defaults, cross_provider_review, max_parallel, provider_caps and max_retries. Roles are coordinator, worker and reviewer. Each accepts model and effort. Independent review is off, prefer or require. Parallelism is 0–64. Retries are nonnegative integers.
- `orchestration_preview` takes provider, optional account_id, scope and optional policy. Selected results include `{status,account_id,provider,model,effort,speed,reason}`. With an account and a project or agent scope, the worker picker sends only explicit choices layered over stored constraints. For visual work it also sends `task:{"visual":true}`, matching the creation request’s visual flag. The routing editor sends `preview_kind:"policy"` for project and agent scopes to simulate the draft override. Unpinned preferences can yield an eligible fallback without changing the draft. Pins and explicit worker choices stay exact. Omitting a model on a destination preview requests that destination’s defaults. Without a destination, a current agent preview can use its stored thread model. No registry or usage rows from the caller are trusted. Use account_id for an account-specific preview. Automatic routing needs a specified or inferred account. It never combines multiple accounts into a provider-wide model list. New worker choices are checked automatically after account, model, effort, transport or visual changes. Start waits for the current result. A project launch preview that resolves to a CLI default without a model or effort returns `status:"unverified"`, the destination account and provider, null model and effort, and standard speed. This permits the unchanged default without claiming verified coverage. Policy failures remain blocked. Launch rechecks the actual account.
- `orchestration_migration_preview` takes `{projectId}` and returns a read-only report of that project's saved choices and current routes. Only the main window can call it. Open it from Settings → Model routing → Migration preview. It saves nothing and calls no provider.
- Agent rows include thread_id, project_id, account_id, provider, generation, requested_model, confirmed_model, effort, speed and reason. confirmed_effort is optional. The request is the selection sent to the adapter. Confirmation requires a matching runner event. Generation changes isolate stale updates. The latest run per existing seat or thread is shown.
- Usage contains the newest 128 observations per account plus the last numeric observation for each quota window if older. The routing freshness cutoff is 15 minutes. Percentages, weekly balances, millisecond resets and input/output tokens remain null when missing. Token basis is turn or session_total. Never sum session totals. The policy adapter combines fresh short and weekly windows for the chosen account. Token-only events cannot erase a quota hold. An undated turn failure retains the latest known reset. Recovery requires the dated hold to have elapsed, a fresh healthy reading with a future reset on that account and no other active exhausted window.

## Launch and dispatch

Global, provider, project and agent overrides apply in that order. Within project and agent scopes, qualified overrides follow unqualified ones. Role defaults apply within each layer. Allow lists intersect and denials accumulate. Account and provider restrictions constrain all later choices. A pin locks only the selectors supplied in its layer. Incompatible pins block launch. Existing explicit thread models are exact requests. Scoped models without a pin are preferences. An opted-in profile, model, preference list, applicable role or review setting, or a classified delegated task invokes `policy::route`. Legacy selectors remain available for existing projects. A blocked policy decision stops launch. No retry chooses a substitute for a refused pin.

A named backend restricts the provider. A named account fixes the destination even when no backend was supplied. An unqualified project or global policy provider also restricts delegation. For flexible delegation the adapter qualifies candidates against their provider settings and uses the policy to rank eligible finalists. It tries the existing picker first, then other eligible accounts of that provider for flexible requests. Only one independently qualified finalist per provider reaches the cross-provider ranking. The coordinator alone can use `spawn_worker`. Agent controls also apply to Ask and group seats. An already running process keeps its launch settings.

Worker creation commits the thread, task facts, routing provenance and explicit launch constraints together. Legacy model reuse requires an actual stored local session on the same account, provider and model, with no managed creation, changed selection or previous routed effort. Queue state and generation numbers never qualify. The worker checks current evidence before CLI discovery, at reservation and again before launching a process. A revocation after reservation can consume a generation but blocks the process. Read the unqualified agent scope by sending `{"scope":"agent","thread_id":"THREAD_ID"}`. The desktop operator can release delegated constraints there with `orchestration_set` and `policy:{}`. A qualified override cannot clear that layer. Switching can then replace the explicit thread model. Previously discarded constraints from builds before this fix cannot be reconstructed. A switch prepares the destination before stopping the old process. Changing the stored runner and claiming its generation share a transaction. A rejected claim preserves the prior session ID. A process failure after a successful claim is a new run failure.

Claude uses --model and --effort. Codex uses model and config.model_reasoning_effort on thread/start and thread/resume, or -m and a TOML -c override for exec. Standard requests no acceleration. Fast and Fable are disabled. Existing Codex cloud creation accepts -m. An existing cloud task keeps its initial model. Effort overrides and model changes on reconnect are refused. For a Codex cloud creation preview or catalog read pass `cloud:true` alongside the scope. The backend also reads the actual transport from existing threads. A routed cloud selection returns null effort with a provider-managed reason. Explicit effort, inherited effort and role effort block before creation. A model pin remains exact. New thread uses the same effective destination for catalog, preview and creation. Codex starts with the project cloud default when the project has a GitHub repository. Visual work and Claude use local transport. The worker's explicit toggle takes precedence. Policy previews can select a transport independently without changing the launch default. A project read without an explicit transport uses the persisted default. A selected cloud preview reports `effort_source:"provider_managed"`. A change of destination invalidates pending reads and previews. Same-backend, same-account switches can resume. A change of account starts a fresh session with task, decisions, tests, issues and file evidence.

The worker creation request accepts `orchestration_task`. MCP exposes its fields directly alongside model, pinned, effort and speed. Example metadata for a read-only review follows.

```json
{"task_kind":"review","review_of":"WORKER_ID","dependencies":["PREREQUISITE_ID"],"risk":"high","acceptance":"Reproduce the reported failure and verify recovery","max_retries":0}
```

Other task fields include files, complexity, blocking and context_tokens. IDs must reference workers in the same project. Reviews require a local read-only worker. Only Council's done status satisfies a prerequisite. The planner checks declared paths, active reservations, transitive dependencies, profile limits and failed attempts. Unknown writable scope reserves the tree. Declared paths are scheduling inputs and grant no permissions. The queue scans in existing order, replans each candidate, and rechecks under the worker registration lock. New turns on idle sessions reacquire capacity. Failures count against retries. No automatic retry loop was added. Local workers remain subject to Council's existing cap. Project snapshots include active cloud tasks too.

The router consumes the planner’s risk classification. Routine maps to low, standard to medium, and high and critical keep their levels, including planner elevations. Optional `provider_caps` is a map such as `{"codex":1,"claude":1}`. With a map present, omitted providers have no slots. A worker keeps its chosen provider in the queue. Dispatch requires both readiness and the matching `assignments[id]`. While holding the registry lock Council checks the actual adapter account, model and effort against a fresh route before claiming capacity. Idle sessions release their active slot.

The planner supplies advisory design and evidence guidance. The independent review count is enforced separately. For critical work, including security and destructive tasks, call `record_review` with the full inspected SHA in `commit`. Two distinct read-only local reviewer threads on separate Council accounts, both different from the author account, must pass the current branch at that SHA. Council rechecks assignments and provider requirements. A newer verdict on the same account supersedes its older verdict. An outstanding failure blocks publication. Reviewing another revision invalidates earlier passes even after a rewind. Old verdicts without account attribution cannot count toward the pair. Council rechecks this at PR creation and update and pushes the reviewed SHA for local critical work. Council cannot prevent external branch updates or a cloud runner's own pushes. The account check cannot identify two account records backed by the same person. The adapter does not automatically create units, reviewers, or verdicts. Existing permission, owner, current-commit review and visual gates remain authoritative. Required cross-provider review is checked when recording and consuming reviews.

## Evidence and extension points

A listed ID or an observed session confirms identity only. A plain model/list result can lack billing, generation, specialties and context support. The adapter records unknown billing and disables these rows for routing until explicit subscription coverage is established. Automatic selection also needs positive current-generation evidence. Claude init alone supplies no such entitlement or effort list. No installed model is claimed verified by this candidate. Unconfigured CLI settings retain the legacy path. New local model requests require eligible account evidence. A pre-routing local session can resume its stored model or CLI alias on the same account without opting into automatic routing. Routing policies, model denials, disabled models and known spend restrictions still apply.

To extend a transport, normalize only documented account-scoped evidence in `orchestration/events.rs`. Use supported discovery fields and keep owner assertions separate from provider observations. Keep unknowns disabled. Extend selector validation and adapter argument tests together. Add policy fields to validation, supported_policy_fields and both frontend types. Extend task metadata in the MCP schema and dispatch validator together. Keep the planner's status, attempt count and assignment owned by Council. The policy history input is currently empty. Baseline fixture timings and token counts are never substituted for verified completion history.

## Offline reproduction

Use a populated Cargo cache and the locked npm dependencies. From the repository root the following checks exercise production modules with a headless test target.

```sh
python3 -B scripts/orchestration-offline.py
cd src-tauri
time ~/.cargo/bin/cargo test --offline --manifest-path target/core/Cargo.toml --lib -- orchestration backends::claude backends::codex store::projects projects::worker::worker_tests mcp::tools::tests::tool_sets_per_owner --nocapture --test-threads=1
time ~/.cargo/bin/cargo test --offline --manifest-path target/core/Cargo.toml --lib replay_council_191_195 -- --nocapture --test-threads=1
time ~/.cargo/bin/cargo test --offline --manifest-path target/core/Cargo.toml --lib assignments_and_remaining_stages -- --nocapture --test-threads=1
time ~/.cargo/bin/cargo test --offline --manifest-path target/core/Cargo.toml --lib routing_overhead -- --ignored --nocapture --test-threads=1
time ~/.cargo/bin/cargo test --lib --offline -q
cd ..
time npx svelte-check --threshold error
time npm test
time npm run build
cd scripts/orchestration-bench
time python3 -B test_bench.py
time python3 -B bench.py --repeats 3 | python3 -B bench.py --table | grep '^| baseline'
```

The generated target compiles the actual command bodies with a borrowed state wrapper, Tokio runtime and stub event delivery. It excludes native Tauri macros, WebKit, voice, updater and Remote. The fake CLI checks actual request fields and arguments, including handoff content. No live signed-in provider, interactive desktop, cloud execution or paid turn was used.

| Check | Observed result | Wall time |
| --- | --- | --- |
| Combined headless Rust | 95 passed, one timing test separately run, 121 filtered | 37.315 s |
| Planner replay | Passed | 0.317 s |
| Policy workload | Passed | 0.258 s |
| Routing timing | 10,000 calls, mean 393.02 µs in debug | 4.176 s |
| Full desktop Rust | Blocked in glib-sys, missing glib-2.0.pc | 2.816 s |
| Svelte check | Zero errors or warnings | 38.089 s |
| Vitest | 473 passed in 15 files | 37.803 s |
| Vite production | Passed | 7.247 s |
| Python benchmark tests | Five passed | 0.227 s |
| Three-repeat offline baseline | Cold 30/30, median 200.93 ms. Warm 30/30, median 0.05725 ms | 7.137 s |

Timing varies with concurrent builds. The baseline measures the synthetic Python solver. The fault probes recovered once, failed once and abandoned once. No provider performance comparison is established.

### Workload replay

The actual planner returned five initial ready units (1.732 ms), zero with five active (3.091 ms), and only bench-rs after T194 (1.196 ms). With the isolated tests complete and two slots, adapter-build and ui-contract were ready (2.920 ms). Reserving the backend left only ui-contract (2.028 ms). After simulated handoffs the integrator was ready (0.851 ms). The frozen-head scenario allowed only ui-interaction (0.813 ms). Local provider checks remained authorization-dependent. These are fixture snapshots, not live authorizations.

The actual policy blocked all nine installed-evidence decisions, including integration, adapter validation, UI interaction and review. Both hypothetical profiles selected standard speed, xhigh for integration and final review, high for adapter checks and medium for visual QA. Hypothetical rows establish no account availability or confirmed model ID.

### Compatibility and remaining verification

PR #2 at `fea4a0bff676c0bb14a10e5948336dfd77bbdfa4` was inspected separately and is outside the four inputs. A `git merge-tree --write-tree HEAD fea4a0bf` simulation found conflicts in src-tauri/src/mcp/tools.rs, projects/mod.rs, projects/worker.rs and store/projects.rs. The fourth conflict involves transactional thread creation and runner claims. Claude cloud dispatch, PR #2 publication ownership, expected_sha and its sign-off schema still need joint integration and testing. Do not assume this candidate provides Claude cloud. Full desktop linking, real Tauri IPC and live subscription metadata remain unverified.


## T195 contract follow-up on T191

The headless suite includes five integration regressions in `src-tauri/src/orchestration/integration.rs`.

- `hard_fields_and_intersecting_restrictions_survive_preferences` checks allow and deny constraints, omitted effort, incompatible pins and explicit requests.
- `delegated_constraints_atomic_and_failed_switch_preserves_session` injects an insert failure and checks rollback, persisted constraints, rejected account and model changes, and explicit unpin. It uses the same preparation routine as MCP with an in-memory store. No desktop restart was performed.
- `same_provider_quota_survives_token_flood_and_selects_only_eligible_account` uses identical model IDs on two Codex accounts. A stays exhausted through a weekly update and 130 token events. Flexible selection picks B. Stale observations yield unknown allowance.
- `switch_preview_and_wire_use_destination_even_on_same_provider` compares the destination preview with fake app-server evidence, including model and effort. It checks an echoed preference and rollback on failed seat ownership. Mounted UI tests cover late responses. The bridge also rejects an echoed wrong account.
- `assigned_provider_reserves_one_slot_only_after_route_validation` exercises all four risk levels, wrong provider, denial after preparation and two simultaneous claims for one provider slot. One claim reaches the fake adapter and the waiting task becomes eligible when that turn finishes.

Follow-up wall times from the same cloud checkout, with the generated harness already compiled, were as follows.

| Command | Result | Wall time |
| --- | --- | --- |
| `cd src-tauri && time ~/.cargo/bin/cargo test --offline --manifest-path target/core/Cargo.toml --lib -q -- orchestration backends::claude backends::codex store::projects projects::worker::worker_tests mcp::tools::tests::tool_sets_per_owner --test-threads=1` | 100 passed, one timing test ignored, 121 filtered | 37.977 s |
| `cd src-tauri && time ~/.cargo/bin/cargo test --lib --offline -q` | Missing glib-2.0.pc | 5.715 s |
| `time npx svelte-check --threshold error` | Zero errors and warnings | 36.390 s |
| `time npm test -- --reporter=dot` | 474 passed in 15 files | 35.339 s |
| `time npm run build` | Passed with chunk size and dynamic import warnings | 7.179 s |


## T197 follow-up on the four-fix checkpoint 5cc65a2

Codex discovery uses `model/list` model, hidden, upgrade, supportedReasoningEfforts and inputModalities. The registry exposes source, observed_at_ms, transport, billing_source and generation_source. A displayed model or default flag grants nothing. Unsupported positive billing and generation fields are ignored. Unknown context windows block positive context requirements. Unverified coding, review and advanced specialties remain unavailable. Complexity or context_tokens alone invokes routing. A Claude system init event identifies an exact observed local model. It grants no effort or subscription coverage. Short Claude aliases cannot be confirmed as exact models. There is no provider probe or model run to populate the list.

Only the local desktop IPC bridge exposes `orchestration_subscription` through `api.orchestrationSubscription(input)`. On desktop open Settings → Model routing → Model subscription coverage. Select the account, transport and discovered model. Check the source and scope, enter an expiry in local time, and explicitly confirm coverage. The separate current-generation assertion is optional and starts unchecked. Coverage applies across projects on this computer. To revoke, select the same scope and choose Revoke coverage. Confirmation and revocation update the local evidence table independently of Save routing. Remote and MCP cannot grant coverage. Check the Remote dispatcher with `python3 -B scripts/gen-remote-dispatch.py --check`. First check the exact Council account, model and transport independently for subscription-only use with no paid overage. If unsure leave coverage unknown. Use an explicit future UTC expiry in milliseconds. This illustrative envelope intentionally uses an invalid zero expiry.

```json
{"input":{"action":"confirm","provider":"codex","account_id":"ACCOUNT_ID","model":"DISCOVERED_ID","transport":"cloud","subscription_only":true,"expires_at_ms":0}}
```

The default permits only an exact pin or explicit model. Add `current_generation:true` only if independently confirmed for automatic selection. A known upgrade or legacy flag prevents automatic eligibility. Local and cloud coverage are independent. Confirming coverage neither verifies cloud service availability nor controls provider-side billing. Council offers no paid fallback. Revocation applies to future routing checks and leaves in-flight commands alone. Revoke before changing the external identity of a Council account. A complete refresh removing or hiding the model or reporting a spend conflict withdraws its coverage.

```json
{"input":{"action":"revoke","provider":"codex","account_id":"ACCOUNT_ID","model":"DISCOVERED_ID","transport":"cloud"}}
```

### Capability and context sources

Each row exposes `capability_sources`, `effort_source`, `context_source` and any owner `evidence_ref`. The local Codex app-server catalog supplies supported efforts and text or image input. Image maps to vision. An owner cannot add Codex efforts or vision support. Claude requires an explicit nonempty `efforts` subset of low, medium, high and max, verified independently for that exact local model. Claude cloud is unsupported.

For either provider the owner can supply `capabilities` drawn from coding, testing, review, complex_engineering, architecture and leadership. Claude additionally accepts vision. Select only independently verified entries. No capability is inferred from an ID, a plan name or the presence of tools. The existing policy treats complex engineering as coding and assigns its advanced quality default to complex engineering, architecture and leadership. That rule is a heuristic. It supplies no measured quality result.

A positive `context_window` may come from Claude result `modelUsage[confirmed_model].contextWindow` or a matching Codex app-server thread's `tokenUsage.modelContextWindow`. A local Codex observation cannot establish cloud capacity. An owner may confirm a limit or lower the observed limit. Missing evidence still blocks a positive context requirement. Owner effort, capability or context claims require a non-secret reference to the supporting documentation or local report, up to 256 bytes. Council stores the reference locally without fetching or independently validating it. These assertions share the exact subscription scope and expire or revoke together. Revoke and confirm again to replace them.

For an isolated reproduction, generate the offline harness as above and run `cd src-tauri && ~/.cargo/bin/cargo test --offline --manifest-path target/core/Cargo.toml --lib t197_followup -- --test-threads=1`. The command tests use provider-shaped records, fake executable transports and a shared-memory database reopened across queue boundaries. They never seed model or entitlement rows directly.

The original replay used no owner assertions and remains blocked on installed evidence. Offline tests used fabricated IDs with provider-shaped data. The fake executables asserted local exec model and reasoning effort, and cloud creation with exact model and no effort override. No live entitlement was tested. After generating the harness as above, the expanded Cargo command in the timing table passed 109 tests with one ignored in 3.573 s on a warm build. Svelte checks passed in 31.793 s, 481 frontend tests in 44.142 s and the production build in 12.217 s with chunk and dynamic import warnings.
