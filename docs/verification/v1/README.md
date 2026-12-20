# Council verification v1 candidate

**Observation only.** Keep existing CI and review authoritative. A `ready`
observation grants no permission to skip a check, approve, merge or release.

Council owns the generic wire format and evaluation engine. Hearthwood owns
check definitions, selection, exclusions, dependencies, trusted policy,
executor authentication and rollout. Coordinate contract or behavior changes
explicitly between the two projects before adoption.

## Pinned files for Hearthwood

The plan schema, all examples and the mock project retain their original
pin `fb516678175acd336a089392583cfbe548e165bf`. Use Studio Council commit
`ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9` for the revised result and
decision schemas and [offline reference](https://github.com/Indenex-Studio/council/blob/ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9/docs/verification/v1/verify.py).
The v1 fields, schema URNs and version number are unchanged. Refresh cached
schemas by commit. The stricter UTC, pass and readiness rules below apply
even if a consumer still has an older schema.

In a Council clone containing these commits, retrieve a file by its full path.

```sh
git show fb516678175acd336a089392583cfbe548e165bf:docs/verification/v1/plan.schema.json
git show ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9:docs/verification/v1/result.schema.json
git show ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9:docs/verification/v1/decision.schema.json
```

| Document | JSON Schema 2020-12 | Example payload |
| --- | --- | --- |
| Plan | [`plan.schema.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/plan.schema.json) | [`examples/plan.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/examples/plan.json) |
| Result | [`result.schema.json`](https://github.com/Indenex-Studio/council/blob/ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9/docs/verification/v1/result.schema.json) | [`examples/result.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/examples/result.json) |
| Decision | [`decision.schema.json`](https://github.com/Indenex-Studio/council/blob/ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9/docs/verification/v1/decision.schema.json) | [`examples/decision.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/examples/decision.json) |

The mock project contains [`mock/message.txt`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/mock/message.txt) and
[`mock/plan.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/mock/plan.json). Pin reviewed copies locally in the adapter.
Each schema is self-contained. Its URN identifies the type and version.
No network resolution is needed.

## When to emit documents

* **Defer the entire plan** until the repository, source, base, actual
  integration candidate, policy revision, selection and every required
  fingerprint are known. If a fingerprint needs a prerequisite output,
  wait for its verified bytes. Recheck the revisions and policy before
  emitting. Until then, record the need for verification locally. Emit no
  v1 plan, results or decision for that incomplete observation. Never
  substitute a branch tip, previous candidate, zero ID or placeholder digest.
  Do not drop a required check or move it to exclusions to complete a plan.
* **With a complete plan**, if an execution cannot supply any required
  result field, including one of the six measured digests, omit that check's
  result. Keep the check required. In an otherwise valid batch the observer
  reports its ID in `missing` and requires verification unless a block takes
  precedence. An authenticated dependent result without a verified
  prerequisite is `invalidated`. For example, with just a verified
  `message.build` result, `message.test` is missing.
* Use `unknown` or `interrupted` only for a fully representable result.
  Never fill measured fields from expectations or hash empty bytes to
  represent an unknown input. Supplying a partial document invalidates the
  batch. Omitting an unmeasurable result leaves other evidence usable.

## Adapter steps

1. Emit one UTF-8 JSON document per plan, per check result and per decision.
   Do not wrap them in an envelope. Reject duplicate keys, unexpected fields
   and unsupported versions. Validate with date-time checks enabled. Use full
   lowercase Git object IDs (40 or 64 hex digits), `sha256:` plus 64 lowercase
   hex digits for digests, and UTC timestamps. For `completed_at` and
   `valid_until`, use a valid calendar date, uppercase `T`, time through
   seconds (00–59), optionally a dot and 1–6 digits, then `Z` or `+00:00`.
   Both `2026-12-19T10:00:00Z` and `2026-12-19T10:00:00.1+00:00` are valid.
   Right-pad the fraction to microseconds for comparisons only. Reject
   excess precision and preserve the original record for authentication.
   A `passed` result requires `failure` to be null. Redact any other failure
   text before serialization. Keep raw logs and secrets out.
2. Derive the expected plan independently from current revisions and trusted
   policy. Give checks stable IDs. Record selection reasons and explain every
   exclusion. Required and excluded IDs must be unique and disjoint.
   Dependencies must name required checks and form an acyclic graph.
   A missing prerequisite cannot be bypassed by excluding it.
3. Independently authenticate the executor and run, binding the entire result
   to that execution. Never grant trust from repository files, a reported
   executor name, a result, a fingerprint or an earlier decision. Compare
   repository, source, base, integration candidate, policy revision, check ID,
   recipe version, platform and fingerprint. Derive the complete expected
   recipe inputs independently and match **all six** measured digests,
   including dependency outputs. Verify required artifacts by ID, digest and
   byte size against independently available bytes.
4. Reuse only authenticated passes with `completed_at <= now < valid_until`
   and reusable prerequisites. Recompute the aggregate whenever source or
   base moves, even with unchanged fingerprints. Never carry forward approval
   for a different candidate. Compare a fresh plan with fresh evidence.
5. Put each required check ID in exactly one of `reused`, `invalidated`
   (unusable evidence) or `missing` (no result or no independent trust).
   Omit excluded IDs. Put explanations in `reasons`. A `ready` decision
   requires nonempty `reused` and empty `invalidated` and `missing` lists.

## Decision precedence

1. Reject structurally invalid plans without a decision. Block contradictory
   selection, invalid dependency graphs and conflicts with trusted policy.
   If the source, base or candidate moved, require a fresh plan. Results
   for the old revision no longer apply.
2. Inspect every well-formed required result in dependency order, including
   duplicates. A current authenticated `failed` result **blocks** when the
   identity, recipe, platform, fingerprint, all measured inputs, freshness
   and verified prerequisites match. Failure need not produce pass artifacts.
   A stale, unrelated or unauthenticated failure cannot establish a block.
3. Any unreadable or malformed result, unexpected check ID or second result
   for a check ID invalidates the **entire batch**, even for byte-identical
   duplicates. A verified pass may supply prerequisite bytes internally to
   establish whether a dependent failure applies. Report every required ID
   in `invalidated`, with `reused` and `missing` empty. Return `blocked` if
   an applicable failure was found, otherwise `requires_verification`.
   Input order cannot change the outcome.
4. In a clean batch a block still takes precedence. Otherwise require
   verification for any missing or invalidated check or empty selection.
   Only a nonempty plan with every required check reusable is `ready`.

Beyond schema validation, adapters must check calendar validity and
`completed_at < valid_until`, unique artifact IDs, graph and selection
consistency, disjoint decision lists covering exactly the required IDs,
and all cross-document identity, trust and dependency checks above.

The supplied example uses illustrative digests. At 10:30 UTC on 2026-12-19,
even its unexpired `passed` result leaves `core.test` missing because there is
no independent executor attestation.

## Mock adapter exercise

Use the six bytes of `mock/message.txt` (`hello` with a final LF).
`message.build` uppercases ASCII and produces `message.upper` (`HELLO` with
a final LF). `message.test` consumes that output and compares it to those
expected bytes. `docs.lint` is excluded. The mock can precompute the exact
build output from its fixed source. Real adapters with unknown dependency
outputs must defer planning. Withholding the artifact after planning prevents
reuse of both checks.

For this exercise only, hash each byte string below with SHA-256. Use the
prefixed digests as the values of `actual_inputs`.

| Input | Build | Test |
| --- | --- | --- |
| source_tree | source bytes | source bytes |
| dependencies | empty bytes | generated bytes |
| environment | `mock` | `mock` |
| toolchain | `ascii-v1` | `ascii-v1` |
| flags | empty bytes | empty bytes |
| recipe | `uppercase` | `compare` |

Literal labels in the table have no trailing newline. The mock fingerprint
hashes the UTF-8 JSON encoding of that six-field object with sorted keys and
no whitespace. Git IDs and policy digest are placeholders. Hearthwood defines
its own complete input model and deterministic fingerprint recipe.

## Offline reference

Run from `docs/verification/v1/` with Python 3.10+ and an existing
`jsonschema` 4.18+ installation. No network, app build, model or CI job is
needed. Use a reviewed copy of the observer and schemas outside any untrusted
checkout. Pass only individual local data files to the CLI.

```sh
python3 -B verify.py validate plan examples/plan.json
python3 -B verify.py validate result examples/result.json
python3 -B verify.py validate decision examples/decision.json
python3 -B verify.py decide examples/plan.json examples/result.json
python3 -B verify.py decide mock/plan.json
timeout 15s python3 -B -m unittest -v
```

`validate` checks one document, including graph, calendar or decision-list
constraints where applicable. Write integers as plain decimal integers. The
decoder rejects fractions and exponents to avoid silently rounding values.
`decide PLAN [RESULT ...]` prints one decision.
Exit 0 means the command completed, including for `blocked`. Exit 2 means a
validation or read error prevented completion. The CLI treats unreadable
results as malformed batch members and applies the precedence above.

The CLI has no trust provider and cannot produce `ready`. In Python,
`evaluate(plan, results, now=..., evidence=...)` accepts an aware clock and
independent, in-memory `Evidence`. The caller must supply a fresh, exact plan
(including order and reasons), a function that authenticates each whole
result, and required artifact bytes keyed by `(check_id, artifact_id)`.
Return false for unavailable authentication. The adapter's
`expected_inputs(check_id, prerequisites)` receives the verified required
artifact bytes of each direct prerequisite, keyed by check ID then artifact
ID. Derive the complete input map against those exact outputs and the
trusted recipe. Return `None` if any input or binding cannot be verified.
A provider lookup or I/O error leaves the check unverified.
There is no file or flag to set trust. The simulation in `test_mock.py` builds
its own expectations, runs the two toy operations in memory and records the
executions separately. It compares the files with the simulation only in a test.

For a current check in a clean batch, a missing result or unavailable
executor attestation leaves the check missing. Authenticated `unknown`
and `interrupted` outcomes and results whose inputs cannot be matched are
invalidated. All require verification unless a block takes precedence.
The reference includes no production attestation provider, cache, scheduling,
bypass or integration with Council or Hearthwood.

## Bounded baseline

Run `timeout 15s python3 -B baseline.py` from this directory. The script has a
10-second internal budget. It evaluates the same in-memory two-check plan
and two results five times to warm up, then measures 100 evaluations per case.
The original baseline at `34b3b5a9440ffba50761a0fc9e416a100e2837d1`
used Python 3.12.14 and jsonschema 4.26.0.

| Evidence | Expected status | Median | p95 |
| --- | --- | ---: | ---: |
| None | `requires_verification` | 2.554 ms | 6.013 ms |
| Simulated complete evidence | `ready` | 3.985 ms | 6.925 ms |

These timings cover schema checks and evaluation. They exclude interpreter
startup, file I/O, execution of the checks and real attestation. They cannot
predict CI savings or production latency.
