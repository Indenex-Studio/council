# T228 integration for T208

The [backend delta](https://github.com/Indenex-Studio/council/compare/5ce227210d73a109c13d00a81e1fb88f7a355be3...4f28490c3085f63d8bc5f1e30030fc80c2de167a.diff) starts at Studio T208 `5ce227210d73a109c13d00a81e1fb88f7a355be3` and ends at `4f28490c3085f63d8bc5f1e30030fc80c2de167a`. It includes eight backend and test files. This note is separate.

Studio main was `c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34` at verification. It shares base `5e27a567649e5e0b0af1f81963b48d8fab366190` with T208. T186 `90d40cb96e103a3b7bab4b297ae8224af2c76e30` is already an ancestor of T208. Apply the delta once to T208 or its reconstructed PR #4 candidate. Applying it directly to main would omit the T208 recovery and routing code.

## Reproduce the patch

Use the pinned commits to regenerate the full-index patch. The SHA-256 below applies to this Git output. A web comparison can abbreviate object IDs.

```sh
git diff --full-index --output=council-t228-on-t208.patch 5ce227210d73a109c13d00a81e1fb88f7a355be3 4f28490c3085f63d8bc5f1e30030fc80c2de167a -- src-tauri
sha256sum council-t228-on-t208.patch
```

| Input or result | Verified identifier |
| --- | --- |
| Incremental patch SHA-256 | `6d0947a7933da69e35d7dfa85f6800311c6af9ac94ee668f7b1f65803efcb124` |
| T208 with backend delta, including unchanged fixture files | `466d3e8b24803a705e1c7cc17745f23fb354a933` |
| Original portable candidate tree | `385db68ae4b73be71bec5010d9935b480f521e1c` |
| Portable candidate with backend delta, excluding fixture files and this note | `87885c55e05a6bab7c448447132790844af53701` |

For the combined source, follow the [portable fixture](../scripts/verification/integration-candidate/README.md) through its original tree check. In that same isolated index, apply the incremental patch with `git apply --cached --whitespace=error-all` and its path. Compare `git write-tree` to the final row before exporting. Keep the original manifest, patch, selectors and README unchanged.

## Evidence and recovery

- The [recorded CLI contract](cli-notes.md#cloud-verified-2026-12-18-codex-cli-01780-claude-code-2x) has no passive status, watch or replay. An omitted resume prompt reads stdin. Restoring a Codex monitor makes no provider request, sends no check-in and never launches a replacement task.
- Worker snapshots expose `thread.cloud_status`. Monitor and status events carry `cloud_status`. MCP exposes the same fields on `spawn_worker`, `list_workers` and `read_worker`. Thread status, registration and MCP `local_status` describe Council. Queued and user-marked done states retain their lifecycle labels. History-only workers stay stopped with unknown provider status.
- `passive_reconciliation` is `unsupported`. `connectivity` becomes `confirmed` only on a fresh turn or item from a signed-in CLI stream with a matching task receipt and current generation, account and environment. A dropped, closed, replaced or expired stream has unknown connectivity. A recorded terminal outcome describes the earlier turn.
- `provider_status` distinguishes `live`, `busy_at_last_attempt`, `stale` and `unknown`. A busy rejection records `busy_age_minutes` separately. Only a new identified item phase advances provider progress. IDs can repeat on a different explicit turn. A receipt, turn start, local check, busy rejection or duplicate never clears the silence warning.
- `provider_progress_age_minutes` stays null without an observed item. `inactivity_age_minutes` uses the saved progress time, or the earliest valid launch or observation baseline when only local history exists. An unknown baseline stays null. The 45-minute warning is durable. The heartbeat does not issue a second local stall alert.
- Existing v24 monitor JSON is read without a schema bump. The writable monitor claim persists the corrected baseline and detaches the old generation atomically. Read-only history stays inert. Conflicting receipts block attribution and recovery. The [T208 restrictions](codex-queue-pr2.md) on launch claims, planner admission, account and model binding, coverage, Stop, FIFO delivery, review and publication still apply. Only an unambiguous busy rejection of an explicit follow-up permits the existing bounded retries. Uncertain rows require explicit resolution.

## Offline verification

In-memory SQLite checks used the repository migrations and production SQL for two reopens, eight editable workers, three historical workers, 65-minute timestamps, conflicting receipts, destination and generation guards and interrupted FIFO rows. The fake shell passed syntax checking. All 54 backend hunks matched the portable candidate, and both patch orders produced the same combined source tree. Git whitespace and reverse-application checks passed.

The cloud checkout had no cached Rust compiler or Cargo. These Rust tests still need execution in the cached T208 offline harness. Keep the original fixture selectors and the separate send-ID regression alongside these exact libtest names.

```text
store::projects::tests::cloud_clock_survives_local_reconciliation_without_inventing_progress
store::projects::tests::cloud_connectivity_needs_fresh_current_stream_evidence
projects::worker::registry_tests::cloud_stream_requires_receipt_and_only_new_items_end_silence
projects::heartbeat::tests::cloud_silence_separates_busy_rejection_and_local_observation
projects::tests::dispatch_tests::codex_recovery_two_reopens_keep_seven_silent_workers_and_one_recent_item
projects::tests::dispatch_tests::codex_recovery_ambiguous_responses_never_dispatch_twice
projects::tests::dispatch_tests::codex_recovery_conflicting_archive_blocks_saved_monitor_and_claim
projects::tests::five_cloud_monitors_keep_provider_age_across_restarts
```
