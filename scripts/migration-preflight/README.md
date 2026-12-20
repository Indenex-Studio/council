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
Git ancestry.

```sh
python3 -I -B scripts/migration-preflight/check.py \
  --base "$BASE_SHA" \
  --candidate T191 "$T191_SHA" \
  --candidate T186 "$T186_SHA" \
  --candidate T198 "$T198_SHA"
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

## Scope and checks

* Reads local commit, tree and blob objects only. Git replacements, hooks
  and lazy fetching are disabled. No checkout, build, SQL execution or
  database access. Each Git call has a five-second timeout.
* Accepts regular UTF-8 schema blobs up to 256 KiB with Council's
  `const MIGRATIONS: &[&str] = &[...];`, line comments, raw strings and
  ordinary strings without escapes. Changed or removed base entries,
  ambiguous declarations, macros, unsupported literals and changes to the
  migration runner before `#[cfg(test)]` require review.
* Compares literal contents exactly after CRLF conversion. SQL whitespace
  and SQL comments count. A clean result says nothing about SQL validity,
  dependencies, runtime behavior or changes outside this array.

Run the tiny synthetic fixtures in memory, including the three-way v23 case.

```sh
python3 -I -B -m unittest discover -s scripts/migration-preflight -v
```
