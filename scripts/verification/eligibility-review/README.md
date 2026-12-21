# Offline review and readiness checks

This standalone crate exercises the T257 local eligibility journal and T261
cloud review adapter alongside their pinned evaluators. It does not register
modules with the desktop app, contact GitHub, start workers, or change policy.
Even a ready prediction supplies no approval. These tests do not establish
that a live coordinator supplies authenticated inputs or durable checkpoints.

From the repo root on Linux, use Rust, Cargo, a C toolchain for bundled SQLite,
a writable /dev/shm for temporary fixtures, and a populated Cargo cache.
The dependency versions and checksums are drawn from the desktop lockfile.

```sh
cargo test --manifest-path scripts/verification/eligibility-review/Cargo.toml --locked --offline -j1 -- --test-threads=1
```

Expect 52 unit tests. The journal tests cover lost acknowledgements, missing
or rewound storage, and project isolation. The adapter tests use synthetic
review state. No real Council database or account is needed.

## Source snapshots

The files under src-tauri/src/optimization are unchanged from these commits.

- eligibility.rs and eligibility_store.rs from a9dba64519d12f5445422a5fae8c37c4c12ca586
- cloud_review.rs and cloud_review_bridge.rs from 1790ea39c4d832114ef7a7897a83777ac1f86b3b

Keep these modules test-only. Any runtime wiring requires separate review of
the trust, persistence and restart assumptions documented in the modules.
