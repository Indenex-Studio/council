# Native orchestration contract

Local Tauri commands use snake_case JSON and one argument `{input: Value}`. Errors reject with a message.

* `orchestration_get` reads one scope. Input is `{scope,provider?,project_id?,thread_id?}`. Global needs no IDs, provider requires claude or codex, project requires project_id, agent requires thread_id (including chat seat IDs). Optional provider on project/agent qualifies the scope.
* `orchestration_set` takes the same input plus `policy`. It replaces that scope for future launches. An empty object clears it. Both commands return `{policy,models,usage,agents}`. Policy is the stored override. Models and usage include account_id. Agents contain `{thread_id,provider,account_id,generation,requested_model,confirmed_model,effort,speed,reason}`. Null means unknown. Confirmation requires an event from that runner.
* `orchestration_preview` takes the scope, provider and optional replacement policy and returns `{status,provider,model,effort,speed,reason}`. No launch or settings writes. Without a selection the CLI keeps its default. Automatic routing is blocked until policy integration.

Policies accept profile (balanced, quality, performance, conservation, custom), provider, model, effort, speed, pinned, preferred, fallbacks and denied. Model is an exact request. Pinned requires model. Standard is the only enabled speed. Fast and Fable are unavailable. Account selection determines the backend. Use spawn_worker backend and account to delegate across providers. Explicit thread choices take precedence over agent, project, provider, global and legacy backend defaults. Provider-specific overrides win within a scope. Changed settings do not retune running processes.

## Sibling interfaces

Rust functions take &serde_json::Value and return serde_json::Value. policy::route extends policy input with role, task_kind, complexity, risk, visual, blocking, context_tokens, session_model, models, usage, history and now_ms. Model rows have id, provider, efforts, speeds, available, context_window and capabilities. Usage observations have provider, remaining_pct, weekly_remaining_pct, reset_at_ms and observed_at_ms, plus token counts when reported. Output matches preview (selected or blocked).

planner::plan takes profile, max_parallel, max_retries and tasks with id, objective, dependencies, files, status, priority, risk, task_kind, acceptance and attempts. Output contains ready, blocked, reviews and reason. Neither placeholder authorizes work.
