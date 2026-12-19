# Orchestration planner

`planner::plan(input: &serde_json::Value) -> serde_json::Value` proposes one wave of work. The same snapshot gives the same plan. It uses only Rust's standard library and `serde_json`. It does no I/O, launches no workers and grants no approvals.

## T191 integration

1. Replace the inline planner placeholder in `src-tauri/src/orchestration/mod.rs` with `pub mod planner;`. Keep the existing coordinator, settings and project defaults. Pass an opt-in snapshot with Council's effective worker limit, verified provider capacity and all relevant reservations.
2. Call `planner::plan(&snapshot)`. For each ID in `ready`, pair `briefs[id]` with its `reviews` entry. Complete any design check first. Use `assignments[id]` as a constraint for `policy::route`. Require a selected, verified route, respect pins and account permissions, and keep standard speed by default. An uncertain launch or denied route never justifies an automatic retry or provider switch.
3. Recheck reservations atomically before dispatch. Keep existing worker boundaries and use a fresh context with just the brief, approved references, prerequisite artifacts and relevant findings. Replan on state changes. A plan is a snapshot, so dispatching the same plan twice can duplicate work.
4. Use Council's existing review and publication path. Keep reviews local, independent and `read_only`. Review the exact branch and full SHA. With Claude cloud PR #2 (`fea4a0bf`), use the verified GitHub SHA and pass `expected_sha` to `record_review`. Keep `open_pr`, the latest passing review, clean worktree checks and all applicable user sign-offs authoritative. A changed commit needs fresh review and renewed applicable sign-off. Never turn a planner result into a verdict.

## Example snapshot

```json
{
  "profile": "balanced",
  "max_parallel": 3,
  "max_retries": 1,
  "provider_caps": {"claude": 1, "codex": 2},
  "resource_caps": {"build": 1},
  "active": [{"id": "other", "provider": "codex", "files": ["tools/"]}],
  "tasks": [
    {
      "id": "export",
      "objective": "Export the existing report as CSV",
      "inputs": ["docs/report-format.md"],
      "boundaries": ["Keep the current JSON export unchanged"],
      "units": [
        {
          "id": "writer", "objective": "Serialize rows", "priority": 2,
          "provider": "claude", "files": ["src/csv.rs"], "resources": {"build": 1},
          "expected_outputs": ["CSV writer and unit tests"],
          "acceptance": ["Quotes and line breaks round trip"],
          "checks": ["Run CSV unit tests"]
        },
        {
          "id": "fixtures", "objective": "Prepare reference CSVs",
          "files": ["tests/data/**"], "acceptance": "Cover embedded quotes",
          "checks": "Parse fixtures with an independent CSV reader"
        }
      ]
    },
    {
      "id": "verify", "objective": "Check output against fixtures",
      "dependencies": ["export"], "risk": "high"
    },
    {
      "id": "assemble", "objective": "Integrate reviewed changes and rerun checks",
      "task_kind": "integration", "files": ["src/", "tests/"]
    }
  ]
}
```

The first wave is `["writer", "fixtures"]` on Claude and Codex respectively. The existing worker holds the third slot. `verify` waits for both units, and `assemble` waits for all three. The longest path is `["fixtures", "verify", "assemble"]` after lexical tie-breaking.

## Contract and extensions

Supply `tasks` as an array with unique nonempty string IDs. Flat tasks work directly. The coordinator can also split an objective into one level of explicit `units` at independently testable interfaces. Give each unit its own ID, objective, write scope, estimates, priority, provider, resource needs, retry data and status. A group only carries shared context. It never runs. Group dependencies flow to every unit. A dependency on the group expands to all its units. Shared interfaces belong to one prerequisite or the integration owner.

