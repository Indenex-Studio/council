# Opt-in local review handoff

The host uses T191 `f4f75c0486da032b546e8c5782a225f79fab5d83` on the frozen T226 queue checkpoint `4a0a3adf8554890a9f6bf5e7ee7efe1d2acf27c7`. The only change inside the pinned modules is in the outbox test fixture. Its simulated implementation has no Git checkout, so the fixture now supplies its own synthetic queue result. Production always requires the T226 verified result.

## Consent

The desktop `thread_create` request can opt a specific user assignment into this path before its enrolled implementation completes. There is no automatic reviewer selection or new default. The request must specify the independent reviewer account, `profile = read_only`, `device = ""`, `cloud = false` and the following `orchestration_task` fields.

| Field | Required value |
| --- | --- |
| `task_kind` | `review` |
| `review_of` | Implementation thread ID |
| `dependencies` | List containing only that ID |
| `review_head` | Exact 40-character lowercase commit SHA |

The task text must match T191's objective, with the actual ID and SHA substituted.

> Review worker {id} at {head}. Inspect this exact commit read-only and report its SHA.

The host records this request with the existing local worker and queue identity. The heartbeat, provider preferences, second chat seat, MCP submissions and subscription records cannot opt a worker in. Disabling recovery holds enrolled reviews. A stopped or removed assignment cannot be claimed. There is no new UI control in this checkpoint.

## Delivery

1. Enrollment checks the implementation inside the worker insert transaction. Completion sees the assignment even during checkout setup. Only the verified completion transaction stages the source version, after recording the output SHA separately from the original attempt and input digest.
2. Under the existing admission and registry locks, the worker's FIFO turn stages the eligible proposal against that source. The host seeks the exact pending row with `outstanding`, probes T222 admission in a rolled-back transaction and calls `claim` with fresh evidence. The host rechecks the owner, assignment, Git checkout, live branch, holds, reviews, independent account, provider policy, planner, model, effort, local capacity and subscription. An observed change of head fences the old version even after a rewind.
3. Only a fresh intent and a successful T222 send authorization can reach the normal local adapter. After preparation, the host rechecks the gates and records the worker generation, authenticated run and `reconcile_in` receipt in one transaction before publishing the registration. A missing receipt leaves the intent held for inspection. Startup, follow-ups and automatic retries cannot replay it. Deleting the review thread or its project retires the intent in the same transaction and frees its slot. The retired row keeps its token and keys, so the same head cannot be sent again. Each enabled recovery or dispatch pass retires up to 256 intents left by older deletions.
4. The reviewer reports findings in its reply. It receives no Council MCP grant, connectors, extra permissions or automatic verdict authority. Existing review and publication gates still apply.

## Limits and verification

This path handles one explicitly assigned review of a local implementation with a verifiable checkout. Existing verdicts, signoffs, conflicting reviews and unresolved decisions hold delivery. Visual, critical and mandatory cross-provider gates that already require review before completion cannot bootstrap that review here. Cloud targets need independent current-head evidence and remain outside this path. The pending read returns at most 32 rows. Planner inventory, intent and capacity counts and review history checks can examine more rows.

The `review_delivery` tests use synthetic repositories and the actual queue, completion, admission and registration code. The test transport stops before grant creation or process startup. Run these tests in the offline headless harness with the T191 contract tests using the filters `review_delivery review_handoff review_outbox`. The earlier T226 timings and counts cover the frozen queue checkpoint only.
