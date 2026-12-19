# Managed Firefox reads

Use a trusted local stdio MCP server in Shared tools. Council reserves the names
`firefox`, `claude-in-firefox`, `firefox-bridge` and `firefox-mcp` (case insensitive,
underscores also accepted). Enable one for the project and include the site in
Allowed websites. Use an absolute executable path. For Node or Python, pass
the installed script's absolute path as the first argument. Keep the installation
outside worker-writable directories. The process runs from `/` with only HOME
and a fixed PATH. Environment overrides, HTTP servers and shell wrappers are
unsupported. Arguments appear in the decision card, so keep secrets out of them.

Council removes these servers from shared CLI launches. Codex disables matching
servers discovered in its configuration. Claude runs with strict MCP configuration
when a reserved server is configured, which also disables account connectors.
A server configured under another name remains a regular shared tool.

## Codex isolation

On each worker launch Council runs the CLI's feature and MCP list commands
in the worker's directory with its account environment. For a default account,
Council removes CODEX_HOME. Device launches use the device's default account
and working directory through Council Node. No discovery cache or direct
credential-file access is used. Only server names and enabled flags are
parsed from the MCP list.

Council runs both list commands again with the worker's disable flags applied.
The feature names must match across both passes. Every feature Council disabled
must explicitly report false. Missing, ambiguous or ignored results block launch.
This verifies CLI-reported settings at startup. Before
sending queued work, it asks the new or resumed app-server thread for
`mcpServerStatus/list`. The reply must fit one page (limit 100), contain only
expected servers, and include Council when its helper is configured. This is
a startup check, not continuous monitoring. Older CLI versions, unsupported
names, failed discovery, incomplete replies and refused overrides can block
launch. Council never removes a rejected disable flag to retry.

Council registers the worker before the first discovery probe on every launch
and resume. Stop and Interrupt cancel discovery, spawn retries and session
verification, discarding queued prompts. Once verified, Council checks commands
before each queued prompt. Interrupt clears pending prompts and leaves the
verified session available.

Discovery probes and worker launchers share a local process group guard.
On Linux it observes launcher exit with `waitid(WNOWAIT)`, leaving the
leader unreaped until after group teardown. This keeps the group number
reserved even if a descendant closes every pipe. Council kills the group
and reaps its launcher on normal exit, cancellation, timeout and isolation
failure. This cannot guarantee termination of detached processes or
processes on a remote device.

Worker and discovery loops watch launcher exit independently of pipe EOF.
After exit Council stops the remaining group and allows up to 500 ms to
drain buffered stdout. The stderr reader has a separate 500 ms teardown
limit. Late output beyond these limits can be lost.

Council also checks the unreaped launcher directly before dequeuing a Codex
prompt and on every stdin write attempt, including retries after a full pipe.
The check and the kernel write are separate operations. A launcher can still
exit between them. Zero-byte failures count as unsent. A partial write has
uncertain delivery and is never automatically replayed.

Only one `turn/start` may be outstanding. An Interrupt during that request
waits for its reply or the session's `turn/started` event. Council sends one
`turn/interrupt` for that ID and holds new work until completion. A refused
start clears the interrupt. This relies on a dedicated app-server session
with unique turn IDs. If the server never returns an ID or completion, use
Stop to end the worker.

Council reads ready completion frames before sending queued work. It tracks
one steer request at a time. An explicit JSON-RPC rejection (invalid request,
unknown method or invalid parameters) puts that message first in line for
a new turn once the previous turn completes. Stop and Interrupt clear pending
retries. Council remembers each steer request ID and its outcome for the
session. Identical replies have no further effect. Conflicting replies in
either order mark delivery uncertain and cancel any pending retry for that
ID. A contradiction received after a retry has already been sent cannot
undo that write. An internal error or missing confirmation after 10 seconds
produces a delivery warning without replaying the message.
Council checks the deadline before processing buffered replies too. A late
rejection cannot put an expired steer back on the queue.