| Field | Meaning |
| --- | --- |
| `objective`, `task_kind`, `risk` | Use a concrete goal and a lowercase kind. Missing objectives fall back to the ID. Default risk is standard. |
| `inputs`, `boundaries`, `expected_outputs`, `acceptance`, `checks`, `findings`, `references`, `unavailable_checks` | Text or an array of strings. Group entries precede unit entries. Add reasons to unavailable checks. Defaults include the goal as acceptance, applicable project checks and a handoff summary or read-only findings. |
| `dependencies`, `estimate`, `priority` | Prerequisite IDs, positive relative cost (minimum and default 1) and signed integer priority (default 0, larger first). |
| `files` | Exclusive repo-relative paths. Empty or omitted means no writes. Review and design-review tasks stay read-only even with a reserved scope. |
| `provider`, `provider_caps` | A task can pin `claude` or `codex`. The optional top-level map limits each listed provider and excludes unlisted ones. An empty map closes both. Without the map an unpinned assignment is null and routing decides. |
| `resources`, `resource_caps` | Task demand and snapshot capacity maps of nonnegative integers. An undeclared resource has capacity one. Zero capacity disables use. |
| `active` | Additional workers outside this DAG with distinct IDs, provider, files and resources. A live task already in `tasks` counts once. Duplicates invalidate the snapshot. Unknown live providers consume a slot on each capped provider. |
| `visual`, `interaction_supported` | Set `visual` for graphical work. Explicitly unsupported interaction creates an evidence gap. Missing support information still requires verification. |

Paths are case-sensitive. Separators, repeated slashes, `.`, in-root `..` and trailing `/**` normalize lexically. A path reserves itself and descendants in both conflict directions. `src/ui` conflicts with `src/ui/view`, and leaves `src/ui2` free. `.` or `**` reserves the whole tree. Absolute paths, root escapes, colons, NUL and other globs are rejected. Resolve symlinks and workspace aliases in the caller. Pass `.` if live write scope is unknown.

### Selection and retry rules

| Profile | Default parallel | Default retries | Policy |
| --- | ---: | ---: | --- |
| balanced, custom | 3 | 1 | Priority, then longest remaining path |
| quality | 2 | 2 | Also require design checks at every risk |
| performance | 3 | 1 | Longest path before priority |
| conservation | 1 | 0 | Serial with no automatic retries |

Explicit `max_parallel` and `max_retries` override profile defaults. Parallelism is capped at 64 and zero pauses dispatch. A task's `max_retries` can lower the global budget. Ties favor pinned work, then lexical ID. Charge live reservations first and reserve every new selection immediately. Skip conflicts and keep scanning. Flexible tasks prefer remaining capacity after accounting for later pins. Selection is greedy.

- `pending`, `queued`, `ready`, `failed` and `changes_requested` compete for slots. `attempts` counts starts, including the first. A failure or requested correction implies at least one start. With one retry, a failed first attempt may run again and a failed second attempt escalates.
- `active`, `running`, `working`, `in_progress`, `stalled` and `uncertain` retain reservations. Verify stalled or uncertain workers before relaunch. A positive `stalled_corrections` stops repeated fixes for independent diagnosis even with retries left. Supply prior findings and reset the count only after resolving the stall.
- Only verified `done`, `completed` or `succeeded` outputs satisfy dependencies. Any reported evidence gap keeps them blocked. The caller owns status and evidence verification. Other statuses hold for intervention.

### Reading the plan

`ready` lists IDs in dispatch order. `blocked` entries explain holds with `id`, `reason` and applicable prerequisites, owner, path, resource or provider. Invalid input returns no work and an `invalid_input` detail. Top-level `reason` summarizes the wave. `briefs` and `reviews` specify work and verification for each unit. `escalations` lists actions for the coordinator. `assignments` maps ready IDs to providers. `cross_provider` identifies work that can run alongside a different provider.

`cycles` lists cyclic components of the unfinished graph. Downstream consumers are distinguished from cycle members and unknown prerequisites. Unaffected work proceeds. `remaining` gives the longest downstream cost per structurally valid unfinished task, using saturating sums. `critical_path` gives one longest chain before capacity constraints.

Use at most one `task_kind: "integration"` task. It implicitly joins all inputs and inherits their highest risk and visual requirements. Read-only checks that depend on integration, directly or through other read-only checks, stay downstream. An explicit cycle or a proposed downstream writer still blocks the join. Without an integration task, `integration_task` is null and `integration_owner` names the single handoff role `integrator`. No extra worker is launched. Integration conveys no merge or publication authority.

## Review and evidence

