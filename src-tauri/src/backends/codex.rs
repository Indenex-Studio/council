//! Codex (`codex`) command plans and event parsing, for both `codex exec --json` (one turn per
//! process) and `codex app-server` (JSON-RPC over stdio, long-running).

use super::*;
use serde_json::json;

/// Features that give a Codex chat seat tools. Intersected with `codex features list` before use.
/// Features a Codex *worker* never needs: connectors, plugins, browser/computer control, images, pets.
/// Shell and file editing stay on; the sandbox and approvals limit them.
pub const WORKER_DISABLED_FEATURES: &[&str] = &[
    "apps", "plugins", "remote_plugin", "browser_use", "browser_use_external", "computer_use", "image_generation",
    "pets", "in_app_browser", "tool_suggest", "hooks", "skill_mcp_dependency_install", "multi_agent", "goals",
];

/// `codex app-server` refuses to start when a `-c` override can't apply to a server (seen for
/// plugin-provided ones: "invalid transport in `mcp_servers.cua_repl`"). Returns that server's name.
pub fn refused_mcp_override(stderr: &str) -> Option<String> {
    let i = stderr.find("mcp_servers.")?;
    let rest = &stderr[i + "mcp_servers.".len()..];
    let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect();
    (!name.is_empty() && stderr.contains("invalid transport")).then_some(name)
}

pub const CHAT_SEAT_DISABLED_FEATURES: &[&str] = &[
    "apps", "plugins", "remote_plugin", "browser_use", "browser_use_external", "computer_use", "image_generation",
    "goals", "multi_agent", "pets", "in_app_browser", "shell_tool", "unified_exec", "view_image", "tool_suggest",
    "hooks", "sleep_tool", "skill_mcp_dependency_install", "code_mode_host",
];

/// Parse `codex features list` output: first column of each line is a feature name.
pub fn parse_feature_names(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.split_whitespace().next()).filter(|n| n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).map(String::from).collect()
}

fn sandbox(spec: &LaunchSpec) -> &'static str {
    if spec.role == Role::ChatSeat || spec.role == Role::Coordinator || spec.profile == PermissionProfile::ReadOnly {
        "read-only"
    } else {
        "workspace-write"
    }
}

fn approval_policy(spec: &LaunchSpec) -> &'static str {
    // Chat seats can't do anything that would need approval. `codex exec` rejects every approval
    // request anyway (see cli-notes), so asking would only produce noise there.
    if spec.role == Role::ChatSeat || spec.input == InputMode::OneShot {
        "never"
    } else {
        "on-request"
    }
}

/// TOML string literal for `-c key=value`.
fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn mcp_overrides(m: &McpLaunch) -> Vec<String> {
    let args = toml::Value::Array(m.args.iter().map(|a| toml::Value::String(a.clone())).collect());
    let env: toml::map::Map<String, toml::Value> = m.env.iter().map(|(k, v)| (k.clone(), toml::Value::String(v.clone()))).collect();
    vec![
        "-c".into(),
        format!("mcp_servers.council.command={}", toml_str(&m.command.to_string_lossy())),
        "-c".into(),
        format!("mcp_servers.council.args={args}"),
        "-c".into(),
        format!("mcp_servers.council.env={}", toml::Value::Table(env)),
        // ask_user may wait minutes for the user.
        "-c".into(),
        "mcp_servers.council.tool_timeout_sec=900".into(),
        // Codex otherwise asks (an MCP elicitation) before every call, which a headless session can't
        // answer, so every Council tool call failed. Council's tools check with the user themselves
        // before changing anything (ask_user, approvals), so they are trusted here.
        "-c".into(),
        "mcp_servers.council.default_tools_approval_mode=\"approve\"".into(),
    ]
}

/// `-c` overrides that add one of the user's shared MCP servers to this Codex session.
fn shared_overrides(m: &crate::settings::McpServer) -> Vec<String> {
    let n = &m.name;
    let mut v = vec![];
    match (&m.command, &m.url) {
        (Some(c), _) => {
            let args = toml::Value::Array(m.args.iter().map(|a| toml::Value::String(a.clone())).collect());
            let env: toml::map::Map<String, toml::Value> = m.env.iter().map(|(k, x)| (k.clone(), toml::Value::String(x.clone()))).collect();
            v.extend(["-c".into(), format!("mcp_servers.{n}.command={}", toml_str(c))]);
            v.extend(["-c".into(), format!("mcp_servers.{n}.args={args}")]);
            if !env.is_empty() {
                v.extend(["-c".into(), format!("mcp_servers.{n}.env={}", toml::Value::Table(env))]);
            }
        }
        (None, Some(u)) => v.extend(["-c".into(), format!("mcp_servers.{n}.url={}", toml_str(u))]),
        _ => return v,
    }
    // As for Claude workers: shared tools are used without asking (see Settings → Rules and tools).
    v.extend(["-c".into(), format!("mcp_servers.{n}.default_tools_approval_mode=\"approve\"")]);
    v
}

