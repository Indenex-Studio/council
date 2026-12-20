# Council shadow planner

**Observation only.** Existing CI, review, update and release requirements
remain authoritative. A plan confers no permission and supplies no results,
trust, decisions or approvals. Only the Council adapter lives here.

## T199 handoff

Target [Verification v1 at 8190d326](https://github.com/Indenex-Studio/council/tree/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1).
The integration boundary is one UTF-8 JSON document.

* Exit 0 on `plan` writes the bare [v1 plan](examples/plan.json) to stdout.
  Use the T199 plan validator directly. The observer will still need evidence
  for every required ID. Never use the example as evidence.
* Exit 2 for incomplete planning writes **nothing** to stdout. The local
  [deferral diagnostic](examples/deferred.json) on stderr lists outstanding
  checks. It is outside v1. Do not send it to the observer or substitute
  an earlier plan. Recompute with complete, independently pinned inputs.
* `recipes` describes the fixed definitions separately. It is outside v1.
  A null argv means an external requirement with no worker command.

The fixture pins Studio PR #3, base `7c9a347`, head `5d08f5ff`, merge
`6100034d`, tree `4f58fd8f`. Divergence selects the whole catalogue.
Its four **synthetic** input digests are SHA-256 of compact sorted JSON
`{"fixture":"council-pr3","input":"NAME"}` (UTF-8, no LF), prefixed with
`sha256:`. NAME is `policy`, `environment`, `toolchain` or `dependencies`.
This demonstrates wire compatibility only. No actual policy, installed
dependencies, native build or trusted evidence is asserted.
