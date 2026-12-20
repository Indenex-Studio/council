# PR #5 offline shadow plan

[Machine-readable report](examples/pr5-output.json) · [Pinned shadow request](examples/pr5-input.json)

| Studio Council input | Git ID |
| --- | --- |
| Main and common ancestor | `c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34` |
| T234 and `refs/pull/5/head` | `3055e62015bcd7686d7fac1fcbf95819ca726515` |
| Integration preview from `refs/pull/5/merge` | `9de455e515c3c18a46f7459cdc45b3009f71068e` |
| Head and preview tree | `c8ce42d206e8f5a384c4fb2a5bd834f85631ee74` |

The existing adapter checked the preview's ordered parents, base then head,
and resolved its tree from local objects. The preview is a separate identity
even though it has the same tree as T234. A changed ref or integration
strategy requires a fresh comparison. No merge was performed.

There are 41 additions and 52 modifications against main. Structural
changes select the full catalogue, including Remote, worker recovery,
migration and native build coverage. Results from T208, T229 or PR #4
cannot transfer to this candidate.

## Reproduce

Use an independently reviewed host copy with the pinned objects already
available in a complete local Studio repository. Run from its root.

```sh
timeout 15s python3 -I -B scripts/verification/council/pr5.py --repo .
timeout 20s python3 -I -B scripts/verification/council/test_pr5.py -v
```

The first command writes one JSON report. **Exit 2 is expected.** The
adapter selected ten checks but the four authenticated host inputs are
absent. The nested `shadow.plan` stays null. The command accepts only the
repository path. Candidate policy, worker notes and check results never
supply pins. The existing [host bridge](SHADOW.md) can use the pinned
request once independent controls are available. Keep existing CI and
review authoritative.

## In-process host inputs

Use the reviewed `pr5` module as the preflight interface for the
[T217 exporter at 1ebf8a45](https://github.com/Indenex-Studio/council/blob/1ebf8a45d9d6030d57c1700262d967df6f293d5a/scripts/verification/runner-measurements/README.md).
Call `pr5.fingerprints(repo)` for this preview. Bind the independently
issued policy using `pr5.binding(host, facts, "policy_revision", None)`.
Pass that same module and the policy-only host to T217. A T229 binding
or a head-only binding is invalid even with identical tree bytes.

After export, refresh the trusted time and supply the inputs separately.

```python
report = pr5.inventory(repo, host=current_policy_host, runner_records=exported.records)
```

The host's record map must contain only `policy_revision`. The separate
runner map must contain exactly `environment`, `toolchain` and `dependencies`.
The [existing verifiers](PREFLIGHT.md#host-boundary) must independently
authenticate the release and each complete runner record for one snapshot.
Unsigned exporter output alone cannot supply pins. The consumer recomputes
the source facts and forwards all four verified digests or none. Even with
an exact plan, all eleven evidence IDs stay missing and CI remains required.
There is no CLI trust input, enrollment or execution path.

The interoperability test uses the cached T217 source and T223 collector
`a1689f48380da228fd17f99fff0199e8115cf6c3`, disposable RAM files and
synthetic verifiers. It compares the complete plan with direct adapter output.

```sh
timeout 25s python3 -I -B scripts/verification/council/test_pr5_host.py -v
```

## Smallest safe next steps

1. Authenticate the current policy release, runner environment, toolchain
   and dependency snapshot for this target. The [host preflight](PREFLIGHT.md)
   describes the missing hooks. Its T229 bindings cannot supply PR #5 inputs.
2. Recheck the pins and recompute the plan. With the same requirements and
   no new evidence, the only worker checks without prerequisites are
   `remote.dispatch`, `frontend.check` and `frontend.test`. No execution is
   authorized here. If inspection fails the command offers no worker list.
3. Require authenticated prerequisite results before advancing. Rust library
   tests depend on Remote generation. Integration and migration tests each
   depend on the Rust library. Frontend build depends on both frontend
   checks. Native build depends on those two checks and the Rust library.
   `next_verification.waiting_on` records the exact dependencies.
4. Obtain independent security review and release verification evidence.
   Establish CodeQL applicability and obtain the exact `github-advanced-security`
   aggregate named `CodeQL` for the pinned PR head if required. No check
   record was supplied offline. The live state was never queried. The
   verified outcome is null and the verdict remains unknown.

`shadow.evidence.missing` lists eleven unique IDs. The two external recipe
IDs are counted once. CodeQL is separate. No evidence, authorization or
decision is persisted. Stop invoking this report to roll back.
