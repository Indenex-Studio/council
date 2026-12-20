# Council orchestration policy

`policy::route(input: &serde_json::Value) -> serde_json::Value` recommends a single
subscription route. The function reads only its argument. The same snapshot produces
the same result, including the trace. It never launches a CLI, checks credentials,
reserves capacity, changes settings or authorizes a review, publication or visual
sign-off. Existing projects and coordinator defaults are unaffected. The integration
owner controls module registration and when to request a route.

## Call and result

This example uses invented fixture IDs. Here the first model lacks visual input,
so the fallback wins even though usage and history are absent.

```json
{
  "profile": "balanced",
  "role": "worker",
  "task_kind": "visual_qa",
  "visual": true,
  "context_tokens": 12000,
  "preferred": ["fixture-a"],
  "fallbacks": ["fixture-b"],
  "models": [
    {
      "id": "fixture-a", "provider": "claude", "available": true,
      "efforts": ["medium", "high"], "speeds": ["standard"],
      "context_window": 128000, "capabilities": ["coding"]
    },
    {
      "id": "fixture-b", "provider": "codex", "available": true,
      "efforts": ["medium"], "speeds": ["standard"],
      "context_window": 128000, "capabilities": ["vision"]
    }
  ]
}
```

The shared output keys are `status`, `provider`, `model`, `effort`, `speed` and
`reason`. The example returns `selected`, `codex`, `fixture-b`, `medium` and
`standard` with a readable reason. A `blocked` decision has null provider,
model, effort and speed. A caller must handle that state before attempting execution.

**Optional output extension** `trace` records the resolved profile, floors, reserves,
review policy, time ceiling and selection source. In input order, each candidate
has either a rejection reason or a decision with quality, predicted milliseconds,
matching sample count, time adjustments, allowance states and score. Preference
positions are zero-based. Invalid requests can have a null trace. Treat the prose
as diagnostic text and branch on `status`.

## Registry and account boundary

`models` must contain a qualifying row to select anything. Each `id` is an exact,
unique CLI ID. The caller supplies rows for the relevant signed-in account on
each provider (`claude` or `codex`). **`available: true` is the registry's attestation**
that the ID is verified for that account and usable within the subscription.
If the caller cannot establish this, omit the row or set `available: false`.
Never populate the registry from display names, suggestions or task text.
Keep credentials and account files out of the snapshot.

- Supply `efforts`, `speeds` and `capabilities` as string arrays. Missing support
  is never synthesized. A positive `context_tokens` requires a large enough
  `context_window`. Duplicate IDs are ambiguous and ineligible.
- **Optional model flags** `verified`, `account_available` and `subscription_included`
  must each be true when present. Any `paid`, `requires_credits`, `extra_usage`
  or `requires_extra_usage` flag must be false. Only `subscription` is accepted
  for optional `billing`. Fable IDs and rows with `fable: true` are excluded even
  on pins. The router cannot issue operator authorization.
- **Optional generation flags** `legacy: true`, `current: false` or `auto: false`
  require an exact model pin. The registry must flag older generations or omit
  them. The router cannot determine release order from opaque IDs.
- Speed defaults to `standard`. Fast needs an explicit request, advertised support
  and **optional** `fast_included: true` on Codex. Claude fast requires credits
  and is always excluded. Effort is checked separately. A pinned unsupported
  combination blocks. A soft request can use an eligible default when unsupported.
  A request for a fast path lacking subscription confirmation rejects that row.

### Expressing automatic preferences

Resolve family preferences to **verified** IDs in `preferred` for the relevant
task or stage. The following names are operator preferences only. None
establishes a provider ID, availability, speed or entitlement.

| Work | Candidate family when confirmed | Requested effort |
| --- | --- | --- |
| Architecture, complex engineering, graphics, important review | GPT-6.3 Astra | medium, high or xhigh |
| General coding and tests | GPT-6.2 Sol | medium |
| Engineering and independent leadership | Opus 5.5 | medium or high |
| Bounded throughput | Sonnet 5.5 | medium |
| Visual QA | Terra 6.1 | medium |
| Transformations | Luna 6 | low |
| Extraction | Haiku 5.5 | low or medium |