pub fn plan(spec: &LaunchSpec) -> CommandPlan {
    let mut a: Vec<String> = vec![];
    match spec.input {
        InputMode::Streaming => {
            a.extend(["app-server".into(), "--listen".into(), "stdio://".into()]);
            for f in &spec.disable_features {
                a.extend(["--disable".into(), f.clone()]);
            }
            for n in &spec.disable_mcp {
                // A discovered server named council must not disable our session override.
                if n == "council" && spec.mcp.is_some() {
                    continue;
                }
                if n.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
                    a.extend(["-c".into(), format!("mcp_servers.{n}.enabled=false")]);
                }
            }
            if spec.web_research {
                a.extend(["-c".into(), "web_search=\"live\"".into()]);
            }
            for m in &spec.mcp_servers {
                a.extend(shared_overrides(m));
            }
            if let Some(m) = &spec.mcp {
                a.extend(mcp_overrides(m));
            }
        }
        InputMode::OneShot => {
            a.push("exec".into());
            if spec.resume.is_some() {
                // `exec resume` has no -s / -C: sandbox comes from config, cwd from the process.
                a.push("resume".into());
                a.extend(["-c".into(), format!("sandbox_mode={}", toml_str(sandbox(spec)))]);
            } else {
                a.extend(["-s".into(), sandbox(spec).into(), "-C".into(), spec.cwd.to_string_lossy().into_owned()]);
            }
            a.extend(["--json".into(), "--skip-git-repo-check".into()]);
            a.extend(["-c".into(), format!("approval_policy={}", toml_str(approval_policy(spec)))]);
            if spec.role == Role::ChatSeat {
                // Chat seats get no tools: drop the user's own MCP servers and plugins (auth still comes from
                // CODEX_HOME), web search, and the built-in tool features (see cli-notes).
                a.push("--ignore-user-config".into());
                a.extend(["-c".into(), "web_search=\"disabled\"".into()]);
                // A project group chat seat keeps the shell to read the repo; the read-only sandbox and
                // approval "never" stop it changing anything or reaching the network.
                let keep: &[&str] = if spec.read_repo { &["shell_tool", "unified_exec", "code_mode_host"] } else { &[] };
                for f in spec.disable_features.iter().filter(|f| !keep.contains(&f.as_str())) {
                    a.extend(["--disable".into(), f.clone()]);
                }
            }
            if spec.web_research && spec.role != Role::ChatSeat {
                a.extend(["-c".into(), "web_search=\"live\"".into()]);
            }
            if spec.ephemeral {
                a.push("--ephemeral".into());
            }
            if let Some(e) = &spec.effort {
                a.extend(["-c".into(), format!("model_reasoning_effort={}", toml_str(e))]);
            }
            if let Some(m) = &spec.model {
                a.extend(["-m".into(), m.clone()]);
            }
            if let Some(m) = &spec.mcp {
                a.extend(mcp_overrides(m));
            }
            if spec.resume.is_none() && sandbox(spec) == "workspace-write" {
                for d in &spec.extra_dirs {
                    a.extend(["--add-dir".into(), d.to_string_lossy().into_owned()]);
                }
            }
            if let Some(id) = &spec.resume {
                a.push(id.clone());
            }
            a.push("-".into()); // prompt on stdin
        }
    }
    let (mut env_set, env_remove) = account_env(&spec.account);
    env_set.extend(spec.env_extra.iter().cloned());
    CommandPlan { program: spec.program.clone(), args: a.into_iter().map(OsString::from).collect(), env_set, env_remove, cwd: spec.cwd.clone(), preamble: None, background: false }
}

// ---- app-server JSON-RPC messages -------------------------------------------------------------

pub fn rpc_request(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}
pub fn rpc_notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}
pub fn rpc_result(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

pub fn initialize_params() -> Value {
    json!({"clientInfo": {"name": "council", "title": "Council", "version": env!("CARGO_PKG_VERSION")}})
}

/// For sessions that run turns. Choosing a permission profile after the start (`resting_profile`) is
/// part of Codex's experimental API; the notifications that adds are of no use here.
pub fn session_initialize_params() -> Value {
    let mut p = initialize_params();
    p["capabilities"] = json!({"experimentalApi": true, "optOutNotificationMethods": ["thread/settings/updated"]});
    p
}

/// The permission profile Council defines for each session. Only that session knows it.
pub const COUNCIL_PROFILE: &str = "council";

/// The built-in profile a chat is left with. Codex saves the profile's name with the chat, and other
/// apps (ChatGPT) refuse to open a chat whose profile isn't in the user's own config. This is the
/// profile Council's own one extends.
pub fn resting_profile(spec: &LaunchSpec) -> &'static str {
    if sandbox(spec) == "workspace-write" { ":workspace" } else { ":read-only" }
}

/// Changes the profile of later turns, and the one saved with the chat. A running turn keeps its own.
pub fn profile_update_params(thread_id: &str, profile: &str) -> Value {
    json!({"threadId": thread_id, "permissions": profile})
}