Each review uses a fresh local read-only context. Provide the base, exact revision, changed paths, risk, acceptance criteria, relevant decisions and reproducible evidence. Record actual commands, exit codes, elapsed times, artifacts, observed behavior and residual risks. For unavailable checks state the reason, impact and next real check. Never report simulated or missing checks as passing.

| Effective risk | Required depth in addition to Council's standing gates |
| --- | --- |
| routine / low | Self-check scope, diff and acceptance. Keep formal PR review. |
| standard / medium / normal | Check interfaces, regressions and failure cases. |
| high / important | Independent design check before implementation, reproduction, negative tests and recovery. Prefer another verified provider when allowed. |
| critical | Also require two independent assessments, safety and rollback analysis, and operator resolution of disagreements. |

The higher group or unit risk wins. Architecture, design, migration, integration and graphical work have a high floor. Security and destructive tasks have a critical floor. A design check challenges constraints, assumptions, interfaces, alternatives and the verification plan. A correction starts from the failing evidence, reruns affected checks and gets fresh review. Preserve prior visual decisions even for legacy workers without the flag.

### Blender and Godot recipe

1. Use a supported local device and set `visual=true`. Share concept art via `share_media` and wait for user approval through `request_visual_signoff` before building. Keep the approved reference set and acceptance targets.
2. Save a reproducible baseline. Fix scene, camera transforms and lenses, lighting, exposure, resolution, renderer, seed, animation frames and engine version. Render the actual before views. Record the baseline revision and settings.
3. Share progress at milestones. Render the actual after views under the same conditions. Compare silhouettes, scale, materials and lighting with the baseline and approved references. Link both sets of captures.
4. When supported, play the Blender animation or run the Godot scene with repeatable real inputs. Capture movement and transitions. Inspect contact, intersections, clipping, collisions and camera occlusion across the full motion. Measure frame or render times on the same device and workload.
5. If a renderer, baseline, interaction or measurement is unavailable, record that gap. Keep the result unverified. Share final media, obtain current-commit review and request the user's final visual sign-off on that commit.

## Council T191–T195 replay

Run the actual `plan` function using the temporary manifest below. The replay prints ready IDs, every blocked ID and reason, the critical path and call duration for each snapshot.

```sh
time cargo test --release --lib --offline --locked --manifest-path src-tauri/target/t193/Cargo.toml replay_council_191_195 -- --nocapture --test-threads=1
```

The reported baseline had five Codex cloud workers, no confirmed model, and no effort or speed override. The replay uses five disjoint input scopes, then reduces concurrency to two. The inputs are inspectable branch artifacts from T191 `10a307a8`, T192 `414c9fcf`, T193 `3474cb9`, T194 `2fd6fc268cda68232c7b6944cfc6fe669d87b714` and T195 `2c5a4ade`. Availability of an input permits checks against that revision. Handoff acceptance and local authorization remain separate holds. Ready IDs indicate dependency and resource feasibility only. T192's installed-capability replay blocks explicit routing without confirmed account support.

| Snapshot | Ready | Blocked |
| --- | --- | --- |
| Initial | 191-wiring, 192, 193, 194, 195 | All seven current holds below plus policy-test, planner-test, bench-rs, adapter-build and ui-contract |
| Five workers active | None | All 17, including the five existing reservations |
| Only 194 delivered, four active | bench-rs | All other unfinished tasks |
| Current inputs after isolated Rust tests | adapter-build, ui-contract | handoffs, 191, approved-path, local-claude, local-codex, ui-interaction, review |
| Same inputs with a live backend tree reservation | ui-contract | Also hold adapter-build for the overlapping files |

### Suggested schedule

- Start each isolated Rust check as soon as its own source is available. Reuse results for unchanged inputs. For the next assignment, keep **two activities** with existing owners. T191 builds adapters and tests budget guards offline after 191-wiring, 192 and 194. The UI contract check needs only 191-wiring and 195. Check missing optional fields in particular. T195 disables scheduler controls without `supported_policy_fields`, absent from the observed T191 snapshot.
- T191 alone owns overlapping wiring and final assembly. Wait for individual handoffs and input checks, replace the inline placeholders, build and freeze one SHA. Start real UI interaction on that build even if local CLI authorization is still pending.
- Require the approved local signed-in path. Reserve one benchmark slot and serialize the two providers. The proposed split allows up to four short turns each, eight total including any corrections, with no automatic retries. The launcher must enforce this shared budget before every turn. The planner only reserves capacity. Exclude paid extras and Fable.
- After the UI and both adapter checks, use fresh, independent, local read-only critical review on that SHA. Keep the two assessments and Council's formal gate. Invalidate affected evidence on new commits.

