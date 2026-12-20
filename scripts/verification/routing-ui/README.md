# Worker routing fixtures for T208

Run once from the repository root with Python 3.12+, Git, Node and the cached frontend dependencies.

```sh
python3 -B scripts/verification/routing-ui/run.py
```

The local Git object database must contain Studio T208 commit `b0e71c48ea7da903ec8c363cd1afb5ce482511ef`. The runner exports its frontend and test configuration into a disposable directory, checks the cached tool versions against that commit's lockfile, and copies the dependencies. It prefers the Council test volume when mounted and otherwise uses Python's temporary directory (override with `TMPDIR`). It does no fetching or installation.

Only the temporary copy of `worker.fixture.ts` gets a Vitest test filename. This keeps the fixture out of default suite discovery on the older T195 branch. The run uses one Vitest worker and a 90-second subprocess timeout.

## Coverage

- Move from a pending local Codex preview to Claude web. A late result must leave the read-only restriction intact. The allowed create request must contain the web account, cloud destination and no inherited local overrides.
- Reject a destination account pin during a switch. An earlier successful preview cannot authorize it. After a simulated resolution and reload, check the exact switch request.
- Expire coverage during create and switch previews using a fake clock. Hold the refresh open, deliver the old success, then return the same eligible model ID on a different account. Both actions must stay blocked.
- Check that a writable Codex cloud worker awaiting delivery has no local switch action.

Vitest mounts the pinned Svelte views and runs the project's command wrappers in jsdom. Synthetic replies replace Tauri IPC and event delivery. The fixture intercepts create and switch at invocation. It exercises no Rust handlers, CLI, cloud service or real account.
