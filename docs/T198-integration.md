# T198 auto-merge integration

**Open gate for T208.** The combined build must preserve T208's migrations 23
and 24, including the T191 recovery guard. Append the enrollment migration
after those steps. This branch neither integrates T191 nor reserves a migration
number. Its tests alone cannot clear the combined review gate.

## Database shape on this branch

The numbered migrations end at 22. For standalone testing, the end of
`store/schema.rs::migrate` calls `store::auto_merge::ensure_schema(&tx)` on
every open. The helper accepts a SQLite connection or transaction, creates
missing objects idempotently and leaves transaction control and
`PRAGMA user_version` to its caller. Replace the standalone call with the
combined migration. Keep the call inside the migration transaction, before
advancing the version. The helper assumes the existing projects and threads
schema and does not repair incompatible definitions.

* `auto_merge_consent` maps a project primary key to a unique opt-in epoch.
  No row means off. Project deletion or a change of repository, checkout
  path or base revokes the epoch via cascade or `reset_auto_merge`.
* `auto_merge_draft` has a worker primary key, epoch, PR URL, SHA, review
  item ID, nullable visual sign-off item ID and one-shot `attempted` bit.
  Foreign keys cascade on worker or consent deletion. A consumed ticket
  must never become pending again through an upgrade or retry.
* Export and the shared restore/sync staging path clear both tables in the
  copy. Preserve this even for old snapshots. Do not import authority from
  project JSON, backups, historical PRs or timeline text.

## Upgrade and review checks still required

1. Exercise clean installs, base v22, standalone v22 with enrollment tables,
   the earlier T198 v23 with enrollment tables, T191 v23 without them and
   T208 v24. Identify existing objects and review metadata independently of
   the version number. Preserve T208's recovery for missing T191 state and
   verify reopen, rollback and repeat migration. A v23 marker alone cannot
   establish either schema. The standalone tests simulate the marker and
   enrollment table shapes only.
2. Preserve T191's independent-provider and critical-review requirements at
   initial capture, owner confirmation, publication and final enrollment.
   Bind all required verdict identities to the confirmed worker, provider,
   branch and exact current SHA. Preserve relevant visual sign-off, destination,
   base and reservation checks. Revalidate the current verdicts and the
   confirmed identities in the same immediate transaction that consumes the
   ticket. Reject missing, superseded, invalidated or same-provider evidence
   even when the SHA is unchanged. Expire any older pending ticket that
   cannot prove the full binding. Never attach newer verdicts retroactively.
3. Verify ordinary reviewed draft publication with opt-in off and no enrollment
   traffic. With opt-in on, test replacement of each required verdict between
   confirmation and claim, including same-SHA replacements. Use fake transports
   and confirm a rejected claim sends no mutation.