The unit-cost dependency path is **191-wiring → adapter-build → 191 → approved-path → local-claude → review**. The current path starts at adapter-build. The equally long Codex branch loses the lexical tie. The one-slot limit adds its run before review in the actual schedule. No worker duration or speedup follows from this graph.

### Measured offline results

One optimized standalone replay measured 228.858 µs initially and 257.072 µs currently inside `plan`. Cargo took 2.812 s including compilation. All 17 planner tests passed. The exact T194 `bench.rs` compiled and its unit test passed. For the combined check, use the same manifest with `path = "check.rs"` and place unchanged T192 `policy.rs` and T194 `bench.rs` beside it. The temporary crate root was

```rust
#[path = "../../src/orchestration/planner.rs"]
pub mod planner;
pub mod bench;
pub mod policy;
```

```sh
time cargo test --release --lib --offline --locked --manifest-path src-tauri/target/t193/Cargo.toml -- --test-threads=1
time cargo test --lib --offline --locked --manifest-path src-tauri/target/t193/Cargo.toml -- --test-threads=1
```

Both combined runs passed 35 tests with one optional policy timing test ignored. Including incremental compilation, release took 4.351 s and debug took 1.305 s. No live turns, integrated build, UI interaction or final review were performed in the replay.

## Offline verification

Before T191 wires the module, use a temporary standalone Cargo package with the following manifest. This run used `src-tauri/target/t193/Cargo.toml` because the cloud guest could not create the workstation scratch directory. Seed the package lock from Council's lock and cache dependencies before running offline.

```toml
[package]
name = "council-planner"
version = "0.0.0"
edition = "2021"

[lib]
path = "../../src/orchestration/planner.rs"

[dependencies]
serde_json = "1"

[workspace]
```

After saving the manifest, prepare the isolated lock from the repository root. With a populated cache, `cargo fetch` also supports `--offline`.

```sh
cp src-tauri/Cargo.lock src-tauri/target/t193/Cargo.lock
cargo fetch --manifest-path src-tauri/target/t193/Cargo.toml
```

Run the standalone checks with Rust on PATH.

```sh
rustfmt --check --edition 2021 src-tauri/src/orchestration/planner.rs
time cargo test --lib --offline --locked --manifest-path src-tauri/target/t193/Cargo.toml -- --nocapture
time cargo test --release --lib --offline --locked --manifest-path src-tauri/target/t193/Cargo.toml -- --nocapture
```

Before adding the workload replay, all 15 tests passed in both builds on the T193 cloud guest with Rust 1.88.0 and `serde_json` 1.0.157. One measured 512-task chain took 25.92 ms in debug and 6.20 ms optimized inside `plan`. The corresponding incremental Cargo runs took 1.140 s and 2.397 s including compilation. These are individual measurements. Tests include all 512 directed graphs on three nodes and review recipe assertions. They do not run workers, render scenes, attest to visual quality or exercise publication.

The project checks on base `6e9e121` used the following commands with a temporary npm cache. The frontend had zero Svelte diagnostics (7.166 s), 459 passing tests (14.352 s) and a successful build (2.392 s) with chunk-size and ineffective dynamic-import warnings. The full offline library test stopped after 0.081 s because `axum` was uncached. GTK, WebKitGTK and Vulkan development packages were also missing.

```sh
time npm ci --no-audit --no-fund --cache /workspace/indenex/council/src-tauri/target/t193/npm --fetch-retries=1
export npm_config_offline=true npm_config_cache=/workspace/indenex/council/src-tauri/target/t193/npm
time npx svelte-check --threshold error
time npm test
time npm run build
cd src-tauri && time cargo test --lib --locked --offline
```
