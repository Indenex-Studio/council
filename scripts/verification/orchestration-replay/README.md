# Offline routing replay

Run from the Council checkout with Python 3.10+, cached Rust and Cargo,
the cached dependencies of serde_json 1.0.157 and executable RAM scratch
at `/dev/shm`.

```sh
python3 -B scripts/verification/orchestration-replay/run.py
```

The local Git object database must contain Studio commit
`3055e62015bcd7686d7fac1fcbf95819ca726515`. The runner disables lazy fetch,
reads that commit's policy and Cargo lockfile, verifies the policy SHA-256
and builds a standalone release binary offline. It removes the temporary
directory on exit. No application build, account access or provider calls
are involved.

## Reading the JSON

- `simulated_cases` counts independent two-provider scenarios. Each starts
  with a fresh synthetic registry, a fixed clock and fictional quotas.
  The oracle checks provider, model, effort and speed for selections, the
  fallback or pin trace where applicable, and exact refusal reason with
  null routing fields for blocks. Both Fable cases also require explicit
  rejection in the candidate trace. Pin and exclusion counts overlap the
  selection, fallback and refusal categories. Any mismatch exits nonzero.
- `measured_policy_only_ns` reports elapsed wall time per call to the actual
  Rust `policy::route`, including its trace construction and timer overhead.
  After an untimed reference pass and 50 warm-up rounds, the runner cycles
  through all inputs 2,000 times, checking deterministic output outside the
  timing interval. Percentiles use nearest rank. Compilation, input parsing,
  assertions and output serialization are excluded. Timings vary by host.
  These measurements say nothing about model latency, cost, eligibility on
  a real account or task quality.