## Resolving scopes

All request fields besides the registry are optional. Flat requests work directly.
The **optional** `scopes` object contains already applicable objects in this
order, from broadest to most specific.

```text
global → provider → project → role → agent → flat request → task → stage
```

The caller selects the scope objects. For example, `scopes.provider` is one
applicable policy object. The flat `provider` string selects a backend.
Task facts, history, registry, usage and clock come from the flat request only.

| Scope fields | Merge rule |
| --- | --- |
| `profile`, `preferred`, `fallbacks` | Last supplied value wins. Lists are ordered model IDs. |
| `provider`, `model`, `effort`, `speed`, `pinned` | Each nonempty selector other than `auto` replaces a soft preference. `pinned: true` locks just the selectors present at that layer. A later soft choice cannot replace a pin. Conflicting pins or a pin without a target block. |
| `denied`, optional `required_capabilities` | Union across layers. Denials always win. |
| Optional `allowed` | Intersection of supplied model ID lists. An empty list blocks all. |
| Optional `min_quality`, `reserve_pct`, `weekly_reserve_pct` | Maximum explicit restriction across layers and profile. |
| Optional `cross_provider_review` | `prefer` by default, `off` or `require`. Once required, no later layer can relax it. |

## How the decision is made

### 1. Eligibility and quality

Apply the pins, registry checks, scope restrictions, required capabilities, context
and effort floor. Protect fresh allowance reserves before comparing viable routes.

`task_kind` normally requires a matching capability. Coding, code, engineering
and implementation accept code, coding, engineering or complex engineering skills.
Testing accepts tests, testing, test or coding skills. Complex engineering requires
`complex_engineering` or coding with `complex`. Omitted and `general` tasks have
no specialty requirement. `visual: true`, `visual_qa` and `graphics` require
`vision`, `visual` or `visual_qa`. Graphics also requires `graphics`.

Review applies to `role` reviewer or review, `task_kind` review or code_review,
or **optional** `stage` review, independent_review or final_review. Review requires
`review` or `code_review` capability. Supply **optional** `author_provider` for
independence. Requiring a different provider blocks if the author is unknown or
no independent candidate qualifies. Preferring one permits a same-provider fallback.
Implementation stages have no automatic provider alternation.

`risk` and `complexity` take low, medium (default), high or critical, or integers
0–3. Simple and complex are also accepted. Quality scores are local heuristics
on 0–100. **Optional model** `quality` overrides a default of 70, or 90 for
architecture, complex, complex_engineering, graphics or leadership capability.
The minimum is 60 for routine tasks, 70 for reviews, 80 for high complexity or
risk, architecture, complex engineering, graphics, coordinator/lead roles and final
review, and 90 for critical risk. The strictest applicable floor wins.

Automatic effort starts at medium, low for routine extraction or transformation,
and high for high/critical risk or final review. Critical risk prefers xhigh if
available. Otherwise take the first qualifying supported level in
`low, medium, high, xhigh, max` order. An explicit supported choice at or above
the minimum takes precedence.

### 2. Predicted elapsed time to verified acceptance

**Optional** `history` rows contain `model` and `elapsed_ms` for the first attempt.
Optional `provider`, `task_kind`, `stage`, `effort` and `speed` must match when
present. Each row contributes

```text
pass = elapsed_ms + verification_ms
total = pass + (corrections + one if accepted is false) × correction_ms
```

Verification and correction count default to zero. A correction includes
reverification and defaults to another pass. For an already measured full
acceptance time use it as `elapsed_ms` alone to avoid double counting. The
estimate uses the arithmetic mean. First attempts outside 1 ms through one day
are ignored. Verification and correction durations cap at one day each and
recorded corrections at 100. Without samples, **optional model** `estimated_ms`
sets the baseline. Defaults are 30, 60, 90 and 120 seconds for low, medium,
high and higher efforts. These defaults are cold-start assumptions.