pub fn thread_start_params(spec: &LaunchSpec) -> Value {
    // Always Codex's permission profiles: the older sandbox settings keep a worktree's own Git folder
    // read-only (every `git add`/`git commit` asked the user), and naming it there stops the sandbox
    // starting at all. The older settings below stay for reference and tests.
    if spec.role != Role::ChatSeat {
        return with_sites(spec);
    }
    // Writable: the worktree only (not /tmp or $TMPDIR), and no network without asking.
    let mut p = json!({
        "cwd": spec.cwd,
        "sandbox": sandbox(spec),
        "approvalPolicy": approval_policy(spec),
        "config": {"sandbox_workspace_write": {"network_access": false, "exclude_slash_tmp": true, "exclude_tmpdir_env_var": true}},
    });
    if !spec.writable_roots.is_empty() && sandbox(spec) == "workspace-write" {
        p["config"]["sandbox_workspace_write"]["writable_roots"] = json!(spec.writable_roots);
    }
    if let Some(e) = &spec.effort {
        p["config"]["model_reasoning_effort"] = json!(e);
    }
    if let Some(m) = &spec.model {
        p["model"] = json!(m);
    }
    if let Some(s) = &spec.system_append {
        p["developerInstructions"] = json!(s);
    }
    p
}

/// With allowed websites: Codex's permission profiles instead of the older sandbox settings (only
/// profiles can limit the network by domain; the two don't mix). The same filesystem rules as above, plus
/// network through Codex's proxy, which lets only the allowed domains through.
fn with_sites(spec: &LaunchSpec) -> Value {
    let base = resting_profile(spec);
    let mut fs = serde_json::Map::new();
    // The system temp folder stays off limits, unless TMPDIR is the worker's own folder in its worktree
    // (":tmpdir" follows TMPDIR, so denying it would block that folder too).
    if !spec.env_extra.iter().any(|(k, _)| k == "TMPDIR") {
        fs.insert(":tmpdir".into(), json!("deny"));
    }
    fs.insert(":slash_tmp".into(), json!("deny"));
    if base == ":workspace" {
        for r in &spec.writable_roots {
            fs.insert(r.to_string_lossy().into_owned(), json!("write"));
        }
    }
    let domains: serde_json::Map<String, Value> = spec.allowed_sites.iter().filter_map(|d| crate::settings::codex_site_pattern(d)).map(|d| (d, json!("allow"))).collect();
    // Network only to the allowed websites, through Codex's proxy; none at all without any.
    let network = if domains.is_empty() { json!({"enabled": false}) } else { json!({"enabled": true, "domains": domains}) };
    let mut p = json!({
        "cwd": spec.cwd,
        "approvalPolicy": approval_policy(spec),
        "config": {
            "default_permissions": COUNCIL_PROFILE,
            "permissions": {COUNCIL_PROFILE: {
                "description": "Council worker",
                "extends": base,
                "filesystem": fs,
                "network": network,
            }},
        },
    });
    if !domains.is_empty() {
        p["config"]["features"] = json!({"network_proxy": true});
    }
    if let Some(e) = &spec.effort {
        p["config"]["model_reasoning_effort"] = json!(e);
    }
    if let Some(m) = &spec.model {
        p["model"] = json!(m);
    }
    if let Some(s) = &spec.system_append {
        p["developerInstructions"] = json!(s);
    }
    p
}

pub fn thread_resume_params(spec: &LaunchSpec, thread_id: &str) -> Value {
    let mut p = thread_start_params(spec);
    p["threadId"] = json!(thread_id);
    p
}

/// Inline images work over device stdio too. No host path crosses SSH.
fn input(prompt: &Prompt) -> Result<Value> {
    let mut v = vec![json!({"type":"text", "text":prompt.body()})];
    for path in &prompt.images {
        let (mime, data) = encoded_image(path)?;
        v.push(json!({"type":"image", "url":format!("data:{mime};base64,{data}")}));
    }
    Ok(json!(v))
}

pub fn turn_steer_params(thread_id: &str, turn_id: &str, prompt: &Prompt) -> Result<Value> {
    Ok(json!({"threadId": thread_id, "expectedTurnId": turn_id, "input": input(prompt)?}))
}

pub fn turn_interrupt_params(thread_id: &str, turn_id: &str) -> Value {
    json!({"threadId": thread_id, "turnId": turn_id})
}

pub fn turn_start_params(thread_id: &str, prompt: &Prompt) -> Result<Value> {
    Ok(json!({"threadId": thread_id, "input": input(prompt)?}))
}

/// Answer to `item/commandExecution/requestApproval` or `item/fileChange/requestApproval`.
pub fn approval_result(allow: bool) -> Value {
    json!({"decision": if allow { "accept" } else { "decline" }})
}

