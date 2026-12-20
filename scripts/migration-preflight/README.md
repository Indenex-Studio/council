# Council migration preflight

Before integrating branches, compare their pinned versions of
`src-tauri/src/store/schema.rs`. Council sets SQLite `user_version` to the
one-based position in `MIGRATIONS`. At Studio `7c9a347` there are 22 entries.
Three branches appending different SQL would all claim v23, even if their
comments assigned different numbers.

Run from the local repository with Python 3.8+ and Git supporting
`--no-lazy-fetch`. Give one common base and at least two distinct candidate
commits. Use full local commit IDs and unique owner labels such as task IDs.
The labels come from the caller. The tool compares snapshots without checking
Git ancestry. The following example uses the historical v23 pins identified
in T234's `docs/codex-queue-pr2.md` and the combined v24 candidate. It requires
all five commits locally and should exit **1**.

```sh
python3 -I -B scripts/migration-preflight/check.py \
  --base 7c9a3479147d88c45d78f40d99be3422bbfe44b5 \
  --candidate T191 799ae651900f299aea68d37629e8e8fcf21dbf1b \
  --candidate T186 90d40cb96e103a3b7bab4b297ae8224af2c76e30 \
  --candidate T198 66b0e94f1ed3cc97aec8c0197959ea371c8d0bd3 \
  --candidate T234 3055e62015bcd7686d7fac1fcbf95819ca726515
```

## Read the JSON

`base` and `candidates` map the input pins to their final migration versions
or errors. `shared_through` is the last position in the identical prefix of
**all** candidates. Each position after the base appears in `migrations`,
with owners grouped by SQL body and a SHA-256 fingerprint per variant.

| Exit | Status | Meaning |
| --- | --- | --- |
| 0 | `ok` | Every new slot has one owner (`unique`) or matching SQL across owners (`identical`). |
| 1 | `conflict` | At least one slot has different SQL. Coordinate the order with its owners and rerun on the revised pins. |
| 2 | `unknown` | Incomplete comparison. Check the reported errors. The shared prefix is null and known conflicts among readable candidates remain visible. |

For example, one branch adding v23 and another carrying the same v23 plus
v24 share through 23. Review identical reuse before integrating to avoid
appending the same SQL twice.

## Studio v23 and v24

`schema_sha256` covers every byte of `schema.rs`, including the runner, tests
and original line endings. Only an exact fingerprint sets `known_layout`.
This lets the tool compare the specific custom migration loops above while
still requiring the base SQL prefix. Owner names and version numbers alone
cannot establish a match.

For a v23 conflict, read `assessment` alongside the exit status.

* `known_v23_collision` identifies competing historical layouts. T191
  converts pending launches, T186 adds the monitor column and T198 creates
  consent and draft tables.
* `known_v24_reconciliation` means the exact T234 schema also participates.
  It keeps T191's v23 SQL and uses T186's monitor SQL at v24 with conditional
  recovery for those historical layouts. The v23 conflict remains visible.
* `unknown_collision` means a participant is unrecognized or the comparison
  is incomplete. An exact T234 candidate cannot establish coverage for it.

**Static evidence only.** `upgrade_tested` is always false. Even a matching
T234 file cannot establish upgrade success, rollback behavior or data
preservation. Those require separate runtime tests.

## Scope and checks

* Reads local commit, tree and blob objects only. Git replacements, hooks
  and lazy fetching are disabled. No checkout, build, SQL execution or
  database access. Each Git call has a five-second timeout.
* Accepts regular UTF-8 schema blobs up to 256 KiB with Council's
  `const MIGRATIONS: &[&str] = &[...];`, line comments, raw strings and
  ordinary strings without escapes. Changed or removed base entries,
  ambiguous declarations, macros, unsupported literals and unrecognized
  changes to the migration runner before `#[cfg(test)]` require review.
* Compares literal contents exactly after CRLF conversion. SQL whitespace
  and SQL comments count. A clean result says nothing about SQL validity,
  dependencies, runtime behavior or changes outside this array.

Run the synthetic fixtures in memory. They use a temporary fingerprint map
for tiny sample schemas and cover SQL, runner and line-ending mutations.

```sh
python3 -I -B -m unittest discover -s scripts/migration-preflight -v
```