Add a risk margin of `base × risk × (100 − quality) / 200` and 1% of base for
each whole percentage point of context occupancy above 50%. Switching away from
`session_model` costs 10 seconds plus 1 ms per ten input tokens up to 30 extra
seconds. Reviews waive that cost.

Live routing supplies history from `track_record` when `adaptive_routing` is
on. Each worker that reaches Council's `done` is recorded once with the model
and effort it ran, its first pass (start to first review, or to done when
unreviewed) as `elapsed_ms`, and its failed reviews as `corrections`. Rows are
scoped to the project, provider, task kind and stage, kept for 30 days, at most
the newest 20 per model, effort and speed, and a group with fewer than three is
withheld. A thread whose provider, model or effort changed between runs is
not recorded, the provider's confirmed effort beats the requested one, and
runs of unknown effort are never offered. They are never scoped to an account, so accounts share what was
learned; capacity still comes from usage.

With at least three matching samples at the automatically chosen effort and at
least three at a higher supported effort, the policy raises the effort when the
higher level predicts a sooner acceptance. It never goes below the floor and
never overrides an explicit or pinned effort.

`shadow::evaluate` compares the cold-start
decision with one informed by a T203 batch, and no launch path calls it. The host
states the project, subscription, workload and concurrency. Any row that lacks
those facts or differs from them rejects the batch. The policy predicts the same
default for a model with suppressed evidence as for an unmeasured one, so the
result marks them `withheld` and `cold_start` and is `comparable` only when every
eligible candidate was measured.

| Profile | Minimum quality | Reserve per window | Time tolerance |
| --- | ---: | ---: | ---: |
| balanced (default) | 60 | 5% | 10% |
| quality | 80 | 5% | 10% |
| performance | 60 | 2% | 0% |
| conservation | 60 | 15% | 35% |
| custom | 60 | 5% | 10% |

The **optional** top-level `custom` object sets `min_quality`, `reserve_pct`,
`weekly_reserve_pct` (defaults to the short reserve) and `time_tolerance_pct`
for the custom profile. Use integer percentages 0–100. `blocking: true` sets
tolerance to zero. All candidates compare against the **same** fastest qualifying
estimate plus its tolerance. No amount of spare allowance buys extra delay
beyond that ceiling.

### 3. Allowance relative to reset and ties

Supply `now_ms` and **optional** `usage` rows with `provider`, `observed_at_ms`,
`remaining_pct`, `weekly_remaining_pct`, `reset_at_ms` and **optional**
`weekly_reset_at_ms`. Times are Unix milliseconds. Percentages are remaining
fractions of the full window expressed on 0–100 and can be fractional.

Use the newest nonfuture observation per provider. A missing clock, missing data,
invalid percentage, observation older than 15 minutes or passed reset gives
unknown capacity for the affected window. A reset never implies a full refill.
A fresh reading at or below the protected reserve blocks the row, even on pins.
Usage never establishes account eligibility.

For each known window, subtract the reserve and the percentage of the period
remaining from the percentage available. Assume a five-hour short window and
seven-day week. Clamp time remaining to one window and use the full window if
the reset is unknown. Express headroom in basis points (100 per percentage
point). Use the tighter of two scores, deduct 500 from a lone score, or use
−7500 if both are unknown. These are conservative ranking assumptions. For
example, 20% left with one minute until reset has more short-window headroom
than 20% with four hours remaining.

Inside the time band, prefer independent review when applicable, then higher
headroom, ordered model choices (`model`, `preferred`, `fallbacks`), matching
soft provider, effort and speed, lower elapsed time and finally lexical model ID.
Unlisted eligible rows remain available unless restricted by `allowed`. There is
no fixed provider share or random tie-break.

## Reproduce the isolated checks

From a checkout with the lockfile dependencies cached, use the usual Cargo
target directory. No temporary module declaration is needed. The timed test
builds its synthetic input once, then measures the public function including
trace construction for seven candidates, two usage snapshots and 70 history rows.

