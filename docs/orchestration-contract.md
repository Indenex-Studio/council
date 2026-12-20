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

All commands accept one `{input: Value}` argument. Errors reject with a message. Scope is global, provider (requires provider), project (requires project_id) or agent (requires thread_id, including chat seat IDs). Provider is claude or codex. The local bridge has no Remote endpoint.

- `orchestration_get` returns `{policy,models,usage,agents,benchmark,supported_policy_fields}`. Policy is the stored override at that key. Models and usage carry account_id. The benchmark is the normalized T194 checked-in offline baseline through `bench::report`. It does not measure the user's projects.
- `orchestration_set` replaces the complete override using input.policy and returns the same shape. Supported fields are profile, provider, model, effort, speed, pinned, preferred, fallbacks, denied, role_defaults, cross_provider_review, max_parallel and max_retries. Roles are coordinator, worker and reviewer. Each accepts model and effort. Independent review is off, prefer or require. Parallelism is 0–64. Retries are nonnegative integers.
- `orchestration_preview` takes provider, optional account_id, scope and optional replacement policy. It returns `{status,provider,model,effort,speed,reason}`. No registry or usage rows from the caller are trusted. Use account_id for an account-specific preview. Without it, duplicated model IDs can be ambiguous. An unconfigured CLI default has no verified selection to preview. Launch rechecks the actual account.
- Agent rows include thread_id, project_id, account_id, provider, generation, requested_model, confirmed_model, effort, speed and reason. confirmed_effort is optional. The request is the selection sent to the adapter. Confirmation requires a matching runner event. Generation changes isolate stale updates. The latest run per existing seat or thread is shown.
- Usage contains up to 128 observations per account, newest first. Percentages, weekly balances, millisecond resets and input/output tokens remain null when missing. Token basis is turn or session_total. Never sum session totals. The policy adapter combines fresh short and weekly windows for the chosen account. Token-only events cannot erase a quota hold.

## Launch and dispatch

Global, provider, project and agent overrides apply in that order. Within project and agent scopes, qualified overrides follow unqualified ones. Role defaults apply within each layer. Pins and denials constrain later choices. Existing explicit thread models are exact requests. Scoped models without a pin are preferences. An opted-in profile, model, preference list, applicable role or review setting, or a classified delegated task invokes `policy::route`. Legacy selectors remain available for existing projects. A blocked policy decision stops launch. No retry chooses a substitute for a refused pin.

A named backend fixes the account picker. A project or global policy provider supplies a delegation default. For flexible delegation the adapter qualifies candidates against their provider settings and uses the policy to rank eligible finalists. It considers one existing picker-selected account per provider. The coordinator alone can use `spawn_worker`. Agent controls also apply to Ask and group seats. An already running process keeps its launch settings.

Claude uses --model and --effort. Codex uses model and config.model_reasoning_effort on thread/start and thread/resume, or -m and a TOML -c override for exec. Standard requests no acceleration. Fast and Fable are disabled. Existing Codex cloud creation accepts -m. An existing cloud task keeps its initial model. Effort overrides and model changes on reconnect are refused. A policy route that requires effort cannot run in the current cloud adapter. Same-backend, same-account switches can resume. A change of account starts a fresh session with task, decisions, tests, issues and file evidence.

The worker creation request accepts `orchestration_task`. MCP exposes its fields directly alongside model, pinned, effort and speed. Example metadata for a read-only review follows.

```json
{"task_kind":"review","review_of":"WORKER_ID","dependencies":["PREREQUISITE_ID"],"risk":"high","acceptance":"Reproduce the reported failure and verify recovery","max_retries":0}
```

Other task fields include files, complexity, blocking and context_tokens. IDs must reference workers in the same project. Reviews require a local read-only worker. Only Council's done status satisfies a prerequisite. The planner checks declared paths, active reservations, transitive dependencies, profile limits and failed attempts. Unknown writable scope reserves the tree. Declared paths are scheduling inputs and grant no permissions. The queue scans in existing order, replans each candidate, and rechecks under the worker registration lock. New turns on idle sessions reacquire capacity. Failures count against retries. No automatic retry loop was added. Local workers remain subject to Council's existing cap. Project snapshots include active cloud tasks too.

The planner supplies verification guidance to the local worker brief. Design checks and extra critical-risk assessments remain coordinator responsibilities. The adapter does not automatically create units, reviewers, or verdicts. Existing permission, owner, current-commit review and visual gates remain authoritative. Required cross-provider review is checked when recording and consuming reviews.

## Evidence and extension points

A listed ID or an observed session confirms identity only. A plain model/list result can lack billing, generation, specialties and context support. The adapter records unknown billing and disables these rows for routing until explicit subscription coverage is established. Automatic selection also needs positive current-generation evidence. Claude init alone supplies no such entitlement or effort list. No installed model is claimed verified by this candidate. Existing manually entered CLI aliases still use the legacy path outside opted-in routing.

To extend a transport, normalize only documented account-scoped evidence in `orchestration/events.rs`. Treat the optional billing, current and capability fields in the fake transport as fixtures until a provider confirms those fields. Keep unknowns disabled. Extend selector validation and adapter argument tests together. Add policy fields to validation, supported_policy_fields and both frontend types. Extend task metadata in the MCP schema and dispatch validator together. Keep the planner's status, attempt count and assignment owned by Council. The policy history input is currently empty. Baseline fixture timings and token counts are never substituted for verified completion history.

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

PR #2 at `fea4a0bff676c0bb14a10e5948336dfd77bbdfa4` was inspected separately and is outside the four inputs. A `git merge-tree --write-tree HEAD fea4a0bf` simulation found conflicts in src-tauri/src/mcp/tools.rs, projects/mod.rs and projects/worker.rs. Claude cloud dispatch, PR #2 publication ownership, expected_sha and its sign-off schema still need joint integration and testing. Do not assume this candidate provides Claude cloud. Full desktop linking, real Tauri IPC and live subscription metadata remain unverified.