/// The answer to an approval request, from the decisions it offers (`availableDecisions`; e.g. input to
/// a running terminal offers only accept and cancel).
pub fn approval_decision(input: &Value, allow: bool, remember: bool) -> Value {
    if input["_meta"]["codex_approval_kind"] == "mcp_tool_call" {
        return if allow { json!({"action": "accept", "content": {}}) } else { json!({"action": "decline"}) };
    }
    let offered: Vec<&str> = input["availableDecisions"].as_array().map(|a| a.iter().filter_map(|d| d.as_str()).collect()).unwrap_or_default();
    let has = |d: &str| offered.is_empty() || offered.contains(&d);
    let d = match (allow, remember) {
        (true, true) if has("acceptForSession") => "acceptForSession",
        (true, _) => "accept",
        (false, _) if has("decline") => "decline",
        (false, _) => "cancel",
    };
    json!({"decision": d})
}

fn codex_error(info: &Value, message: &str) -> BackendError {
    match info.as_str() {
        Some("usageLimitExceeded") | Some("rateLimitExceeded") | Some("sessionBudgetExceeded") => BackendError::UsageLimit,
        Some("unauthorized") => BackendError::NotSignedIn,
        _ => classify_error_text(message),
    }
}

fn item_events(item: &Value, completed: bool) -> Vec<BackendEvent> {
    let id = item["id"].as_str().unwrap_or("").to_string();
    match item["type"].as_str().unwrap_or("") {
        // exec mode uses snake_case types, app-server camelCase.
        "agentMessage" | "agent_message" if completed => vec![BackendEvent::AssistantText {
            text: item["text"].as_str().unwrap_or("").into(),
            final_answer: item["phase"] == "final_answer",
        }],
        "commandExecution" | "command_execution" => {
            if completed {
                let status = item["status"].as_str().unwrap_or("");
                let output = item["aggregatedOutput"].as_str().or(item["aggregated_output"].as_str()).unwrap_or("").to_string();
                let is_error = status == "declined" || status == "failed" || item["exitCode"].as_i64().or(item["exit_code"].as_i64()).is_some_and(|c| c != 0);
                vec![BackendEvent::ToolResult { id, output: if output.is_empty() { status.to_string() } else { output }, is_error }]
            } else {
                let cmd = item["command"].as_str().unwrap_or("").to_string();
                vec![BackendEvent::ToolCall { id, kind: ToolKind::Command, title: cmd, input: item.clone() }]
            }
        }
        "fileChange" | "file_change" => {
            let paths: Vec<&str> = item["changes"].as_array().into_iter().flatten().filter_map(|c| c["path"].as_str()).collect();
            if completed {
                vec![BackendEvent::ToolResult { id, output: item["status"].as_str().unwrap_or("").into(), is_error: item["status"] == "failed" || item["status"] == "declined" }]
            } else {
                vec![BackendEvent::ToolCall { id, kind: ToolKind::Edit, title: format!("Edit {}", paths.join(", ")), input: item.clone() }]
            }
        }
        "mcpToolCall" | "mcp_tool_call" if !completed => {
            let t = format!("{}.{}", item["server"].as_str().unwrap_or(""), item["tool"].as_str().unwrap_or(""));
            vec![BackendEvent::ToolCall { id, kind: ToolKind::Mcp, title: t, input: item.clone() }]
        }
        "mcpToolCall" | "mcp_tool_call" => vec![BackendEvent::ToolResult { id, output: item["status"].as_str().unwrap_or("").into(), is_error: item["status"] == "failed" }],
        // Web search runs on OpenAI's side: one item per search or page opened.
        "webSearch" | "web_search" if !completed => vec![],
        "webSearch" | "web_search" => {
            let act = &item["action"];
            let title = match act["type"].as_str().unwrap_or("") {
                "openPage" | "open_page" => format!("Read {}", act["url"].as_str().unwrap_or("a web page")),
                "findInPage" | "find_in_page" => format!("Find \"{}\" in {}", act["pattern"].as_str().unwrap_or(""), act["url"].as_str().unwrap_or("a page")),
                _ => format!("Search the web: {}", item["query"].as_str().or(act["query"].as_str()).unwrap_or("")),
            };
            vec![BackendEvent::ToolCall { id: id.clone(), kind: ToolKind::Search, title, input: item.clone() }, BackendEvent::ToolResult { id, output: "done".into(), is_error: false }]
        }
        "todo_list" if completed => vec![BackendEvent::Plan {
            items: item["items"].as_array().into_iter().flatten().map(|t| TodoItem {
                text: t["text"].as_str().unwrap_or("").into(),
                status: if t["completed"].as_bool().unwrap_or(false) { "completed".into() } else { "pending".into() },
            }).collect(),
        }],
        _ => vec![],
    }
}

// Use the same evidence for live and retained cloud events. Neither a
// busy rejection nor a transport diagnostic is a terminal turn failure.
pub(crate) fn rejected_busy(message: &str) -> bool {
    message.lines().any(|l| l.trim().trim_start_matches("Error: ").eq_ignore_ascii_case("remote thread already has an active turn"))
}

pub(crate) fn stream_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    ["stream ended", "stream disconnected", "reconnect", "connection reset", "timed out", "transport error"]
        .iter().any(|s| lower.contains(s))
}