```bash
cd src-tauri
time ~/.cargo/bin/cargo +1.94.0 build --offline --locked -p serde_json --release
time ~/.cargo/bin/rustc +1.94.0 --edition=2021 --test src/orchestration/policy.rs -D warnings -C overflow-checks=yes -L dependency=target/release/deps --extern serde_json=target/release/libserde_json.rlib -o target/release/policy-tests
time target/release/policy-tests
time ~/.cargo/bin/rustc +1.94.0 --edition=2021 --test src/orchestration/policy.rs -O -L dependency=target/release/deps --extern serde_json=target/release/libserde_json.rlib -o target/release/policy-tests
time target/release/policy-tests
time target/release/policy-tests --ignored --exact tests::routing_overhead --nocapture
```

One optimized Linux x86-64 cloud run took 250.022 ms for 10,000 calls
(25.002 µs mean). All 17 correctness tests passed in both builds. Timing varies
with hardware and load. This measures local routing overhead only. No live
model ID, quota, response time or acceptance rate was verified.

## Council workload replay

After compiling the test binary above, run from `src-tauri` with

```bash
time target/release/policy-tests tests::council_workload --nocapture --test-threads=1
```

Both tests call the real `route`. The nine rows are separate decisions. A replay
does not start workers, schedule concurrency or measure project completion time.

**Installed constraints.** The five concurrent workers used Codex cloud defaults
without model, effort or speed overrides. The executed model and remaining
allowances were unknown. The launcher can pass a model request on creation,
but there was no confirmed selectable model for this workload. With account
availability unknown and no selectable overrides, the replay blocks explicit
routing on all nine rows. All four selection fields are null. The five
historical default launches remain separate from these decisions.

**Hypothetical capability-enabled preview.** Codex CLI 0.178.0
`codex debug models --bundled` lists the IDs and efforts used here. The fixture
assumes subscription access, task skills and selectable standard speed. The
effort subsets are Astra medium/high/xhigh, Sol and Terra medium, Luna low.
It supplies neither usage observations nor acceptance history. The policy
and planner are modeled as bounded coding assignments, wiring and adapter
validation as high risk, integration and final review as critical and blocking.
Both profiles use the same task preferences and cold-start estimates.

| Assignment | Balanced | Conservation |
| --- | --- | --- |
| 191 launch wiring | Astra high | Astra high |
| 192 policy, 193 planner, 194 benchmark replay, 195 Svelte | Sol medium | Sol medium |
| 191 sole final integration | Astra xhigh | Astra xhigh |
| Adapter validation owner | Astra high | Astra high |
| Final review candidate | Astra xhigh | Astra xhigh |
| UI interaction check | Terra medium | Terra medium |

Luna's low-effort transformation role does not match this workload. No Claude
account was assumed. The review candidate is on the same provider as the author.
A strict cross-provider requirement blocks. A model choice alone cannot establish
reviewer independence. No execution or confirmed model is inferred from a preview.

Both profiles honor a Sol medium coding pin. Missing account evidence, paid
access, critical risk or a denial blocks that pin. Removing the pin while keeping
the denial permits Astra as fallback. A separate **synthetic** observation of
10% short and 60% weekly remaining selects Astra for critical engineering under
Balanced and blocks under Conservation (5% versus 15% reserves).

### Integration and review handoff

1. Keep 191 as sole integrator after the individual handoffs. Replace routing
   and planning placeholders, include the benchmark module and connect the UI.
   Filter registry and usage by the chosen account. Preserve unknown availability
   explicitly, including when a catalog omits a flag. Do not promote visibility
   to entitlement or a requested model to a confirmed model. Normalize input
   modalities separately from task skills and recheck launch support on resume.
2. Build the combined head and run offline tests first. The isolated test for
   194's `bench.rs` at `2fd6fc268cda68232c7b6944cfc6fe669d87b714` passed.
   For later approved local adapter validation, cap the entire exercise at eight
   short signed-in turns including retries. Compare the requested values to
   matching runner events and retain nulls for absent confirmations.
3. Check UI interactions, including blocked pins, unknown quotas and preview
   versus confirmation. Have a separate reviewer inspect the exact final head
   with fresh context. Recheck after changes and preserve all existing gates.
