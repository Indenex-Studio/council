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

## Offline verification and rollback

Run from the repository root with Python 3.11+, Linux and the two pinned
commits already in the local Studio object database.

```sh
timeout 15s python3 -I -B scripts/verification/runner-measurements/test_exporter.py -v
```

The tests stage seven pinned Python blobs and five synthetic tool files in
private RAM directories and remove them on exit. The synthetic run produced
672 environment, 1510 toolchain and 1234 dependency manifest bytes. The two
collector reports were 420 and 316 bytes. T214 marked all three runner
records `unverified` without an independent issuer. No production runner
coverage or performance can be inferred. Roll back by omitting this exporter
and discarding its candidate records. No registration or persistent state changes.
