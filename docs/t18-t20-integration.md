# Integrating T18 with T20

This is a checklist for the combined branch. T18 alone uses the following schema after the common version 15.

| T18 version | Worker state |
| --- | --- |
| 16–17 | Nullable source commit `start_sha` and source branch `start_branch` |
| 18 | `dispatch_attempted` and cleanup of premature startup timestamps |
| 19 | `cloud_attempt` and conservative handling of pre-upgrade cloud sends |
| 20 | Nullable Council-side owner for device setup, local workers and cloud followers `local_launch` |

## Migration

T20 also uses versions 16–18. Inventory both schemas before numbering the combined migrations. For databases already upgraded by either branch, inspect the columns and migration history before applying missing changes. A matching SQLite user version alone cannot identify the schema. Preserve existing pins, sessions, dispatch evidence and T20 ownership records. Keep unknown pins null. Run each backfill once so a newly created empty session cannot turn a definitely unsent task into an uncertain send on the next startup.

Test upgrades from version 15 and both branch schemas, then reopen each database. Check pending queues, established sessions, uncertain sends and conflicting receipts.

## Dispatch and receipts

- Use T20's immutable branch owner and validated destination for every reservation, including explicit retries. Keep T18's source pins separate from the delivery destination.
- Map T18's attempt counter and dispatch flag into T20's durable phases in one transaction before sending. Reject stale attempts and completed workers. Clearing a process owner on restart must preserve evidence of a possible send.
- Restore the original task only for definitely unsent work. An empty local Codex session can precede the first send. An uncertain cloud send requires informed retry with valid pins and destination checks.
- Match receipts to the winning attempt and backend. Preserve T20's quarantine for conflicting session IDs, including late responses. Only Codex sessions qualify for Codex retry confirmation. Route Claude sessions to manual recovery.
- Exercise simultaneous starts, Mark Done during preparation, restart before and after the send boundary, changed destinations and conflicting receipts with offline fixtures.
