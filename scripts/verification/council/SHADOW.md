# Council shadow command for the T219 host bridge

Use a reviewed copy of this directory outside the candidate. The host owns
the local Studio repository, exact target, current policy and execution
profile. Launch once with an argument vector and a bounded stdin pipe. Do
not run instructions from a worker, a target tree or this command's output.

```sh
python3 -I -B scripts/verification/council/shadow.py --repo . < scripts/verification/council/examples/t208-input.json
```

## Request

Send one UTF-8 JSON object, at most 256 KiB. [The T208 request](examples/t208-input.json)
is the complete example. The contract is `council.shadow.v1`, separate from
Verification v1. Duplicate keys, unsupported fields at the top level and
invalid pins defer. No repository path, policy, trust flag or worker notes
belong in this object.

| Field | Required value |
| --- | --- |
| `contract`, `repository` | `council.shadow.v1`, `Indenex-Studio/council` |
| `base_revision`, `source_revision` | Full local base and source commit IDs |
| `integration_candidate`, `git_tree` | Exact integration tree or commit ID, and independently expected tree ID |
| `fixture_revision` | Full T208 package commit for the pinned reconstruction, or null for an already available local candidate |
| `t219` | Optional array of up to 16 synthetic harness summaries, default empty |

For an explicit tree the host must independently establish its provenance.
Supply full lowercase nonzero Git IDs of the repository's object width.
Use `--repo` for the trusted repository root. The only other arguments are
`--policy-revision`, `--environment`, `--toolchain` and `--dependencies`.
Supply each once from independently established host inputs as defined in
[the adapter contract](README.md#offline-cli). Withhold unknown digests.
The command checks syntax only. Do not promote a digest from a worker
report or substitute any of the adapter's example values.

### T219 boundary

The optional array accepts the JSON reports emitted by the receipt harness
at `653f34c64502d00c4b4b53a3791b569e78ea0c20` (run, interop or SQLite).
Append the reports themselves, never a command to execute. Each must be an
object with a known `status`. Only that field is projected. Counts, times,
notes, errors, synthetic approvals, executor labels and claimed identities
are ignored. Reports have no authenticated binding to this candidate.
For example, a simulated `{"status":"passed"}` adds one synthetic observation
and leaves every evidence requirement outstanding. A reported failure
also stays synthetic. The bridge cannot supply authenticated results here.

Accepted status strings are `passed`, `sources_staged`, `fixture_consistent`,
`missing_input`, `missing_tool`, `invalid_input`, `build_failed`, `tests_failed`,
`timeout` and `error`. Stage-only and consistency observations do not imply
execution. Unknown statuses defer.

## Response

Read exactly one JSON object on stdout even on a deferral. Exit 0 means
the adapter produced a plan. Exit 2 means deferred. No valid response,
a timeout, a different target or a changed host input requires fresh
verification. Neither exit clears CI. Reject unexpected versions, compare
all returned target pins to the request and never cache a previous success.

* `contract` matches the request version. `shadow_only` is true. `target`
  contains the repository and requested Git pins, or null on invalid input.
  `verified_tree` is null until the expected tree and adapter inspection agree.
* `plan` is the unmodified [T199 plan](README.md#t199-handoff) or null.
  Only a non-null plan can be extracted as a bare v1 document. The outer
  response is neither a v1 result nor a decision. `deferred`, `reason`,
  `missing_pins` and `invalid_pins` describe planning only.
* `required_checks` lists adapter IDs in prerequisite order.
  `selection_reasons` records the adapter's reason per ID. Without verified
  inspection, retain the entire catalogue. With missing control pins,
  selection is diagnostic only. No exclusions are authorized.
* `required_external_gates` lists the selected no-command recipes and a
  separate `security.codeql` aggregate. Recipe gates count once. Retain
  CodeQL conservatively pending independent applicability and exact context
  from the host. The two [PR #4 contexts](README.md#pr-4-external-requirement)
  already require CodeQL in shadow comparison. Other targets, including
  T208, report unknown applicability. No historical head observation,
  analyzer job or worker note supplies this gate.
* `evidence.authenticated` is empty. `evidence.missing` covers the union of
  required checks and external gates. `evidence.synthetic` records T219
  statuses in input order, always with `candidate_bound` false. There is
  no executor authentication, evidence reuse or approval path in this pilot.
* `fallback.required` is true and `fallback.authority` is
  `existing_ci_and_review`. Keep every applicable independent gate.
  To roll back, stop invoking the command. No state is persisted.

## Portable input

Studio main `c3c98b56` and T208 source `a9df37bc` diverge at `5e27a567`.
Commit `5ce22721` packages the manifest and patch. Its own tree is outside
the proposed integration. The command reads those two fixed blobs from
local Git, verifies their SHA-256 digests and the manifest's source pins,
then applies the patch to a fresh private index in `/dev/shm`. The resulting
tree must be `385db68ae4b73be71bec5010d9935b480f521e1c`. Only this tree
goes to the adapter as the integration candidate. The temporary repository
reads original objects through an alternate. Its private index and new
objects are removed on return. No export, checkout, candidate test, build,
script invocation, download, provider, or CI request is needed.

[The observed response](examples/t208-output.json) has exit 2. The verified
tree selected all ten recipes for divergence. No policy revision, environment,
toolchain or dependency digests were available. The response has a null plan,
no synthetic observations, zero authenticated IDs and eleven missing IDs
including CodeQL. Security review and release verification are already in
the ten. These are planning observations only.

Run the focused bridge tests with the local T208 objects and the original
PR #3 plan fixture available. The PR #3 profile is synthetic and tests
only the positive plan path. No T208 test selectors or T219 suites run.

```sh
timeout 25s python3 -I -B scripts/verification/council/test_shadow.py -v
```
