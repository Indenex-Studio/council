# Council blocked after an interrupted restore

**Keep Council closed. Leave `restore-incomplete` in place.** It blocks startup
before settings load and before the database opens. It can remain even after
all files moved. Restarting to check, bypassing the guard or retrying sync
could replay work.

## Locate and preserve both generations

Use the environment that launched Council. On Linux, **D** is
`$XDG_DATA_HOME/council` (default `~/.local/share/council`) and **C** is
`$XDG_CONFIG_HOME/council` (default `~/.config/council`).

1. Read `D/restore-incomplete` as plain text. Never execute its contents.
   Stop if it is unreadable, a symlink, or lists unexpected paths outside D
   or C. Directory names for both stages are random.
2. With all writers stopped, preserve both roots, including hidden files,
   in a new private offline location outside either root. Keep paths and
   generations separate. Preserve each SQLite file with any matching
   `-wal`, `-shm` and `-journal` files. Never detach or mix sidecars.
   Keep originals untouched and inspect disposable duplicates only.

| Location or marker field | What may be there |
| --- | --- |
| Live paths | `D/council.db`, `C/settings.toml`, `D/backup/state.json`, `D/artifacts/` and `D/projects/<id>/{files,visuals,artifacts}/` may belong to different generations. |
| Previous data | `D/before-restore-<time>/` or `D/before-sync/`. Look for `council.db`, `settings.toml`, `state.json` and moved media. |
| Data stage under D | `previous/` may still hold the prior copies. `previous-sync/` holds an older sync copy. Also check `recovery.txt`, `incoming.db`, `incoming-state.json` and `consumed/`. |
| Settings stage under C | `previous.toml` and `incoming.toml` may have moved already. |
| Pending checkout | `D/restore-pending/` moves to `consumed/` in the data stage. Check for `council.db`, `settings.toml`, `data/` media, `.from` and optional `.sync` and `.msg`. |

## Verify before any recovery decision

- Inventory both sets. Compare file hashes and project IDs. For incoming
  data, compare the checkout's valid commit in `.from` with state JSON
  `base`. Timestamps or a matching base alone cannot establish consistency.
- On a **sidecar-free duplicate** of the prepared incoming database, use
  read-only SQLite. Expect `ok` and three zeros for this version.

  ```sql
  PRAGMA integrity_check;
  SELECT count(*) FROM auto_merge_consent;
  SELECT count(*) FROM auto_merge_draft;
  SELECT count(*) FROM threads WHERE cloud=1 AND status='queued';
  ```

- **Stop for manual recovery** on sidecars, missing tables, failed checks,
  ambiguous files or uncertain delivery. Keep raw checkouts and prior
  databases out of service. They can contain revoked consent or spent
  tickets that appear unused. Local queues can survive sanitation.
  Never reset attempts, requeue workers or infer delivery from these checks.

Hand the owner a private inventory and check results without secrets.
Before resuming, a maintainer must reconcile one complete generation,
confirm no pending checkout can auto-apply, and account for queued work.
Keep the marker and both copies until that review is complete.

Source checked at `fd76e125` in `src-tauri/src/` against `paths.rs`, `lib.rs`,
`backup.rs`, `backup/restore.rs`, `store/auto_merge.rs` and `store/projects.rs`.
