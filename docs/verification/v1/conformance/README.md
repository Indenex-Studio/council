# Verification v1 conformance vectors

Use the [pinned corpus](https://github.com/Indenex-Studio/council/tree/c854663466066ce8de079f96677bca77a7033814/docs/verification/v1/conformance)
with the [8190d326 contract](https://github.com/Indenex-Studio/council/blob/8190d326fa1348724210f754a79a8094839ee63b/docs/verification/v1/README.md).
All records, clocks, artifacts and receipts are synthetic. Never use these
test receipts or this evidence provider to trust repository data or skip CI.

From the Council root, with the reference evaluator's Python and
`jsonschema` dependencies already present, run

```sh
timeout 10s python3 -B docs/verification/v1/conformance/check.py
```

The runner calls the existing `verify.evaluate` once per case in memory.
There are 25 cases with two checks and at most three submitted results each.
The 24 JSON files total less than 32 KiB. The run reads only local fixtures
and code, uses the supplied clocks and writes no files.

## Replay in another adapter

Read [vectors.json](vectors.json) as a test manifest. Only the individual
plans, results and decisions use the v1 wire format. Each case is independent.

1. Load `plan` and `current_plan` from `plans/<name>.json`. Submit the first.
   Use the second as the simulated independently expected plan. Set the UTC
   clock to `now` with microsecond precision.
2. Read `results` in order, preserving repeats. Each name selects
   `results/<name>.json` or the literal UTF-8 bytes in `raw_utf8`.
   Check `result_validation` for each record. `valid` passes single-document
   validation, `invalid` decodes but fails validation, and `decode_error`
   cannot be parsed. Keep malformed members in the batch. The Python runner
   passes `None` for a decode error, following the reference CLI.
3. Use only the case's `receipts` to select digests from
   `simulated_receipts`. Simulate authentication by matching the **entire**
   submitted result against a selected digest. For these ASCII fixtures,
   sort object keys recursively in ascending ASCII order, preserve array
   order, serialize compact UTF-8 JSON without whitespace or a final LF,
   then compute SHA-256 with the `sha256:` prefix. File names, executor names
   and run IDs confer no trust. This encoding is specific to the test.
4. Supply `artifact_utf8` verbatim as the bytes of `message.build`'s
   `message.upper`, including the final LF. A null value means no bytes.
   Use `expected_inputs` by check ID. For `message.test` also compare the
   SHA-256 digest of the verified build output with its expected
   `dependencies` digest. If they differ, the input binding fails.
5. Load `decisions/<expected>.json` and compare the complete decision as
   JSON, ignoring object key order. The reference replay includes reason
   text and list order for exact comparison against this pinned implementation.

## Cases to distinguish

| Input | Expected observation |
| --- | --- |
| Truncated or malformed evidence with a current authenticated failure | Block in either order. An expired or unattested failure cannot establish a block. |
| Duplicate result, including an identical pass | Invalidate the batch. A verified producer can still establish an applicable dependent failure. |
| Candidate moves, then the plan is refreshed with old results | Require verification in both cases. Keep the submitted plan's identity. |
| One microsecond before and at each six-digit time boundary | Completion is inclusive and expiry exclusive. Seven digits fail validation. |
| Equal-length byte substitution versus a newly authenticated build | Substitution invalidates both checks. The new build can be reused alone. |
| Missing provenance versus absent or replayed attestation | Missing wire fields invalidate the batch. An unattested current test is missing. |

The expected totals are **3 ready**, **17 requires_verification** and
**5 blocked**. The individual decisions are the comparison targets.
