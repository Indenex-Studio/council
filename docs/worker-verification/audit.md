# Studio Council lifecycle audit

**Observation on 2026-12-20 UTC.** The baseline is
[Studio main at 6100034d](https://github.com/Indenex-Studio/council/commit/6100034d5ae56d49ed46d9d32964db4b0dc84d05).
The later [v0.1.47 bump](https://github.com/Indenex-Studio/council/commit/5e27a567649e5e0b0af1f81963b48d8fab366190)
descends from it and changes only versions and locks. Paths below describe the baseline.
A successful worker turn, a passing Council review, a green Actions run and an
installed update each establish different facts.

## What runs and what is required

| Surface | Observed trigger and work | Authority and limits |
| --- | --- | --- |
| Studio Release | The sole [checked-in workflow](../../.github/workflows/release.yml) runs on push of tags matching `v*`. One `linux` job with `contents: write`. No branch, PR, dispatch, schedule or merge queue trigger here. | **Required within that release job.** Normal step success gates tests, build, signing and publication in order. A tag need not be a semantic version or point at reviewed main for this trigger to match. No general PR test/build gate in this YAML. |
| Studio CodeQL | Actions workflow inventory showed both Release and `dynamic/github-code-scanning/codeql` active. Successful dynamic runs include [PR #3](https://github.com/Indenex-Studio/council/actions/runs/50578308954) and [Push on main](https://github.com/Indenex-Studio/council/actions/runs/50579438247). | **Observed, requirement unknown.** These are examples of dynamic events. Default setup returned HTTP 403. Languages, filters, schedule, alerts and blocking configuration remain unverified. Keep security analysis independent. |
| Studio main | Read-only `GET branches/main` at the baseline returned `protected=false`, status enforcement `off`, empty checks and contexts. `GET rules/branches/main` returned `[]`. | **No required status check visible** in those responses. Detailed `GET branches/main/protection` returned HTTP 403. No inference about inaccessible settings, other refs, future policy or permission to merge. |
| Worker / developer | [Local instructions](../../README.md), [npm scripts](../../package.json) and project brief cover npm clean install, Svelte checking, Vitest, Rust library tests, integration fixtures, dev preview and builds. | **Optional unless required by the brief or project.** This applies to the additional Svelte check, Vitest, integration tests and desktop sandbox exercise. Release requires its own install, tests and build. Real CLI tests are ignored by default and outside this pilot. Vite dev uses a mock backend. |
| Council draft | A reviewed current worker branch and applicable owner sign-off are checked by Council. [PR checks](../../src-tauri/src/github/mod.rs) report the head and status rollup, including pending, skipped/neutral and cancelled outcomes. | **Required by Council for its draft path.** The publication gate does not consume that rollup, enforce GitHub branch policy or authorize promotion. Direct Git/GitHub actions are outside the gate. |

### Build, distribution and installation

1. [release.sh](../../scripts/release.sh) checks the version shape, clean tree and local
   tag absence. It bumps app manifests and locks (offline Cargo update with check
   fallback, npm lock only), commits, tags and pushes HEAD and tag. This creates
   a new source identity. It does not prove previous checks cover that tag.
2. The job checks out on Ubuntu 24.04, installs native libraries, sets up Node 22
   with npm cache and stable Rust with a workspace cache, runs `npm ci`, then
   `cargo test --lib` in `src-tauri`, then `npx tauri build --no-bundle`.
   [Tauri](../../src-tauri/tauri.conf.json) invokes `npm run build` (Vite).
   Test and optimized build profiles differ. A cache hit proves neither outcome.
3. The workflow signs the Linux x86-64 executable, writes the signature and
   repository-specific download URL to `latest.json`, and publishes the outputs
   including icon via GitHub Releases. The workflow uses the triggering repository.
   There is no separate deploy, install smoke test or rollout confirmation in it.
4. [install.sh](../../scripts/install.sh) downloads binary and icon into the
   distrobox installation from `Indenex/council` without an explicit signature
   check in that script. The configured updater endpoint also names
   `Indenex/council`. The [installed app](../../src-tauri/src/updater.rs) checks at
   launch and every six hours when enabled, verifies updates through the plugin
   and auto-restarts at launch only when Council counts no running non-cloud
   workers. A Studio release alone does not establish delivery through that endpoint. The release owner
   needs to confirm any redirect or mirror separately. No installation was tested.

## Failure evidence and elapsed time

The coordinator's snapshot contained **56 runs** across two workflows, with
9 CodeQL successes and 46 Release successes plus 1 Release failure. These are
run counts, with no denominator for worker attempts, retries or defects.
Selected run, job and failed-test reads below provide detail. They do not
refresh the full history or add to the coordinator's counts.

| Run or interval | UTC date | Start | End | Elapsed (s) |
| --- | --- | --- | --- | ---: |
| [v0.1.10 failed](https://github.com/Indenex-Studio/council/actions/runs/50235603233) | 2026-12-18 | 05:53:04 | 05:55:11 | 127 |
| [linux](https://github.com/Indenex-Studio/council/actions/runs/50235603233/job/154935740729) | 2026-12-18 | 05:53:06 | 05:55:10 | 124 |
| Unit tests failed | 2026-12-18 | 05:53:41 | 05:55:09 | 88 |
| [v0.1.46 passed](https://github.com/Indenex-Studio/council/actions/runs/50543414880) | 2026-12-19 | 21:43:06 | 21:56:07 | 781 |
| [linux](https://github.com/Indenex-Studio/council/actions/runs/50543414880/job/155956141764) | 2026-12-19 | 21:43:09 | 21:56:06 | 777 |
| Unit tests passed | 2026-12-19 | 21:43:50 | 21:48:06 | 256 |
| Build passed | 2026-12-19 | 21:48:06 | 21:55:44 | 458 |
| CodeQL PR #3 | 2026-12-20 | 03:58:33 | 04:06:04 | 451 |
| CodeQL push on main | 2026-12-20 | 04:11:28 | 04:19:25 | 477 |

Run spans use `created_at` to `updated_at` (a proxy including service overhead).
Jobs and steps use `started_at` to `completed_at`. Intervals nest. Never sum
across levels. The 714 seconds of tests and build in one successful job include
compilation. They give no estimate of duplicate compute, CPU time, billing,
queue wait, worker latency or savings. The two CodeQL runs had distinct heads.

* **Release failure confirmed.** On [v0.1.10](https://github.com/Indenex-Studio/council/commit/7bf540498f81f3da850f396db2eaf5f85d25716d),
  attempt 1 failed in `backends::turn::tests::timeout_and_stderr_explanations`
  at `src/backends/turn.rs:273` starting a fake executable. The log showed
  `Text file busy` (OS error 26), 102 passed, 1 failed, 6 ignored. Build, sign
  and publish were skipped. The [follow-up fix](https://github.com/Indenex-Studio/council/commit/164ddf5beb433152cf957f768280a66a93c45325)
  added a bounded spawn retry. Current [spawn_checked](../../src-tauri/src/backends/mod.rs)
  rechecks before each attempt. This was a real failing gate even though the
  cause was transient. The later success is a different tag and run.
* **Deployment failure reported in history.** [The packaging fix](https://github.com/Indenex-Studio/council/commit/6d7c732f604054d9ac82310eb2c6de417b5cc507)
  records a blank AppImage window under Bazzite fontconfig. Council switched to
  a native executable using distrobox WebKit. Release success cannot prove UI health.
* **Worker failures reported in history.** [Sandbox startup](https://github.com/Indenex-Studio/council/commit/2b43ba0f026c866ec8dfe9a9b670007dc3715f68)
  broke on a writable Git root in the older sandbox. [Idle cleanup](https://github.com/Indenex-Studio/council/commit/c4a648da49c9217d145f985aa048f0c301f74893)
  deleted a directory the next turn needed. Neither incident establishes a
  frequency or an additional failed Actions run.

## Worker to draft at the baseline

| Stage and source | Observed behavior | Evidence gap |
| --- | --- | --- |
| [Brief](../../src-tauri/src/projects/coordinator.rs) and [start_thread](../../src-tauri/src/projects/mod.rs) | A worker gets a project, account, profile and task. Git work reserves a target and uses a worktree locally or on a device. Local work may queue at the worker cap. Scratch work can lack a branch. Cloud creation has its own path. | A requested check is intent. A branch reservation or a launch does not prove what tree ran. |
| [Loop](../../src-tauri/src/projects/worker.rs) and [status](../../src-tauri/src/projects/status.rs) | Generation and session checks protect dispatch. Tool output can be truncated. The supervisor receives status changes. Intentional interruption can end at idle. Done can be set manually. Local idle, done or stop can empty `.council-tmp`. | Timeline, summaries, temporary files and status intervals cannot certify results, duration or durable storage. |
| [Codex cloud](../../src-tauri/src/projects/cloud.rs) | A repo/base launcher starts or resumes a session. Busy turns retry. A lost stream can lead to a check-in. Stop detaches. Missing or conflicting session identity prevents safe continuation. Council looks up the reserved branch on GitHub. | Stream loss does not prove failure. A session identifies the task. A pushed SHA can be a checkpoint. Reconcile before retry. |
| [Claude web](../../src-tauri/src/projects/claude_cloud.rs) | Pins the launch base. Launch and follow-up receipts leave progress to the web session. Refresh checks the owned branch is ahead of that base. | `cloud_pending` or a verified branch does not establish completion. Confirm separately. No automatic relaunch on uncertainty. |
| [Heartbeat](../../src-tauri/src/projects/heartbeat.rs) and [restart handling](../../src-tauri/src/store/projects.rs) | Heartbeats report stalls, delivery gaps and follow-ups. An incomplete cloud dispatch can fail on restart and require manual reconciliation. Eligible interrupted workers can resume under the restart preference. | A notification, resumed session or renewed activity does not prove an attempt succeeded or grant permission to duplicate it. |
| [Reviewer instructions](../../src-tauri/src/projects/review.rs) and [GitHub reads](../../src-tauri/src/github/review.rs) | Use a separate local read-only reviewer. Cloud read-only is unsupported. Resolve both refs, compare immutable SHAs, follow pages and offsets, report gaps and reread both refs before a verdict. Local review inspects an immutable commit too. | Omitted patches, possible truncation at 300 files, oversized or binary files can leave review incomplete. Withhold a pass on unresolved gaps. |
| [record_review and open_pr](../../src-tauri/src/mcp/tools.rs) | Self-review is refused. A worker reviewer must be read-only. Council checks the full lowercase 40-character `expected_sha` against the current head and stores verdict, reviewer, branch and commit. MCP write confirmation follows the GitHub setting, enabled by default. | Base SHA freshness and complete inspection rely on the reviewer. The verdict does not bind an integration candidate, test inputs or check results. |
| [Publication gate](../../src-tauri/src/projects/publication.rs) and [transaction](../../src-tauri/src/store/projects.rs) | The exported gate requires the latest valid pass for this branch and head, a clean verified local destination or bound cloud session, and applicable [owner visual approval](../../src-tauri/src/store/signoff.rs) including final images. It rechecks reservation, generation and exact decisions even at the same SHA. | Local publication pushes the reviewed SHA. Cloud publication uses the pushed branch. Council verifies draft destination and head, rechecks the remote and records success transactionally. A remote write can race. Errors inside `publish_reviewed` invalidate the captured review. Inspect GitHub before retry. |

The explicit [module export](../../src-tauri/src/projects/mod.rs) selects
`publication::review_gate` despite the same name in the review module.
The existing [review fixtures](../../src-tauri/src/projects/review_tests.rs)
and [publication tests](../../src-tauri/src/projects/tests/publication_tests.rs)
cover review reads, visual decisions, retargeting and same-SHA supersession.
They were inspected only. This documentation pilot did not run Rust tests.