Council delays idle status and supervisor completion until
the queue drains and outstanding turns and steer requests settle. If the
output stream closes with work pending, the worker fails with a timeline
warning. Both Claude and Codex check for pipe hangup before dispatch and
again during writes. While stdin is blocked, a timer rechecks stdout every
10 ms so EOF can end the session even when the launcher stays alive.
Council counts unsent messages separately from uncertain deliveries.
This includes accepted follow-ups during discovery, account validation,
process spawn, initialization and inventory verification. Cancellation
also reports the count of discarded prompts.
Stop or Interrupt during a blocked prompt write closes the session. A
partial JSON frame cannot safely be followed by an interrupt command.
Council counts a zero-byte write as unsent and a partial write as uncertain.
It reports the remaining queue separately and never retries a partial frame.
Check the thread before manually resending anything.

Local Claude workers send one user prompt at a time because Claude can
combine overlapping prompts in a single result. Follow-ups wait for the
active turn's terminal result. Approval answers, Interrupt and Stop bypass
the prompt queue. If the CLI stays connected without returning a result,
the queue waits until the turn ends or the user cancels it. On EOF, only
the active or partially written prompt can be uncertain. Council reports
the unsent queue separately and never automatically replays it.

Startup and turn completion use the same idle check. Council waits for the
active prompt and accepted queue to clear before notifying the supervisor
of idle. A rejected Claude usage limit seals the queue immediately. Council
allows up to 250 ms for a final result and another 250 ms for process exit
before killing the owned group. It reaps the launcher and unregisters the
worker before notifying the supervisor of `usage_limit`. A missing result
leaves delivery uncertain.

## Local worker scratch

Each local worker launch and its Codex discovery probes get separate
private tmpfs mounts at `/var/tmp`, mode 0700. Council sets `TMPDIR`, `TMP`
and `TEMP` inside the child. The mount lasts for the namespace lifetime,
including follow-ups and descendants. Linux frees it after the last user
exits. No status transition traverses, modifies or removes legacy
`.council-tmp` entries, even when a worker replaces the root.

The launcher requires a non-root account, unprivileged Linux user and
mount namespaces, and a separate `/var/tmp` outside the program and working
directory. Before each probe and launch attempt, Council resolves any
explicitly configured account directory and passes its resolved path to
the CLI. A missing directory or a configured or resolved path under
`/var/tmp` blocks launch before mounting. Default accounts keep the CLI's
normal environment selection. The child sets up the mount
before exec to preserve process-group leadership and pipe EOF detection.
When integrating T15, retain one private mount per process launch and
preserve its workspace identity checks. Remote execution is unchanged.

## Worker interface

Only a local worker can request a read. The first call opens a Council decision.
For example, call `firefox_read` with

```json
{"tab_id":74,"domain":"app.example.org","operation":"get_text"}
```

The same approval covers `read_page` for that exact tab and HTTPS host. Council
rejects extra arguments. No arbitrary RPC, text input, navigation, JavaScript
or tab creation is exposed. Call `firefox_revoke` with `{}` to end the grant.
Changing scope drops the previous grant. Repeat the new request for approval.

## Bridge contract and policy hooks

The bridge must support newline-delimited JSON-RPC, MCP initialization and a
single-page `tools/list` including all three tools. Council calls
`tabs_context_mcp` with `{"createIfEmpty":false}` and expects
`{"tabs":[{"id":74,"url":"https://app.example.org/"}]}` in structuredContent
or JSON text. It also accepts tabId in place of id. Reads take `{"tabId":74}`
and must return text content. Unexpected frames, catalog changes, missing tab
metadata and non-text reads fail closed.

Council checks the browser-reported URL before and after each read and discards
results on a mismatch. These snapshots cannot detect a navigation away and back
between checks. Use a trusted bridge that binds reads to the intended document
when concurrent navigation is possible.

The authenticated MCP route owns one slot per token. Extend
`mcp::managed::Policy::resolve` for additional policy inputs. Policy writers call
`Grants::revoke_managed(Some(project_id))` or `revoke_managed(None)` for global
changes. Interrupt uses `revoke_managed_thread`. Stop and worker exit use
`revoke_thread`, which also closes the token. Grants expire after 15 minutes
and never survive a process restart. No decision authorizes terminal writes.

Run `cargo test --lib managed` and `cargo test --lib t74` from src-tauri.
The fixture uses Python 3 and an in-memory database without a live browser.

## T74 regression coverage

Run `cargo test --lib t74`. Each row below lists test names with the common
`t74_` prefix omitted. Counts come from decision records in the fixture's
in-memory database. A rejected change leaves the cumulative count at one
prompt and one Allow. The next successful fresh read brings both totals to
two and returns the new process's first result.

