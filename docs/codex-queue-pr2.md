# Codex queue integration with Studio PR #2

Tested in a disposable copy of PR #2 at `fea4a0bff676c0bb14a10e5948336dfd77bbdfa4`
with the Codex queue from `38ca15751c154bd9cd6f3ba0b6bb1eddd9575b96`.
The common Studio base was `6e9e121435fa98126f341ca1e4dcf2f07d52d0b8`.
The standalone branch still ends at migration 20. These changes apply to the combined tree.

## Upgrade paths

Keep PR #2 migrations 20–22 intact. Append `ALTER TABLE threads ADD COLUMN cloud_monitor TEXT;`
as migration 23. The queue uses existing user timeline rows and needs no additional migration.
Version 20 alone cannot identify the installed schema. The combined fixture used this migration loop
after reading `current` from `PRAGMA user_version`.

```rust
let has = |name: &str| conn.query_row(
    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads') WHERE name=?1)",
    [name], |r| r.get::<_, bool>(0),
);
let monitor = has("cloud_monitor")?;
let start = if current == 20 && monitor && !has("reserved_repo")? {
    19 // first missing entry is PR #2 migration 20
} else {
    current as usize
};
for (i, sql) in MIGRATIONS.iter().enumerate().skip(start) {
    let tx = conn.unchecked_transaction()?;
    if i != 22 || !monitor {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", (i + 1) as i64)?;
    tx.commit()?;
}
```

The fixture migrated 19, standalone 20, PR #2 versions 20–22, and interrupted upgrades at
21 and 22 with the monitor column already present. Each case ran twice, checked version 23
and the ownership, sign-off and monitor columns, and preserved existing monitor data.

## Dispatch and recovery

- Keep PR #2's `RunKind::CodexCloud { create }`, `begin_codex_run`, profile, destination and
  reservation checks. Use `create=true` only for the initial brief. Route existing-task prompts
  through the persisted queue and wake the registered generation with `send_for_generation`.
- Keep Claude web refresh and send paths intact. For Codex without a message, restore the local
  monitor with `create=false`. Compute `launcher_dir` with project ID, reserved repository and
  base. Remove the synthetic check-in fallback.
- In `cloud_turn`, after the local help check and the queue claim, use PR #2's
  `plan.spawn_checked` closure on every attempt. Re-read generation, profile, backend, account,
  environment and pinned session, then run `check_cloud_turn`. A pre-spawn rejection returns the
  row to pending and preserves the guard error. Never retry ambiguous delivery.
- On every thread receipt call `pin_codex_session` before setting the in-memory ID. Preserve
  quarantine on conflicting receipts. Never use the generic session field setter for cloud.
- Keep both providers' UI and MCP fields. Add the Codex monitor and oldest-message controls,
  retain Claude refresh and delivery actions, and regenerate Remote dispatch from the combined commands.

## Regression fixtures

The Codex fake keeps PR #2's conflicting receipt cases and the queue fake's busy, drop and
transport cases. Handle `exec resume --help` in the shared fake before logging or pausing calls.
Reserve the test branch and pin its environment before creation. Test capability failure before
session conflict because quarantine intentionally prevents subsequent registration.

For the retarget race, start a passive monitor and send the first message through the queue.
After the fake reaches its barrier, retarget the project. A queued turn and a busy retry must
fail the reservation guard. A dropped stream must remain uncertain with exactly one invocation.
The fixture also exercised stale generations, session pinning, Claude refresh, SQLite reopening,
FIFO recovery and duplicate recovery clicks. No provider task was used.