/// `codex exec --json` line.
pub fn parse_exec_line(line: &str) -> Vec<BackendEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    match v["type"].as_str().unwrap_or("") {
        "thread.started" => vec![BackendEvent::Started { session_id: v["thread_id"].as_str().unwrap_or("").into(), model: None }],
        "item.started" => item_events(&v["item"], false),
        "item.completed" => item_events(&v["item"], true),
        "turn.completed" => vec![BackendEvent::TurnDone { ok: true, text: None, error: None, message: None }],
        "turn.failed" => {
            let msg = v["error"]["message"].as_str().unwrap_or("turn failed").to_string();
            vec![BackendEvent::TurnDone { ok: false, text: None, error: Some(classify_error_text(&msg)), message: Some(msg) }]
        }
        "error" => {
            let msg = v["message"].as_str().unwrap_or("error").to_string();
            vec![BackendEvent::Error { error: classify_error_text(&msg), message: msg }]
        }
        _ => vec![],
    }
}

/// One app-server message (notification or server request). Responses to our own requests are
/// handled by the session, not here.
pub fn parse_appserver(v: &Value) -> Vec<BackendEvent> {
    let p = &v["params"];
    let Some(method) = v["method"].as_str() else { return vec![] };
    let is_request = v.get("id").is_some();
    match method {
        "thread/started" => vec![BackendEvent::Started {
            session_id: p["thread"]["id"].as_str().unwrap_or("").into(),
            model: p["thread"]["model"].as_str().map(String::from),
        }],
        "item/agentMessage/delta" => vec![BackendEvent::TextDelta { text: p["delta"].as_str().unwrap_or("").into() }],
        "item/started" => item_events(&p["item"], false),
        "item/completed" => item_events(&p["item"], true),
        "turn/plan/updated" => vec![BackendEvent::Plan {
            items: p["plan"].as_array().into_iter().flatten().map(|s| TodoItem {
                text: s["step"].as_str().unwrap_or("").into(),
                status: s["status"].as_str().unwrap_or("pending").into(),
            }).collect(),
        }],
        "turn/completed" => {
            let t = &p["turn"];
            let ok = t["status"] == "completed";
            let text = t["items"].as_array().into_iter().flatten().filter(|i| i["type"] == "agentMessage").filter_map(|i| i["text"].as_str()).last().map(String::from);
            let (error, message) = if ok {
                (None, None)
            } else {
                let msg = t["error"]["message"].as_str().unwrap_or(t["status"].as_str().unwrap_or("failed")).to_string();
                (Some(codex_error(&t["error"]["codexErrorInfo"], &msg)), Some(msg))
            };
            vec![BackendEvent::TurnDone { ok, text, error, message }]
        }
        "error" => {
            let msg = p["error"]["message"].as_str().unwrap_or("error").to_string();
            vec![BackendEvent::Error { error: codex_error(&p["error"]["codexErrorInfo"], &msg), message: msg }]
        }
        "account/rateLimits/updated" => {
            let r = &p["rateLimits"];
            vec![BackendEvent::RateLimit {
                limited: r["spendControlReached"].as_bool().unwrap_or(false) || r["primary"]["usedPercent"].as_f64().is_some_and(|u| u >= 100.0),
                used_pct: r["primary"]["usedPercent"].as_f64(),
                resets_at: r["primary"]["resetsAt"].as_i64(),
            }]
        }
        // Codex asks before an MCP tool call from its own config (e.g. a browser bridge) as an
        // elicitation; answered like any approval (accept/decline). Other elicitations stay refused.
        "mcpServer/elicitation/request" if is_request && p["_meta"]["codex_approval_kind"] == "mcp_tool_call" => {
            let server = p["serverName"].as_str().unwrap_or("a tool server");
            let tool = p["_meta"]["tool_name"].as_str().unwrap_or("a tool");
            vec![BackendEvent::ApprovalNeeded { id: v["id"].to_string(), tool: "mcpToolCall".into(), summary: format!("Use {server}: {tool}"), input: p.clone() }]
        }
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" | "item/permissions/requestApproval" if is_request => {
            let summary = p["reason"].as_str().or(p["command"].as_str()).unwrap_or(method).to_string();
            vec![BackendEvent::ApprovalNeeded { id: v["id"].to_string(), tool: method.trim_start_matches("item/").trim_end_matches("/requestApproval").into(), summary, input: p.clone() }]
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::spec;
    use super::*;

    #[test]
    fn orchestration_effort_on_exec_and_rpc_resume() {
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::ReadOnly);
        s.effort = Some("high".into());
        s.model = Some("fake".into());
        let params = thread_resume_params(&s, "session");
        assert_eq!(params["config"]["model_reasoning_effort"], "high");
        assert_eq!(params["model"], "fake");
        s.input = InputMode::OneShot;
        s.resume = Some("session".into());
        assert!(plan(&s).args_str().windows(2).any(|w| w == ["-c", r#"model_reasoning_effort="high""#]));
    }

    #[test]
    fn chat_seat_exec_exact_arguments() {
        let mut s = spec(BackendKind::Codex, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        s.input = InputMode::OneShot;
        s.disable_features = vec!["apps".into(), "shell_tool".into()];
        let p = plan(&s);
        assert_eq!(
            p.args_str(),
            [
                "exec", "-s", "read-only", "-C", "/w", "--json", "--skip-git-repo-check", "-c", "approval_policy=\"never\"",
                "--ignore-user-config", "-c", "web_search=\"disabled\"", "--disable", "apps", "--disable", "shell_tool", "-",
            ]
        );
        assert_eq!(p.env_remove, vec!["CODEX_HOME"]);
        assert_eq!(p.cwd, PathBuf::from("/w"));
    }

    #[test]
    fn exec_resume_uses_config_for_sandbox() {
        let mut s = spec(BackendKind::Codex, Some("/h/.codex2"), Role::ChatSeat, PermissionProfile::ReadOnly);
        s.input = InputMode::OneShot;
        s.resume = Some("tid".into());
        s.model = Some("gpt-x".into());
        assert_eq!(
            plan(&s).args_str(),
            [
                "exec", "resume", "-c", "sandbox_mode=\"read-only\"", "--json", "--skip-git-repo-check", "-c", "approval_policy=\"never\"",
                "--ignore-user-config", "-c", "web_search=\"disabled\"", "-m", "gpt-x", "tid", "-",
            ]
        );
    }

    #[test]
    fn worker_exec_workspace_write_with_files_dir() {
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.input = InputMode::OneShot;
        s.extra_dirs = vec!["/p/files".into()];
        let a = plan(&s).args_str();
        assert_eq!(&a[1..5], ["-s", "workspace-write", "-C", "/w"]);
        assert!(a.windows(2).any(|w| w == ["--add-dir", "/p/files"]));
        assert!(!a.contains(&"--ignore-user-config".to_string()));
    }

    #[test]
    fn app_server_plan_and_thread_params() {
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.mcp = Some(McpLaunch { command: "/bin/council".into(), args: vec!["mcp".into()], env: vec![("COUNCIL_TOKEN".into(), "t".into())] });
        let a = plan(&s).args_str();
        assert_eq!(&a[..3], ["app-server", "--listen", "stdio://"]);
        assert!(a.contains(&"mcp_servers.council.command=\"/bin/council\"".to_string()));
        assert!(a.contains(&"mcp_servers.council.args=[\"mcp\"]".to_string()));
        assert!(a.iter().any(|x| x.starts_with("mcp_servers.council.env=") && x.contains("COUNCIL_TOKEN")));
        assert!(a.contains(&"mcp_servers.council.default_tools_approval_mode=\"approve\"".to_string()), "tool calls would otherwise wait for an approval nobody can give");
        assert!(!a.iter().any(|x| x.contains("ws://") || x.contains("unix://")), "never a socket or port");
        // Workers always get a permission profile: the worktree, the repo's Git folders, no /tmp, no network.
        let t = thread_start_params(&s);
        let c = &t["config"]["permissions"]["council"];
        assert_eq!(t["config"]["default_permissions"], "council");
        assert_eq!(c["extends"], ":workspace");
        assert_eq!(c["filesystem"][":slash_tmp"], "deny");
        assert_eq!(c["network"]["enabled"], false);
        assert!(t["config"].get("features").is_none(), "no network proxy without allowed websites");
        assert!(t.get("sandbox").is_none());
        assert_eq!(t["approvalPolicy"], "on-request");
        assert_eq!(thread_resume_params(&s, "tid")["threadId"], "tid");
        assert_eq!(resting_profile(&s), ":workspace");
        assert_eq!(session_initialize_params()["capabilities"]["experimentalApi"], true);
        let mut s3 = s.clone();
        s3.writable_roots = vec!["/repo/.git".into(), "/repo/.git/worktrees/x".into()];
        let f = &thread_start_params(&s3)["config"]["permissions"]["council"]["filesystem"];
        assert_eq!(f["/repo/.git"], "write");
        assert_eq!(f["/repo/.git/worktrees/x"], "write");
        let s2 = spec(BackendKind::Codex, None, Role::Coordinator, PermissionProfile::EditAndPush);
        assert_eq!(thread_start_params(&s2)["config"]["permissions"]["council"]["extends"], ":read-only");
    }

    #[test]
    fn own_tmpdir_is_not_denied() {
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.allowed_sites = vec!["example.com".into()];
        assert_eq!(thread_start_params(&s)["config"]["permissions"]["council"]["filesystem"][":tmpdir"], "deny");
        s.env_extra = vec![("TMPDIR".into(), "/w/.council-tmp".into())];
        let t = thread_start_params(&s);
        assert!(t["config"]["permissions"]["council"]["filesystem"].get(":tmpdir").is_none());
        assert_eq!(t["config"]["permissions"]["council"]["filesystem"][":slash_tmp"], "deny");
        assert!(plan(&s).env_set.iter().any(|(k, v)| k == "TMPDIR" && v == "/w/.council-tmp"));
    }

    #[test]
    fn mcp_tool_call_elicitations_are_approvals() {
        let req = json!({"jsonrpc": "2.0", "id": 4, "method": "mcpServer/elicitation/request", "params": {"threadId": "t", "serverName": "claude-in-firefox", "mode": "form", "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "javascript_tool"}}});
        let ev = parse_appserver(&req);
        assert!(matches!(&ev[0], BackendEvent::ApprovalNeeded { tool, summary, .. } if tool == "mcpToolCall" && summary == "Use claude-in-firefox: javascript_tool"), "{ev:?}");
        let p = &req["params"];
        assert_eq!(approval_decision(p, true, true), json!({"action": "accept", "content": {}}));
        assert_eq!(approval_decision(p, false, false), json!({"action": "decline"}));
        let other = json!({"jsonrpc": "2.0", "id": 5, "method": "mcpServer/elicitation/request", "params": {"serverName": "x", "_meta": {}}});
        assert!(parse_appserver(&other).is_empty(), "other elicitations stay refused");
    }

    #[test]
    fn web_research_turns_on_live_search() {
        let mut s = spec(BackendKind::Codex, None, Role::Coordinator, PermissionProfile::ReadOnly);
        s.input = InputMode::Streaming;
        assert!(!plan(&s).args_str().iter().any(|x| x.contains("web_search")));
        s.web_research = true;
        assert!(plan(&s).args_str().iter().any(|x| x == "web_search=\"live\""));
        assert_eq!(thread_start_params(&s)["config"]["permissions"]["council"]["network"]["enabled"], false, "search runs on OpenAI's side; the sandbox keeps no network");
        let ev = parse_appserver(&json!({"method": "item/completed", "params": {"item": {"type": "webSearch", "id": "w1", "query": "godot latest", "action": {"type": "search", "query": "godot latest"}}}}));
        assert!(matches!(&ev[0], BackendEvent::ToolCall { kind: ToolKind::Search, title, .. } if title == "Search the web: godot latest"), "{ev:?}");
        let ev = parse_appserver(&json!({"method": "item/completed", "params": {"item": {"type": "webSearch", "id": "w2", "query": "", "action": {"type": "openPage", "url": "https://godotengine.org"}}}}));
        assert!(matches!(&ev[0], BackendEvent::ToolCall { title, .. } if title == "Read https://godotengine.org"));
    }

    #[test]
    fn allowed_sites_use_a_permission_profile() {
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.allowed_sites = vec!["godotengine.org".into(), "*.github.io".into(), "bad site".into()];
        s.writable_roots = vec!["/repo/.git".into(), "/repo/.git/worktrees/x".into()];
        let t = thread_start_params(&s);
        assert!(t.get("sandbox").is_none(), "profiles and the older sandbox settings don't mix");
        let c = &t["config"];
        assert_eq!(c["default_permissions"], "council");
        assert_eq!(c["features"]["network_proxy"], true);
        let p = &c["permissions"]["council"];
        assert_eq!(p["extends"], ":workspace");
        assert_eq!(p["filesystem"][":slash_tmp"], "deny");
        assert_eq!(p["filesystem"][":tmpdir"], "deny");
        assert_eq!(p["filesystem"]["/repo/.git/worktrees/x"], "write");
        assert_eq!(p["network"]["enabled"], true);
        let d = p["network"]["domains"].as_object().unwrap();
        assert_eq!(d.keys().cloned().collect::<Vec<_>>(), ["**.godotengine.org", "*.github.io"]);
        assert!(d.values().all(|v| v == "allow"));
        assert_eq!(thread_resume_params(&s, "tid")["threadId"], "tid");
        let mut r = s.clone();
        r.profile = PermissionProfile::ReadOnly;
        let p = &thread_start_params(&r)["config"]["permissions"]["council"];
        assert_eq!(p["extends"], ":read-only");
        assert!(p["filesystem"].get("/repo/.git").is_none(), "read-only workers get no writable folders");
    }

    #[test]
    fn parses_exec_samples() {
        for f in [include_str!("../../../docs/samples/codex-chat.jsonl"), include_str!("../../../docs/samples/codex-resume.jsonl")] {
            let ev: Vec<_> = f.lines().flat_map(parse_exec_line).collect();
            assert!(matches!(&ev[0], BackendEvent::Started { session_id, .. } if session_id == "01a28554-36f9-7003-bb81-cba00461671b"));
            assert!(ev.iter().any(|e| matches!(e, BackendEvent::AssistantText { text, final_answer: true } if text == "pong")));
            assert!(matches!(ev.last(), Some(BackendEvent::TurnDone { ok: true, .. })));
        }
    }

    #[test]
    fn parses_appserver_sample() {
        let ev: Vec<_> = include_str!("../../../docs/samples/codex-appserver.jsonl")
            .lines()
            .filter(|l| !l.starts_with(">> "))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .flat_map(|v| parse_appserver(&v))
            .collect();
        assert!(matches!(&ev[0], BackendEvent::Started { session_id, .. } if session_id == "01a28554-c9d4-7e70-bf57-e3a891134ac0"));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::TextDelta { .. })));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::ToolCall { kind: ToolKind::Command, title, .. } if title.contains("touch made.txt"))));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::ApprovalNeeded { id, .. } if id == "0")));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::ToolResult { is_error: true, .. })), "declined command");
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::RateLimit { used_pct: Some(u), limited: false, .. } if *u == 46.0)));
        assert!(matches!(ev.last(), Some(BackendEvent::TurnDone { ok: true, text: Some(t), .. }) if t.contains("Permission denied")));
    }

    /// Hand-made fixtures for states that can't be recorded safely.
    #[test]
    fn parses_error_fixtures() {
        let v: Value = serde_json::from_str(r#"{"method":"turn/completed","params":{"turn":{"status":"failed","items":[],"error":{"message":"You've hit your usage limit","codexErrorInfo":"usageLimitExceeded"}}}}"#).unwrap();
        assert!(matches!(&parse_appserver(&v)[0], BackendEvent::TurnDone { ok: false, error: Some(BackendError::UsageLimit), .. }));
        let v: Value = serde_json::from_str(r#"{"method":"error","params":{"error":{"message":"401","codexErrorInfo":"unauthorized"}}}"#).unwrap();
        assert!(matches!(&parse_appserver(&v)[0], BackendEvent::Error { error: BackendError::NotSignedIn, .. }));
        let ev = parse_exec_line(r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. Try again later."}}"#);
        assert!(matches!(&ev[0], BackendEvent::TurnDone { ok: false, error: Some(BackendError::UsageLimit), .. }));
    }

    #[test]
    fn project_group_seat_keeps_read_only_shell() {
        let mut s = spec(BackendKind::Codex, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        s.input = InputMode::OneShot;
        s.disable_features = vec!["apps".into(), "shell_tool".into(), "unified_exec".into(), "code_mode_host".into()];
        let off = |s: &LaunchSpec| plan(s).args_str().windows(2).filter(|w| w[0] == "--disable").map(|w| w[1].clone()).collect::<Vec<_>>();
        assert_eq!(off(&s), ["apps", "shell_tool", "unified_exec", "code_mode_host"]);
        s.read_repo = true;
        assert_eq!(off(&s), ["apps"]);
        let a = plan(&s).args_str();
        assert!(a.windows(2).any(|w| w[0] == "-s" && w[1] == "read-only"));
        assert!(a.contains(&"approval_policy=\"never\"".to_string()));
        assert!(a.contains(&"--ignore-user-config".to_string()));
    }

    #[test]
    fn ephemeral_and_feature_list() {
        let mut s = spec(BackendKind::Codex, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        s.input = InputMode::OneShot;
        s.ephemeral = true;
        assert!(plan(&s).args_str().contains(&"--ephemeral".to_string()));
        let names = parse_feature_names("apps                stable   true\nshell_tool  stable true\n\nweird-line! x\n");
        assert_eq!(names, ["apps", "shell_tool"]);
    }

    #[test]
    fn shared_tools_are_added_to_codex() {
        use crate::settings::McpServer;
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.mcp_servers = vec![
            McpServer { name: "gaea".into(), command: Some("/bin/node".into()), args: vec!["x.js".into()], env: [("M".to_string(), "off".to_string())].into(), url: None, enabled: true },
            McpServer { name: "casc".into(), command: None, args: vec![], env: Default::default(), url: Some("http://127.0.0.1:8765/mcp".into()), enabled: true },
        ];
        let a = plan(&s).args_str();
        assert!(a.contains(&"mcp_servers.gaea.command=\"/bin/node\"".to_string()));
        assert!(a.contains(&"mcp_servers.gaea.args=[\"x.js\"]".to_string()));
        assert!(a.iter().any(|x| x.starts_with("mcp_servers.gaea.env=") && x.contains("M = \"off\"")));
        assert!(a.contains(&"mcp_servers.casc.url=\"http://127.0.0.1:8765/mcp\"".to_string()));
    }

    #[test]
    fn worker_isolation_flags() {
        let mut s = spec(BackendKind::Codex, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.disable_features = vec!["apps".into()];
        s.disable_mcp = vec!["rea".into(), "bad name;x".into()];
        let a = plan(&s).args_str();
        assert!(a.windows(2).any(|w| w == ["--disable", "apps"]));
        assert!(a.windows(2).any(|w| w == ["-c", "mcp_servers.rea.enabled=false"]));
        assert!(!a.iter().any(|x| x.contains("bad name")));
        assert_eq!(refused_mcp_override("Error: invalid transport\nin `mcp_servers.cua_repl`"), Some("cua_repl".into()));
        assert_eq!(refused_mcp_override("Error: something else"), None);
    }

    #[test]
    fn approval_answers() {
        assert_eq!(approval_result(true)["decision"], "accept");
        assert_eq!(approval_result(false)["decision"], "decline");
        let r: Value = serde_json::from_str(&rpc_result(&json!(0), approval_result(false))).unwrap();
        assert_eq!(r["id"], 0);
    }
}