| Test names | Expected decisions and outcome |
| --- | --- |
| `five_reads_one_decision_same_process_then_revoke` | One Allow covers five reads across both operations. A separate token gets one Deny. After revocation the original token needs a fresh Allow. Total of three prompts and two Allows. Thread teardown rejects the old token. |
| `same_pid_process_replacement`, `process_exit`, `replaced_executable_at_same_path` | Each rejects the changed process or file, then requires a fresh Allow. |
| `running_argv_change`, `running_cwd_change`, `running_security_context_change` | Each rejects a change after read one, then requires a fresh Allow. The security fixture changes its own umask. |
| `requested_tab_domain_argv_and_session_changes`, `changed_bridge_tab`, `conflicting_tab_ids`, `changed_bridge_domain`, `changed_tool_catalog` | Each rejects a scope or bridge change, then requires a fresh Allow. The changed hostname is another allowed host. |
| `expiry_requires_new_approval`, `explicit_and_policy_revocation` | Two prompts and two Allows per case, one before expiry or revocation and one on the next read. The expiry test advances Tokio time by 15 minutes. |
| `raw_terminal_input_never_authorized`, `terminal_input_never_inherits_routine_or_read_permissions` | Malformed reads create zero prompts or grants. After a valid read they revoke the grant. Terminal writes cannot inherit a grant, routine approval or a remembered answer. A user can still approve an individual CLI request. |

Additional T74 cases exercise Codex isolation without live accounts or devices.

- `account_scoped_discovery_same_executable_and_refresh` and
  `probe_uses_launch_account_and_remote_default_without_forwarding` check
  default and custom accounts, changes between launches and the device plan.
- `failed_discovery_or_unverified_disables_block_launch` and
  `refused_override_never_retries_unprotected` check discovery failure, drift,
  ignored overrides and exactly one protected app-server launch on refusal.
- `app_server_session_must_confirm_isolation_before_first_turn` and
  `verified_session_accepts_known_servers_and_rejects_disabled_or_reserved`
  check the actual thread's inventory and prevent work on a failed check.

T52 review regressions also run with the T74 filter.

- `unreadable_or_unknown_security_labels_cannot_establish_identity` checks
  repeated read failures and empty or unknown labels.
- `effective_feature_disables_require_explicit_false` checks ignored flags,
  verification errors, missing or duplicate rows, added features and bad values.
- Stop and Interrupt each run during a withheld inventory response and again
  at the dispatch boundary. The fixture drains stdin to EOF and records zero
  `turn/start` and `turn/steer` requests in all four cases.

T64 regressions use the same filter.

- `stop_cancels_each_discovery_probe_and_resume` and
  `interrupt_cancels_each_discovery_probe_and_resume` block each of the four
  probes in turn, on both initial launch and resume. No app-server starts.
- `pending_interrupt_matches_delayed_start_response_only_once` and
  `pending_interrupt_matches_delayed_started_event_only_once` verify two
  Interrupt commands produce one RPC for the first turn and none for the next.
  `failed_start_drops_pending_interrupt_before_next_turn` expects zero RPCs
  to interrupt either turn.
- `feature_rows_have_exactly_one_unambiguous_state` requires a known stage
  and exactly one boolean. The effective-feature fixture also rejects
  `apps stable true false` during verification.

T83 regressions also run with the T74 filter.

- `discovery_group_stop_interrupt_timeout_reap_child_and_grandchild` checks
  launcher reaping, grandchild termination and disappearance of the process
  group. The isolated Linux test process adopts the orphan for inspection.
- `consecutive_start_and_completion_preserve_queued_prompts_in_order` sends
  both frames in one write and checks three starts with no steer.
- `rejected_steer_retries_once_before_or_after_completion` checks both reply
  orders and duplicate replies. `interrupt_cancels_pending_steer_and_queued_retry`
  checks cancellation on both sides of rejection.
- `accepted_or_ambiguous_steer_never_replays` covers success, mixed replies,
  internal errors and timeout.

T97 extends the process-tree test above with closed descriptors, failed
initialization, invalid session inventory and a refused override. Two more
T74 tests check the worker lifecycle.

- `completion_then_eof_reports_unsent_and_uncertain_without_replay` checks
  completion followed by EOF with a queued message and with an unanswered
  steer. The fixture drains stdin and checks for zero replays.
