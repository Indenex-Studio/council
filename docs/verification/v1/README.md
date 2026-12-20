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
