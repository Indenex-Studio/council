# T229 host preflight

Run the reviewed host copy outside the candidate, with the pinned Studio Git
objects already available. No worker message, policy argument, device probe,
environment dump, cache scan or process launch supplies evidence.

```sh
timeout 15s python3 -I -B scripts/verification/council/preflight.py --repo .
timeout 20s python3 -I -B scripts/verification/council/test_preflight.py -v
```

The first command writes one `council.preflight.v1` JSON object. **Exit 2 is
expected.** The standalone command has no enrolled verifier. Invalid arguments
also exit 2, with no report. A timeout, missing response or inspection issue
requires fresh verification. The nested [shadow report](SHADOW.md) preserves
the adapter selection, external gates and existing CI and review fallback.
Only a host with all four authenticated manifests can obtain a non-null plan.
Even then, a plan supplies no execution evidence.

## Published input and observation

* Repository `Indenex-Studio/council`, sole parent and base
  `c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34`.
* Source and fast-forward candidate
  `f0182ad1004d7389a40914137f0d1154fd5c6a6a`, verified tree
  `385db68ae4b73be71bec5010d9935b480f521e1c`.
* Host adapter, comparison and bridge sources
  `beab3dc043bea1876646ff53ac607a363ee48b2e`. The host must authenticate
  the entire deployment **before import**. The local byte comparison only
  detects drift from those three pinned files.
* T208 reference `5ce227210d73a109c13d00a81e1fb88f7a355be3`. Its manifest
  identifies the same tree, with a different source and integration tuple.
  The T229 adapter source fingerprint is
  `sha256:e0f628de7319de542a5be577769abe77e77d578f506335ed187f9fb05f282b3d`.
  No T208 fingerprint, result or approval carries forward.

The published commit adds files, so the structural-change rule selects all
ten recipes. There are zero authenticated results and eleven missing IDs,
including the CodeQL aggregate pending independent applicability. Keeping
that gate outstanding makes no claim about branch protection.

## Four inputs still missing

`observable_fingerprints` holds SHA-256 of the raw pinned files, the complete
recipe definitions and the [adapter source tuple](README.md#recipe-and-fingerprint-contract).
The five base declarations must have identical regular-file Git entries at
T229. Only base bytes are hashed for these observations. Candidate
orchestration policy and worker instructions have no authority here.
`control_inputs` keeps authenticated digests separate, null when unavailable.

| Input | What the pinned sources establish | Production hook still needed |
| --- | --- | --- |
| `policy_revision` | Host module and catalogue bytes. No independent release endorsement. | A protected policy authority must release the reviewed adapter, selection rules, recipes and profiles together. Check the project, trust domain, current generation and revocation before admission. |
| `environment` | The release workflow names Ubuntu 24.04. A service label or cloud placement cannot identify the worker image. | Enroll the exact runner before placement. Bind image bytes, OS, target, effective environment and isolation to a fresh workspace snapshot. |
| `toolchain` | Node 22 and stable Rust are channels. The package manifest and Cargo minimum version constrain some tools. | Bind approved hashes and versions of Git, Python, Node, npm, frontend tools, Cargo, rustc, Tauri, linker and native build tools to that same snapshot. |
| `dependencies` | Both manifests and lockfiles match main. They describe expected packages only. | Verify installed npm and Cargo contents, offline inputs and native libraries including GTK, WebKit, Vulkan and GStreamer. Bind the complete installed snapshot. The adapter separately incorporates direct prerequisite fingerprints. |

Council's [runner records](https://github.com/Indenex-Studio/council/blob/c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34/src-tauri/src/runners.rs)
describe services. [T223 inventory](https://github.com/Indenex-Studio/council/blob/a1689f48380da228fd17f99fff0199e8115cf6c3/scripts/verification/environment/HOST_INVENTORY.md)
still needs authorized enrollment, exact-byte authentication and expiry.
An unsigned tool observation or even a scoped T219 harness inventory cannot
cover the full Council profile. No approved inventory was supplied here.

## Host boundary

`preflight(repo, host=None)` takes an optional **trusted in-process** host.
There is no file, stdin, environment or CLI route for installing verifiers.
The host owns a current generation, project, trust domain, runner, snapshot ID,
Unix time in seconds and maximum age. Keep these stable for one observation.
The record map has at most four entries, one per input. Each immutable
`Record` carries the exact manifest bytes (1 byte to 1 MiB), observation and
expiry times and `binding(host, facts, key, policy)`. This digest binds the
full target, source observations, host scope and purpose. The policy record
uses null policy. Runner records require the authenticated policy digest.

The independent `verify_policy` and `verify_runner` callbacks must verify
the full record against an enrolled authority, including its binding,
timestamps, completeness, approved image and current revocation state.
Return the independently approved SHA-256 of the exact manifest or null.
Rehashing a submitted record alone cannot supply approval. The preflight
compares the returned value with its own byte digest. It rejects stale,
future, mismatched, malformed or oversized records and verifier errors.
The host must bound callbacks, enforce an outer deadline and recheck scope
and freshness at use. The tests exercise simulated verifiers in memory.

After planning, a production [T217 host](https://github.com/Indenex-Studio/council/blob/9c767368a27df7d69efb3fc731597293db3b19f2/src-tauri/src/optimization/execution.rs)
would still need one-use grants, isolated execution, measured inputs and
independently readable artifacts. [T202](https://github.com/Indenex-Studio/council/blob/9860ec139f35c56f5e17843d5cb32c72f8b026c5/src-tauri/src/optimization/evidence.rs)
requires authenticated receipts, prerequisite bindings and separate approval.
These production integrations are absent. No worker note fills a field.

## Advisory test scope

The coordinator reported **100 selected frontend tests** and **13 selected
Rust tests**. Only the scope was supplied. The preflight makes no pass or
execution claim. The advisory output lists each remaining check individually.

* The 100 relate to `frontend.test`. No pinned frontend selector manifest
  or full Vitest result was available. Diagnostics, production assets and
  the native binary still need independent verification.
* The [13 selectors](https://github.com/Indenex-Studio/council/blob/5ce227210d73a109c13d00a81e1fb88f7a355be3/scripts/verification/integration-candidate/selectors.txt)
  relate to `rust.lib`. The tool verifies the pinned selector bytes and
  distinct count against the T208 reference. It cannot establish which
  binary ran or whether those cases passed. The separate FIFO retry
  regression is outside that list. Full library, integration and devices,
  migration and Remote generator checks remain outstanding.
* Neither group supplies independent review, signed update verification
  or CodeQL. Losing the selector reference leaves its field null and
  changes no gate.

The tool uses the adapter's bounded local Git reads and keeps data in memory.
No candidate tests, runner probes or builds are part of preflight. To roll
back, stop invoking it. There is no persistent state to clear.
