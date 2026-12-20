# Cloud launch and recovery compatibility

T191 `799ae651`, T186 `90d40cb9` and T198 `66b0e94f` share migrations
1–22 from Studio `7c9a347`. The combined build preserves T191's launch
migration at 23 and reconciles all three layouts at 24. Opening a migrated
database with an earlier build is outside the tested upgrade path.

## Synthetic database matrix

The store tests open each file twice and check the saved rows after both opens.

| Input | Expected result at version 24 |
| --- | --- |
| Studio v22 | Add `cloud_monitor`. Convert only proven unsent Codex launches. Quarantine ambiguous history. |
| T191 v23 | Add the monitor column. Preserve pending Claude and Codex reservations, environments, briefs, task attempts, subscription and run evidence. |
| T186 v23 | Keep existing monitor JSON and timeline order. Apply the missing launch conversion and veto prior runs. |
| T198 v23 | Add the monitor column and apply the missing launch conversion. A saved draft blocks first launch. Preserve consent, pending and attempted drafts, and the reset trigger. |
| Standalone v20 | A monitor without `reserved_repo` identifies the missing ownership migration. Apply migrations from 20 and keep the monitor. |
| Interrupted v21 or v22 | Retain the existing monitor and complete the remaining sign-off and launch migrations. |
| Interrupted v24 | An injected SQLite error rolls back the column or queue changes and leaves version 23 intact. The next open retries safely. |

A legacy launch requires generation zero, an existing start stamp and a
complete reservation. A receipt, provider event, assistant or tool output,
prior orchestration run, monitor or cloud follow-up contradicts an unsent
launch. A native T191 reservation can still be pending without a start stamp.

The combined build leaves T198 data inert. It never enrolls a draft or
uses stored consent as publication approval. A future auto-merge integration
must address those records separately. T191's critical publication gate
still requires two independent, current passing reviews for the same commit.

## Dispatch and recovery

- `queue_cloud_launch` saves the reservation and initial brief together.
  Only the winner of `claim_cloud_queue` may dispatch. The first Codex
  registration consumes creation permission in the generation transaction.
- `enqueue_codex_followup` saves a user timeline row for the pinned session,
  account and environment. Recovery checks the current registered generation
  and the oldest unresolved row. A replacement monitor pauses unsent rows
  and marks an in-flight row uncertain. Acknowledging uncertainty sends nothing.
- Passive restore keeps the original model evidence and needs no launcher
  clone. An explicit follow-up can prepare the repository and base-specific
  launcher. Each attempt rechecks the planner and verifies routing, origin,
  reservation, generation, session and queue claim before spawning.
- The worker retries only an explicit busy rejection, up to three times.
  A lost stream leaves delivery uncertain. A conflicting receipt disables
  reconnect. Claude web refresh and delivery remain separate.
- Remote exposes `thread_cloud_recover` with the item ID, expected state
  and generation. Orchestration controls remain desktop-only.

## Offline regression checks

Use a temporary directory on RAM or the approved Council scratch volume
for `TMPDIR`. With Rust dependencies cached, run from the repository root.

```sh
python3 -B scripts/orchestration-offline.py
cargo test --offline --manifest-path src-tauri/target/core/Cargo.toml --lib -- \
  store::schema store::projects projects::tests::dispatch_tests projects::tests::cloud_ \
  projects::tests::five_cloud projects::tests::codex_conflict projects::tests::codex_generation \
  projects::tests::interrupted_cloud projects::tests::confirmed_codex projects::tests::read_only_cloud \
  projects::tests::combined_cloud projects::tests::claude_cloud projects::tests::branch_ownership \
  projects::tests::delayed_conflicting projects::tests::failed_launcher projects::tests::publication_tests \
  projects::worker projects::heartbeat \
  orchestration backends::claude backends::codex mcp::tools::tests::tool_sets_per_owner --test-threads=3
python3 -B scripts/gen-remote-dispatch.py --check
npx svelte-check --threshold error
npm test
npm run build
```

The fake executables record invocations. Tests race independent SQLite
connections, interrupt a claimed message, change a route after a claim,
retarget a repository during a turn, and restore five monitors twice
without a check-in. The headless harness excludes the native desktop runtime.
