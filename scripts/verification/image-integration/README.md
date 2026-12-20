# PR #4 and T208 image delivery checks

- PR #4 `c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34` includes the reviewed head `b1dfb2c0c1a6e9ed0bbdbdc510c558392688cdba`. Only release metadata differs.
- T208 `b0e71c48ea7da903ec8c363cd1afb5ce482511ef` supplies cloud queue recovery.

## Conflict checklist

1. Keep ordered native `--image=PATH` arguments before the optional session ID and the separate `-`. Preserve image-only and multiline stdin. Keep local worker prompts structured.
2. Bind each send to ordered image IDs and actual recipients. Recheck account and generation at handoff. Retry only failed seats. Preserve exact Ask prompt links and keep native clipboard access out of Remote.
3. Reject images for **both** cloud providers before history, route binding, enqueue or launch. Keep PR #4's rejection assertions in both overlapping cloud tests. Codex text follow-ups use one durable FIFO row and `CloudWake`. Never also dispatch a raw prompt. An unknown acknowledgement must not cause replay.
4. Keep the additive image schema outside slots 23–24. On restart preserve image receipts, hold uncertain cloud sends for explicit acknowledgement and validate generation, session, account and environment before advancing.

## Run once with an existing offline libtest binary

From the checkout being checked, supply its own cached Rust library test executable. Use an isolated test environment with a private temporary directory, no provider credentials and no network. No Cargo invocation or install is required.

```sh
python3 -B scripts/verification/image-integration/verify.py "$COUNCIL_LIBTEST"
```

Default mode reads the integrated working tree and selects 13 exact Rust tests. For the pre-integration reference only, add `--baseline` with the PR #4 binary and both pinned commits already available locally. That mode selects nine PR #4 tests and reads T208 SQL from Git. Use one mode per checkout. Missing, ignored or failing tests fail verification. The binary must match the source, which the runner cannot independently prove.

The synthetic SQLite fixture applies the image extension after migration 22, then runs the 23–24 SQL and exercises the store's pause, head and transition statements in memory. It checks a local receipt alongside interrupted, queued and retrying cloud rows. It does not exercise Rust migration hooks or launch a cloud worker. If store SQL or test names change, inspect the extraction and selections before relying on the result. Only the integrated binary can test both dispatch paths together.
