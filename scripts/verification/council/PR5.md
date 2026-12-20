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
