# Native orchestration contract

Local Tauri commands use snake_case JSON and one argument `{input: Value}`. Errors reject with a message.

* `orchestration_get` reads one scope. Input is `{scope,provider?,project_id?,thread_id?}`. Global needs no IDs, provider requires claude or codex, project requires project_id, agent requires thread_id (including chat seat IDs). Optional provider on project/agent qualifies the scope.
* `orchestration_set` takes the same input plus `policy`. It replaces that scope for future launches. An empty object clears it. Both commands return `{policy,models,usage,agents}`. Policy is the stored override. Models and usage include account_id. Agents contain `{thread_id,provider,account_id,generation,requested_model,confirmed_model,effort,speed,reason}`. Null means unknown. Confirmation requires an event from that runner.
* `orchestration_preview` takes the scope, provider and optional replacement policy and returns `{status,provider,model,effort,speed,reason}`. No launch or settings writes. Without a selection the CLI keeps its default. Automatic routing is blocked until policy integration.

Policies accept profile (balanced, quality, performance, conservation, custom), provider, model, effort, speed, pinned, preferred, fallbacks and denied. Model is an exact request. Pinned requires model. Standard is the only enabled speed. Fast and Fable are unavailable. Account selection determines the backend. Use spawn_worker backend and account to delegate across providers. Explicit thread choices take precedence over agent, project, provider, global and legacy backend defaults. Provider-specific overrides win within a scope. Changed settings do not retune running processes.

## Sibling interfaces

Rust functions take &serde_json::Value and return serde_json::Value. policy::route extends policy input with role, task_kind, complexity, risk, visual, blocking, context_tokens, session_model, models, usage, history and now_ms. Model rows have id, provider, efforts, speeds, available, context_window and capabilities. Usage observations have provider, remaining_pct, weekly_remaining_pct, reset_at_ms and observed_at_ms, plus token counts when reported. Output matches preview (selected or blocked).

planner::plan takes profile, max_parallel, max_retries and tasks with id, objective, dependencies, files, status, priority, risk, task_kind, acceptance and attempts. Output contains ready, blocked, reviews and reason. Neither placeholder authorizes work.

## Launch and evidence details

The local database stores scope overrides independently of settings.toml. The project or global policy's provider supplies the default backend for spawn_worker when omitted. An explicit backend still selects its own account through the existing project picker. The tool accepts model, pinned, effort and speed alongside existing fields. A model supplied by the coordinator must be known to that account. Pinned conflicts and denied requests fail. Existing user-entered thread and backend model fields still accept CLI identifiers and aliases. A switch within the same account and backend can resume its session. Moving accounts starts with a handoff.

The preview accepts optional account_id to check an individual account. Agent previews use the thread or seat account when available. Without an account, an ID may be known on only one of several accounts. Launch rechecks the chosen account. A policy may be saved before discovery. An unconfirmed scoped model blocks launch. With no explicit model, preview reports blocked for automatic selection and ordinary launches retain their CLI default. Profile, preferred and fallbacks are stored for future routing.

Claude uses --model and --effort. Codex uses model and config.model_reasoning_effort for thread/start and thread/resume, or -m and a TOML -c override for exec. Standard means no acceleration requested. Codex cloud creation uses the existing -m support. A cloud reconnect keeps its original selection. Cloud effort overrides and changes to an existing cloud task's model are blocked.

The existing Codex account refresh also reads model/list. Claude IDs come from session initialization. An empty efforts list means no model-specific list was reported. Unknown context windows are null. The agents array contains the latest run per existing thread or seat, including project_id when associated. Effort and speed are requests. confirmed_effort is present only when reported. A model mismatch is recorded and fails the run, except for Claude family aliases resolving to that family.

Usage is a newest-first series of up to 128 observations per account. Each sample carries account_id, provider, observed_at_ms, remaining_pct, weekly_remaining_pct, reset_at_ms, weekly_reset_at_ms, input_tokens and output_tokens. Missing values are null. Runner observations also have thread_id and generation. Token basis is turn or session_total. Session totals are snapshots and must not be summed. These observations do not change scheduling or approval rules.
