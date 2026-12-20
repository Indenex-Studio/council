# Council verification v1 candidate

**Observation only.** Keep existing CI and review authoritative. A `ready`
observation grants no permission to skip a check, approve, merge or release.

Council owns the generic wire format and evaluation engine. Hearthwood owns
check definitions, selection, exclusions, dependencies, trusted policy,
executor authentication and rollout. Coordinate contract or behavior changes
explicitly between the two projects before adoption.

## Pinned files for Hearthwood

The following files are pinned to Studio Council commit
`fb516678175acd336a089392583cfbe548e165bf`. In a Council clone containing
that commit, read any file with `git show` using its full path, for example

```sh
git show fb516678175acd336a089392583cfbe548e165bf:docs/verification/v1/plan.schema.json
```

| Document | JSON Schema 2020-12 | Example payload |
| --- | --- | --- |
| Plan | [`plan.schema.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/plan.schema.json) | [`examples/plan.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/examples/plan.json) |
| Result | [`result.schema.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/result.schema.json) | [`examples/result.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/examples/result.json) |
| Decision | [`decision.schema.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/decision.schema.json) | [`examples/decision.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/examples/decision.json) |

The mock project contains [`mock/message.txt`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/mock/message.txt) and
[`mock/plan.json`](https://github.com/Indenex-Studio/council/blob/fb516678175acd336a089392583cfbe548e165bf/docs/verification/v1/mock/plan.json). Pin reviewed copies locally in the adapter.
Each schema is self-contained. Its URN identifies the type and version.
No network resolution is needed.

## Adapter steps

1. Emit one UTF-8 JSON document per plan, per check result and per decision.
   Do not wrap them in an envelope. Reject duplicate keys, unexpected fields
   and unsupported versions. Validate with date-time checks enabled. Use full
   lowercase Git object IDs (40 or 64 hex digits), `sha256:` plus 64 lowercase
   hex digits for digests, and UTC times such as `2026-12-19T10:00:00Z`.
   Redact failure text before serialization. Keep raw logs and secrets out.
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
5. Report check IDs in `reused`, `invalidated` (unusable evidence) or
   `missing` (no evidence or no independent trust). Put explanations in
   `reasons`. Unknowns require `requires_verification`. Policy conflicts
   and invalid dependency graphs are `blocked`. Only a fully verified plan
   can be `ready`. Never infer approval from a parse error.

The supplied example uses illustrative digests. At 10:30 UTC on 2026-12-19,
even its unexpired `passed` result leaves `core.test` missing because there is
no independent executor attestation.

## Mock adapter exercise

Use the six bytes of `mock/message.txt` (`hello` with a final LF).
`message.build` uppercases ASCII and produces `message.upper` (`HELLO` with
a final LF). `message.test` consumes that output and compares it to those
expected bytes. `docs.lint` is excluded. Try withholding the artifact and
observe that neither check can be reused.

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
validation or read error prevented completion. An unreadable or malformed
result, conflicting duplicates or an unexpected check prevent reuse of the
batch. A structurally invalid plan cannot yield a reliable decision. A
well-formed plan with contradictory selection or dependencies yields `blocked`.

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

The reference blocks conflicts with the current repository or policy and
authenticated, current failures of required checks. Stale revisions, absent
evidence, interrupted or unknown outcomes, empty selections and missing
inputs require verification. Time comparisons support up to microseconds.
These are candidate observation semantics. No production attestation provider,
cache, scheduling, bypass or integration with Council or Hearthwood is included.

## Bounded baseline

Run `timeout 15s python3 -B baseline.py` from this directory. The script has a
10-second internal budget. It evaluates the same in-memory two-check plan
and two results five times to warm up, then measures 100 evaluations per case.
One cloud run used Python 3.12.14 and jsonschema 4.26.0.

| Evidence | Expected status | Median | p95 |
| --- | --- | ---: | ---: |
| None | `requires_verification` | 2.554 ms | 6.013 ms |
| Simulated complete evidence | `ready` | 3.985 ms | 6.925 ms |

These timings cover schema checks and evaluation. They exclude interpreter
startup, file I/O, execution of the checks and real attestation. They cannot
predict CI savings or production latency.