- `idle_scratch_and_supervisor_wait_for_queue_and_steer_reply` holds the
  next turn or the steer acknowledgement. It checks the scratch file and
  supervisor channel before releasing the fixture and verifies one final
  idle event with the legacy sentinel intact.

T111 adds the following T74 regressions and extends the discovery process-tree
fixture to cover a descendant retaining stdout after a successful probe.

- `exited_launcher_drains_final_frames_and_kills_stdout_holder` checks the
  local app-server and cloud follower with fake launchers. Both retain the
  final message and reap the launcher while a descendant holds stdout.
- `stop_cancels_full_pipe_start_and_steer_without_replay` measures a full
  stdin pipe before Stop. Both cases report one uncertain delivery and one
  unsent message.
- `eof_during_initialization_and_verification_counts_all_unsent` closes the
  stream at each startup stage. Both failures preserve the cause, report
  three unsent messages and dispatch zero prompts.

T121 adds three T74 cases.

- `exited_launcher_blocks_queued_start_and_steer_before_next_poll` waits for
  the launcher to exit inside a frame callback, with both pipes inherited.
  The queued prompt stays unsent for both a new turn and a steer.
- `startup_failures_count_accepted_followups_exactly_once` accepts two
  follow-ups during discovery. Discovery, account and spawn failures each
  report all three unsent prompts once. The cancellation tests also check
  counts during discovery, verification and dispatch.
- `continuously_ready_stdout_cannot_replay_overdue_steer` advances virtual
  time while processing a single burst of frames. The late rejection causes
  no replay and the next prompt starts normally.

T135 adds three T74 cases.

- `conflicting_steer_replies_in_either_order_cancel_only_the_retry` checks
  both reply orders before completion. A duplicate reply cannot restore a
  cancelled retry. Each case emits one warning and sends the next prompt once.
- `launcher_exit_during_partial_write_kills_stdin_holder_without_replay`
  fills the pipe during a start and a steer. The launcher exits with its
  descendant holding stdin. Each case checks teardown within two seconds,
  one uncertain delivery and one unsent follow-up.
- `claude_eof_reports_accepted_unsent_followups_without_replay` closes
  stdout while leaving stdin open. Two accepted follow-ups produce a single
  warning and no further writes.

T148 and T157 use offline Claude fixtures in T74.

- `claude_stdout_eof_aborts_partial_write_with_live_launcher` checks that
  closing stdout with a full stdin pipe triggers teardown within two seconds.
  The warning identifies one uncertain delivery and one unsent follow-up.
- `claude_first_result_does_not_finish_outstanding_followups_on_eof` checks
  that EOF after the second write leaves one uncertain delivery and one
  unsent follow-up. There is no idle event, scratch cleanup or replay.
- `claude_final_result_publishes_one_idle_and_preserves_legacy_scratch` checks normal
  serial dispatch and a single idle notification after three results.
- `claude_terminal_limit_supersedes_deferred_idle_and_seals_queue` tests
  a limit immediately behind success and a limit on the next turn.
- `claude_startup_followup_prevents_initial_idle` and
  `claude_empty_startup_publishes_one_idle_without_dispatch` check both
  startup paths with no initial brief.
- `claude_control_frames_bypass_queued_prompts` verifies denial, Interrupt
  and Stop while two follow-ups wait.

T169 adds four T74 regressions.

- `private_scratch_never_walks_existing_or_substituted_roots` checks fresh
  private mounts, a pre-existing symlink, a root swapped after launch and
  intact synthetic sentinels through idle, stop and done.
- `claude_rejection_without_result_reaps_before_notifying_supervisor`
  holds stdout open without a final result and checks teardown order,
  the delivery warning and the unsent count.
- `claude_interrupt_aborts_partial_write_without_replay` and
  `interrupt_cancels_full_pipe_start_and_steer_without_replay` interrupt
  full pipes with a queued follow-up and verify a single launch and no replay.

On Linux Council opens the child's procfs maps handle once before the first
RPC. The handle refers to the original address space. Council rewinds and
checks the handle before and after each RPC. If the address space disappears
on exit or exec, the old handle stops yielding data. A missing or unreadable
handle blocks the request. Council never reopens it to renew a grant. This
requires a trusted, standalone Linux bridge with its own address space and
readable procfs, including a nonempty security label in `attr/current` on
every check. No stack address or address randomization is involved.
