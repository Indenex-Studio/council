# Council host runner measurements

This import-only exporter produces three **unsigned** T214 records or none.
No live runner is enrolled here. A digest match cannot establish who made an
observation. CI, review and external gates remain authoritative.

## Host handoff

Use reviewed copies of [T214 preflight](https://github.com/Indenex-Studio/council/blob/4b037e809d8513d4c5b19d225e12858a4ce3185a/scripts/verification/council/PREFLIGHT.md)
and [T223 collector](https://github.com/Indenex-Studio/council/blob/a1689f48380da228fd17f99fff0199e8115cf6c3/scripts/verification/environment/HOST_INVENTORY.md)
outside the worker checkout. Authenticate the deployment before import. Pass
the same T214 module instance used for admission as `p`. Load T223 as
`environment.collector` so its relative imports resolve its own preflight.

1. The host supplies T214's `Host` with just the independently issued
   `policy_revision` record and its usual verifiers. Supply the complete
   `facts` from `p.fingerprints(repo)` for T214's verified target. The exporter
   calls `p.control_inputs` to check the policy before and after collection.
2. Obtain the frozen `Profile` from the external enrollment authority. Its
   `Context` binds project, trust domain, runner, snapshot, head generation,
   target and authenticated policy digest. Allowed Council targets are
   `linux-x86_64` and `x86_64-unknown-linux-gnu`. Supply the validity window
   and an immutable tuple of unique `(name, "sha256:…")` pairs covering all
   34 entries of `exporter.FIELDS`. Use full lowercase nonzero digests.
   Never build the expected profile from the observed machine.
3. Independently supply a `Snapshot` for that same context. It carries a
   fresh host request ID, observation and expiry seconds, the 28 named
   `MANIFESTS` as bytes, and effective non-secret flags as an ordered tuple.
   Use only protected, immutable, credential-free inputs. Never pass raw
   environment dumps, paths to inspect, logs or worker assertions.
4. The host obtains separate T223 approvals for the two scopes returned by
   `exporter.scopes(p, collector, host, facts, profile, snapshot.request_id)`.
   The scope IDs correlate the T214 binding, request, kind, profile window
   and pins. T223 takes unprefixed hex digests. Keep its approved directory
   descriptors open and the entire workspace immutable across **both** reads.
   Enforce unique requests, revocation and an outer deadline on the host.

```python
result = exporter.export(
    p, collector, host=host, facts=facts, profile=profile, snapshot=snapshot,
    approvals=approvals, clock=trusted_unix_seconds,
)
```

The caller supplies a nondecreasing integer clock. On a gap, discard any
earlier runner records and leave verification outstanding. On a complete
collection, retain `result.observations` (the exact T223 bytes keyed by
`rust` and `npm`) alongside the independent snapshot provenance. Pass the
three `result.records` to the protected T214 host through its existing
`records` map alongside the original policy. Refresh the clock at use.
Each value is a real `p.Record(p.binding(host, facts, key, policy_digest),
observed_at, expires_at, manifest)` using the oldest observation and the
earliest policy, profile, snapshot or tool-grant expiry. Keep T214's
independent `verify_runner` in place. It must establish the issuer, exact
record bytes and metadata, snapshot completeness, current approvals and
revocation. This exporter never calls that verifier or supplies its verdict.

## What is measured

| T214 input | Measurement and remaining provenance |
| --- | --- |
| `environment` | Host snapshot manifests for image, OS, isolation, effective environment and exact target bytes. Ordered flags are hashed as compact JSON. T214 still owns each recipe's cwd and argv. |
| `toolchain` | T223 measures the five pinned executable files for Cargo, rustc, cc, Node and npm. Only matching `present` observations qualify. The host supplies measured versions for those five and complete version and byte manifests for Git, Python, frontend tools, Tauri, linker and other native tools. |
| `dependencies` | Raw npm and Cargo manifests and locks must match both profile pins and T214 declarations. Separate manifests cover installed npm and Cargo contents, offline inputs, GTK, WebKit, Vulkan, GStreamer and remaining native libraries. T214 adds prerequisite fingerprints. |

Hash each manifest as exact bytes. The exporter cannot establish coverage of
opaque host manifests, tool versions, external review or release profiles.
The host must withhold incomplete snapshots. Even a complete export reports
the remaining provenance gaps. There is no verifier, signing key, grant
issuer, worker interface, machine discovery or execution path here.

The compact, sorted JSON records contain measured digests and a shared
profile digest. Any changed profile pin invalidates all three fingerprints.
Times and request IDs stay out of content hashes. The separate T214 binding
covers the exact candidate, source observations, purpose, scope and generation.
Limits are 1 MiB per source manifest, 8 MiB combined and 256 flags of up to
256 printable ASCII characters each. T223 applies its per-call file and
time limits separately. Its cooperative deadline cannot interrupt blocked I/O.

## Authenticated receipt handoff

[bridge.py](bridge.py) consumes this export through the protected host. It
has no default verifier, transport, launcher or issuer. It supports the
structural T229 target of the pinned T214 adapter. Other targets and the
external review and release checks stay outside this bridge.

Supply **both** exact Rust and npm [T223 inventory documents](https://github.com/Indenex-Studio/council/blob/a1689f48380da228fd17f99fff0199e8115cf6c3/scripts/verification/environment/README.md#advisory-suitability-before-launch)
separately from the two collector reports. Use the same protected snapshot
for all four. T223 checks the installed tool versions and hashes, manifest,
lock and complete archive set against independent host requirements. The
bridge also compares the following host manifest bytes with those inventories.

* `image` contains the image SHA-256 as 64 lowercase ASCII hex digits.
* Each `*.version` contains the exact ASCII version without a line ending.
* `offline_inputs` contains the two complete T223 `inputs` maps keyed by
  `rust` and `npm`, encoded as sorted compact JSON with ASCII escaping.
  Keep npm archive SHA-512 values intact. The existing installed-content,
  native library and environment manifests remain required.

Inject the T214 host containing only the policy record, the reviewed
modules and a protected implementation of `bridge.Host` outside worker
control. Use the existing enrollment and execution authorities. No JSON
field or successful collection can substitute for these calls.

| Host method | Required behavior |
| --- | --- |
| `current()` | Revalidate enrollment, snapshot, target, grant and revocation. Return the immutable grant and trusted Unix milliseconds. Bind the exact enrollment ID to the runner, executor and approved profile. Include independent T223 requirements as bytes, a fresh collection request ID, the original plan binding, one nonzero 32-byte challenge, run ID and sorted direct T202 component pairs. |
| `authenticate(grant, purpose, raw)` | Authenticate the exact bytes, current issuer, enrollment, snapshot and run for each of `collector.rust`, `collector.npm`, `inventory.rust` and `inventory.npm`. Only literal `True` qualifies. A file digest or a matching name cannot establish provenance. |
| `claim_and_handoff(capture, receive)` | Atomically revalidate and durably consume request ID, challenge and run ID before execution. Retain the original capture independently. Invoke `receive(original_capture, raw_result, evidence)` on the same thread inside the matching [T217 Pending::handoff](https://github.com/Indenex-Studio/council/blob/9c767368a27df7d69efb3fc731597293db3b19f2/src-tauri/src/optimization/execution.rs). Bind the original grant to the native run. Never echo a submitted result or reconstruct private evidence from it. |

```python
session = bridge.Bridge(p, collector, suitability, host, protected_transport)
delivered = session.handoff(
    enrollment=enrollment_id, check_id=check_id, plan=exact_plan_bytes,
    facts=facts, snapshot=snapshot, exported=result, inventories=inventories,
    consume=evaluate_inside_host,
)
```

`Capture.expected` holds the six independent T214 expectations for the
T217 grant. The native host still measures the actual invocation, checks
the exit and re-reads immutable artifacts and logs. It must use the exact
environment and toolchain manifest bytes. T214's dependency digest includes
the dependency snapshot and direct gate fingerprints. Keep the separate
T202 component keys in `Grant.components` and `Evidence.dependencies`.

`consume(raw_result, evidence)` is synchronous and host-only. Delivery can
include an authenticated failed check. The return value conveys no pass,
approval or permission to skip a gate. Missing authentication, a changed
capture, revocation or interruption closes the handoff. The session retains
4096 attempts without eviction. Enforce durable replay prevention across
sessions on the host. Keep the grant's exclusive end inside all validity
windows, including T214 and T223 age limits. Recheck at use and enforce a
host deadline. Roll back by disconnecting the bridge and leaving verification
outstanding. Keep previously consumed identifiers spent.

## Offline verification and rollback

Run from the repository root with Python 3.11+, Linux and the two pinned
commits already in the local Studio object database.

```sh
timeout 15s python3 -I -B -m unittest discover -s scripts/verification/runner-measurements -p 'test_*.py' -v
```

The 25 tests stage seven pinned Python blobs and five synthetic tool files in
private RAM directories and remove them on exit. Bridge tests use a simulated
host and receipt. No native backend or real identity provider is involved. The synthetic run produced
672 environment, 1510 toolchain and 1234 dependency manifest bytes. The two
collector reports were 420 and 316 bytes. T214 marked all three runner
records `unverified` without an independent issuer. No production runner
coverage or performance can be inferred. Roll back by omitting this exporter
and discarding its candidate records. No registration or persistent state changes.
