//! Claude Code (`claude`) command plans and stream-json parsing.

#[path = "claude_cloud.rs"]
pub mod cloud;

use super::*;
use serde_json::json;

const READ_TOOLS: &str = "Read,Grep,Glob";
const READ_ONLY_COMMANDS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "pwd", "git status", "git diff", "git log", "git show",
    "git branch", "git rev-parse", "git ls-tree", "git ls-files", "git cat-file", "git blame", "git grep", "git merge-base",
    "git rev-list", "git describe", "git shortlog", "git show-ref", "git name-rev", "stat", "du", "file", "tree", "which", "realpath",
];
const ALWAYS_DENIED: &[&str] = &["Bash(curl:*)", "Bash(wget:*)", "Bash(ssh:*)", "Bash(scp:*)", "Bash(sudo:*)", "WebSearch"];

fn dedupe(v: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| seen.insert(x.clone()));
}

fn bash_rule(cmd: &str) -> String {
    format!("Bash({}:*)", cmd.trim())
}

pub fn plan(spec: &LaunchSpec) -> CommandPlan {
    let mut a: Vec<String> = vec!["-p".into(), "--output-format".into(), "stream-json".into(), "--verbose".into()];
    if spec.input == InputMode::Streaming {
        a.extend(["--input-format".into(), "stream-json".into()]);
        if spec.role != Role::ChatSeat {
            a.push("--replay-user-messages".into());
        }
    }
    a.push("--include-partial-messages".into());

    match (&spec.resume, &spec.new_session_id) {
        (Some(id), _) => a.extend(["--resume".into(), id.clone()]),
        (None, Some(id)) => a.extend(["--session-id".into(), id.clone()]),
        _ => {}
    }
    if spec.ephemeral {
        a.push("--no-session-persistence".into());
    }

    // Never pick up the user's own settings, hooks or plugins. MCP: only what Council passes, unless the
    // project lets workers use the account's own connectors too.
    // On another computer, its own MCP config is the user's tools there (Council's list points at this
    // computer's programs).
    if (spec.role == Role::ChatSeat || !spec.account_connectors) && spec.device_tools.is_none() {
        a.push("--strict-mcp-config".into());
    }
    // The repo's own CLAUDE.md, skills and .claude/settings.json only when the project asks for them
    // (and never for chat seats).
    let sources = if spec.repo_settings && spec.role != Role::ChatSeat { "project" } else { "" };
    a.extend(["--setting-sources".into(), sources.into()]);

    if spec.role == Role::ChatSeat && spec.read_repo {
        // Project group chat: read the repo, nothing else, never asks.
        a.extend(["--tools".into(), "Read,Grep,Glob".into(), "--allowedTools".into(), "Read,Grep,Glob".into(), "--permission-prompts".into(), "none".into()]);
    } else if spec.role == Role::ChatSeat {
        a.extend(["--tools".into(), String::new()]);
        // A seat of Council's own that acts only through its tools.
        if spec.mcp.is_some() {
            a.extend(["--allowedTools".into(), "mcp__council__*".into()]);
        }
        a.extend(["--permission-prompts".into(), "none".into()]);
    } else {
        let (mut tools, mut allowed, mut denied) = rules(spec);
        // Web pages: only the allowed websites go through without asking; any other site asks the user.
        // With none allowed, WebFetch isn't offered at all.
        if spec.web_research {
            // Research: search the web and read any page, without asking.
            tools.push_str(",WebSearch,WebFetch");
            allowed.extend(["WebSearch".to_string(), "WebFetch".to_string()]);
        } else if spec.allowed_sites.is_empty() {
            denied.push("WebFetch".into());
        } else {
            tools.push_str(",WebFetch");
            allowed.extend(spec.allowed_sites.iter().flat_map(|d| crate::settings::claude_site_rules(d)));
        }
        if spec.mcp.is_some() {
            allowed.push("mcp__council__*".into());
        }
        // The user's own tools the project allows: every tool of each server, without asking.
        allowed.extend(spec.mcp_servers.iter().map(|m| format!("mcp__{}", m.name)));
        // The same tools set up on the other computer, under either spelling of their names.
        for n in spec.device_tools.iter().flatten() {
            for v in [n.clone(), n.replace('-', "_"), n.replace('_', "-")] {
                allowed.push(format!("mcp__{v}"));
            }
        }
        allowed.extend(spec.extra_allow.iter().filter(|r| !r.contains(',')).cloned());
        denied.extend(ALWAYS_DENIED.iter().filter(|s| !(spec.web_research && **s == "WebSearch")).map(|s| s.to_string()));
        dedupe(&mut allowed);
        dedupe(&mut denied);
        a.extend(["--tools".into(), tools]);
        a.extend(["--allowedTools".into(), allowed.join(",")]);
        a.extend(["--disallowedTools".into(), denied.join(",")]);
        a.extend([
            "--permission-mode".into(),
            "default".into(),
            "--permission-prompts".into(),
            "host".into(),
            "--permission-prompt-tool".into(),
            "stdio".into(),
        ]);
    }

    for d in &spec.extra_dirs {
        a.extend(["--add-dir".into(), d.to_string_lossy().into_owned()]);
    }
    // Chat seats never get the user's own servers.
    let servers: &[_] = if spec.role == Role::ChatSeat { &[] } else { &spec.mcp_servers };
    if spec.mcp.is_some() || !servers.is_empty() {
        a.extend(["--mcp-config".into(), mcp_config_json(spec.mcp.as_ref(), servers)]);
    }
    if let Some(s) = &spec.system_append {
        a.extend(["--append-system-prompt".into(), s.clone()]);
    }
    if let Some(e) = &spec.effort {
        a.extend(["--effort".into(), e.clone()]);
    }
    if let Some(m) = &spec.model {
        a.extend(["--model".into(), m.clone()]);
    }

    let (mut env_set, env_remove) = account_env(&spec.account);
    env_set.extend(spec.env_extra.iter().cloned());
    if spec.mcp.is_some() {
        // ask_user may wait minutes for the user.
        env_set.push(("MCP_TOOL_TIMEOUT".into(), "900000".into()));
    }
    CommandPlan { program: spec.program.clone(), args: a.into_iter().map(OsString::from).collect(), env_set, env_remove, cwd: spec.cwd.clone(), preamble: None, background: false }
}

/// (tools, allowed rules, denied rules) for a coordinator or worker.
fn rules(spec: &LaunchSpec) -> (String, Vec<String>, Vec<String>) {
    let mut allowed: Vec<String> = vec!["Read".into(), "Grep".into(), "Glob".into(), "TodoWrite".into()];
    let mut denied: Vec<String> = vec![];
    let read_only = spec.role == Role::Coordinator || spec.profile == PermissionProfile::ReadOnly;
    if read_only {
        allowed.extend(READ_ONLY_COMMANDS.iter().map(|c| bash_rule(c)));
        denied.extend(["Edit".into(), "Write".into(), bash_rule("git push")]);
        return (format!("{READ_TOOLS},Bash,TodoWrite"), allowed, denied);
    }
    allowed.extend(["Edit".into(), "Write".into()]);
    allowed.extend(READ_ONLY_COMMANDS.iter().map(|c| bash_rule(c)));
    allowed.extend(spec.allowlist.iter().map(|c| bash_rule(c)));
    match (spec.profile, &spec.branch) {
        (PermissionProfile::EditAndPush, Some(b)) => {
            allowed.push(bash_rule(&format!("git push origin {b}")));
            allowed.push(bash_rule(&format!("git push -u origin {b}")));
            allowed.extend([bash_rule("gh pr create"), bash_rule("gh pr view"), bash_rule("gh pr edit")]);
            denied.extend([bash_rule("git push --force"), bash_rule("git push -f"), bash_rule("gh pr merge")]);
        }
        _ => denied.push(bash_rule("git push")),
    }
    (format!("{READ_TOOLS},Edit,Write,Bash,TodoWrite"), allowed, denied)
}

fn mcp_config_json(council: Option<&McpLaunch>, servers: &[crate::settings::McpServer]) -> String {
    let mut all = serde_json::Map::new();
    for s in servers {
        let v = match (&s.command, &s.url) {
            (Some(c), _) => json!({"type": "stdio", "command": c, "args": s.args, "env": s.env}),
            (None, Some(u)) => json!({"type": "http", "url": u}),
            _ => continue,
        };
        all.insert(s.name.clone(), v);
    }
    if let Some(m) = council {
        let env: serde_json::Map<String, Value> = m.env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        all.insert("council".into(), json!({"type": "stdio", "command": m.command, "args": m.args, "env": env}));
    }
    json!({ "mcpServers": all }).to_string()
}

/// A user message line for `--input-format stream-json`.
pub fn user_message_line(prompt: &Prompt) -> Result<String> {
    let mut content = vec![];
    for path in &prompt.images {
        let (mime, data) = encoded_image(path)?;
        content.push(json!({"type":"image", "source":{"type":"base64", "media_type":mime, "data":data}}));
    }
    let content = if content.is_empty() {
        json!(prompt.text)
    } else {
        content.push(json!({"type":"text", "text":prompt.body()}));
        json!(content)
    };
    Ok(json!({"type":"user", "message":{"role":"user", "content":content}}).to_string())
}

/// Ask a running session to stop its current turn (the process stays up).
pub fn interrupt_line() -> String {
    json!({"type": "control_request", "request_id": uuid::Uuid::new_v4().to_string(), "request": {"subtype": "interrupt"}}).to_string()
}

/// Reply to a `can_use_tool` control request.
pub fn approval_line(request_id: &str, allow: bool, input: &Value, message: &str) -> String {
    let response = if allow {
        json!({"behavior": "allow", "updatedInput": input})
    } else {
        json!({"behavior": "deny", "message": message})
    };
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": response}})
        .to_string()
}

fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Bash" => ToolKind::Command,
        "Read" => ToolKind::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Grep" | "Glob" => ToolKind::Search,
        "TodoWrite" => ToolKind::Todo,
        n if n.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

fn tool_title(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match name {
        "Bash" => s("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" => format!("{name} {}", s("file_path")),
        "Grep" | "Glob" => format!("{name} {}", s("pattern")),
        _ => name.to_string(),
    }
}

fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Parse one stdout line. Unknown lines give no events (they are still stored raw by the caller).
pub fn parse_line(line: &str) -> Vec<BackendEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    let t = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("");
    let mut out = vec![];
    match (t, sub) {
        ("system", "init") => out.push(BackendEvent::Started {
            session_id: v["session_id"].as_str().unwrap_or("").to_string(),
            model: v["model"].as_str().map(String::from),
        }),
        ("system", "post_turn_summary") | ("system", "task_summary") => {
            if let Some(d) = v.get("status_detail").and_then(Value::as_str).filter(|d| !d.is_empty()) {
                out.push(BackendEvent::Activity { text: d.to_string() });
            }
        }
        ("stream_event", _) => {
            let e = &v["event"];
            if e["type"] == "content_block_delta" && e["delta"]["type"] == "text_delta" {
                if let Some(t) = e["delta"]["text"].as_str() {
                    out.push(BackendEvent::TextDelta { text: t.to_string() });
                }
            }
        }
        ("assistant", _) => {
            // Sub-agent output is not part of this session's own conversation.
            if !v["parent_tool_use_id"].is_null() {
                return out;
            }
            for c in v["message"]["content"].as_array().into_iter().flatten() {
                match c["type"].as_str() {
                    Some("text") => out.push(BackendEvent::AssistantText { text: c["text"].as_str().unwrap_or("").into(), final_answer: false }),
                    Some("tool_use") => {
                        let name = c["name"].as_str().unwrap_or("");
                        let input = c["input"].clone();
                        if name == "TodoWrite" {
                            let items = input["todos"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|t| TodoItem {
                                    text: t["content"].as_str().unwrap_or("").into(),
                                    status: t["status"].as_str().unwrap_or("pending").into(),
                                })
                                .collect();
                            out.push(BackendEvent::Plan { items });
                        }
                        out.push(BackendEvent::ToolCall {
                            id: c["id"].as_str().unwrap_or("").into(),
                            kind: tool_kind(name),
                            title: tool_title(name, &input),
                            input,
                        });
                    }
                    _ => {}
                }
            }
        }
        ("user", _) => match &v["message"]["content"] {
            Value::String(s) => out.push(BackendEvent::UserEcho { text: s.clone() }),
            Value::Array(parts) => {
                for p in parts {
                    if p["type"] == "tool_result" {
                        out.push(BackendEvent::ToolResult {
                            id: p["tool_use_id"].as_str().unwrap_or("").into(),
                            output: content_text(&p["content"]),
                            is_error: p["is_error"].as_bool().unwrap_or(false),
                        });
                    } else if p["type"] == "text" {
                        out.push(BackendEvent::UserEcho { text: p["text"].as_str().unwrap_or("").into() });
                    }
                }
            }
            _ => {}
        },
        ("control_cancel_request", _) => {
            if let Some(id) = v["request_id"].as_str().filter(|id| !id.is_empty()) {
                out.push(BackendEvent::ApprovalCancelled { id: id.into() });
            }
        }
        ("control_request", _) => {
            let r = &v["request"];
            if r["subtype"] == "can_use_tool" {
                let tool = r["tool_name"].as_str().unwrap_or("").to_string();
                let input = r["input"].clone();
                let summary = r["description"].as_str().map(String::from).unwrap_or_else(|| tool_title(&tool, &input));
                out.push(BackendEvent::ApprovalNeeded { id: v["request_id"].as_str().unwrap_or("").into(), tool, summary, input });
            }
        }
        ("rate_limit_event", _) => {
            let i = &v["rate_limit_info"];
            let status = i["status"].as_str().unwrap_or("allowed");
            let used = i["unifiedWindows"]
                .as_object()
                .and_then(|w| w.values().filter_map(|x| x["utilization"].as_f64()).reduce(f64::max))
                .map(|u| u * 100.0);
            out.push(BackendEvent::RateLimit {
                limited: !matches!(status, "allowed" | "allowed_warning"),
                used_pct: used,
                resets_at: i["resetsAt"].as_i64(),
            });
        }
        ("result", _) => {
            for d in v["permission_denials"].as_array().into_iter().flatten() {
                out.push(BackendEvent::Denied { tool: d["tool_name"].as_str().unwrap_or("").into(), input: d["tool_input"].clone() });
            }
            let is_error = v["is_error"].as_bool().unwrap_or(false) || sub != "success";
            let text = v["result"].as_str().map(String::from);
            let (error, message) = if is_error {
                let msg = text.clone().or_else(|| v["errors"].as_array().map(|e| format!("{e:?}"))).unwrap_or_else(|| sub.to_string());
                // HTTP 429 from the API is the usage limit, whatever the wording.
                let e = if v["api_error_status"] == 429 { BackendError::UsageLimit } else { classify_error_text(&msg) };
                (Some(e), Some(msg))
            } else {
                (None, None)
            };
            out.push(BackendEvent::TurnDone { ok: !is_error, text, error, message });
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::spec;
    use super::*;

    fn args(p: &CommandPlan) -> Vec<String> {
        p.args_str()
    }
    fn after<'a>(a: &'a [String], flag: &str) -> Option<&'a str> {
        a.iter().position(|x| x == flag).map(|i| a[i + 1].as_str())
    }

    #[test]
    fn project_group_seat_reads_only() {
        let mut s = spec(BackendKind::Claude, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        s.read_repo = true;
        let a = args(&plan(&s));
        assert_eq!(after(&a, "--tools"), Some("Read,Grep,Glob"));
        assert_eq!(after(&a, "--allowedTools"), Some("Read,Grep,Glob"));
        assert_eq!(after(&a, "--permission-prompts"), Some("none"));
        assert_eq!(after(&a, "--setting-sources"), Some(""));
        assert!(!a.iter().any(|x| x.contains("Bash") || x.contains("Edit") || x == "--mcp-config"));
    }

    /// A check of Council's own acts only through Council's tools, never the user's servers.
    #[test]
    fn a_chat_seat_with_council_tools_has_no_others() {
        let mut s = spec(BackendKind::Claude, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        s.mcp = Some(McpLaunch { command: "/bin/council".into(), args: vec!["mcp".into()], env: vec![] });
        let a = args(&plan(&s));
        assert_eq!(after(&a, "--tools"), Some(""));
        assert_eq!(after(&a, "--allowedTools"), Some("mcp__council__*"));
        assert!(a.contains(&"--strict-mcp-config".to_string()));
        assert!(after(&a, "--mcp-config").unwrap().contains("/bin/council"));
    }

    #[test]
    fn chat_seat_exact_arguments() {
        let mut s = spec(BackendKind::Claude, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        s.new_session_id = Some("1111".into());
        let p = plan(&s);
        assert_eq!(
            args(&p),
            [
                "-p", "--output-format", "stream-json", "--verbose", "--input-format", "stream-json",
                "--include-partial-messages", "--session-id", "1111", "--strict-mcp-config", "--setting-sources", "",
                "--tools", "", "--permission-prompts", "none",
            ]
        );
        assert_eq!(p.cwd, PathBuf::from("/w"));
        assert_eq!(p.program, PathBuf::from("/bin/claude"));
        assert_eq!(p.env_remove, vec!["CLAUDE_CONFIG_DIR"]);
    }

    #[test]
    fn oneshot_and_resume() {
        let mut s = spec(BackendKind::Claude, Some("/h/.claude-new"), Role::ChatSeat, PermissionProfile::ReadOnly);
        s.input = InputMode::OneShot;
        s.resume = Some("abc".into());
        s.new_session_id = Some("ignored".into());
        s.model = Some("sonnet".into());
        s.effort = Some("high".into());
        assert_eq!(after(&args(&plan(&s)), "--effort"), Some("high"));
        let a = args(&plan(&s));
        assert!(!a.contains(&"--input-format".to_string()));
        assert_eq!(after(&a, "--resume"), Some("abc"));
        assert!(!a.contains(&"--session-id".to_string()));
        assert_eq!(after(&a, "--model"), Some("sonnet"));
    }

    #[test]
    fn worker_edit_in_worktree() {
        let mut s = spec(BackendKind::Claude, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.extra_dirs = vec![PathBuf::from("/p/files")];
        s.system_append = Some("brief".into());
        let a = args(&plan(&s));
        assert_eq!(after(&a, "--tools"), Some("Read,Grep,Glob,Edit,Write,Bash,TodoWrite"));
        let allowed = after(&a, "--allowedTools").unwrap();
        assert!(allowed.contains("Edit") && allowed.contains("Bash(cargo test:*)") && allowed.contains("Bash(git status:*)"));
        assert!(!allowed.contains("git push"));
        let denied = after(&a, "--disallowedTools").unwrap();
        assert!(denied.contains("Bash(git push:*)") && denied.contains("Bash(curl:*)") && denied.contains("WebFetch"));
        assert_eq!(after(&a, "--permission-prompt-tool"), Some("stdio"));
        assert_eq!(after(&a, "--permission-mode"), Some("default"));
        assert_eq!(after(&a, "--add-dir"), Some("/p/files"));
        assert_eq!(after(&a, "--append-system-prompt"), Some("brief"));
        assert!(a.contains(&"--replay-user-messages".to_string()));
    }

    #[test]
    fn worker_read_only_and_coordinator() {
        for (role, profile) in [(Role::Worker, PermissionProfile::ReadOnly), (Role::Coordinator, PermissionProfile::EditAndPush)] {
            let a = args(&plan(&spec(BackendKind::Claude, None, role, profile)));
            assert_eq!(after(&a, "--tools"), Some("Read,Grep,Glob,Bash,TodoWrite"));
            let denied = after(&a, "--disallowedTools").unwrap();
            assert!(denied.contains("Edit") && denied.contains("Write"));
            assert!(!after(&a, "--allowedTools").unwrap().contains("cargo test"));
        }
    }

    #[test]
    fn worker_edit_and_push_only_own_branch() {
        let a = args(&plan(&spec(BackendKind::Claude, None, Role::Worker, PermissionProfile::EditAndPush)));
        let allowed = after(&a, "--allowedTools").unwrap();
        assert!(allowed.contains("Bash(git push origin claude/x-1-fix:*)"));
        assert!(allowed.contains("Bash(gh pr create:*)"));
        let denied = after(&a, "--disallowedTools").unwrap();
        assert!(denied.contains("Bash(git push --force:*)"));
        assert!(denied.contains("Bash(gh pr merge:*)"));
        assert!(!denied.contains("Bash(git push:*)"));
    }

    #[test]
    fn workers_get_shared_tools() {
        use crate::settings::McpServer;
        let mut s = spec(BackendKind::Claude, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.mcp_servers = vec![
            McpServer { name: "blender".into(), command: Some("/bin/uv".into()), args: vec!["run".into()], env: [("A".to_string(), "1".to_string())].into(), url: None, enabled: true },
            McpServer { name: "cascadeur".into(), command: None, args: vec![], env: Default::default(), url: Some("http://127.0.0.1:8765/mcp".into()), enabled: true },
        ];
        let a = args(&plan(&s));
        let cfg: Value = serde_json::from_str(after(&a, "--mcp-config").unwrap()).unwrap();
        assert_eq!(cfg["mcpServers"]["blender"]["command"], "/bin/uv");
        assert_eq!(cfg["mcpServers"]["blender"]["env"]["A"], "1");
        assert_eq!(cfg["mcpServers"]["cascadeur"]["type"], "http");
        let allowed = after(&a, "--allowedTools").unwrap();
        assert!(allowed.contains("mcp__blender") && allowed.contains("mcp__cascadeur"));
        assert!(a.contains(&"--strict-mcp-config".to_string()), "no account connectors by default");
        s.account_connectors = true;
        assert!(!args(&plan(&s)).contains(&"--strict-mcp-config".to_string()));
        // Chat seats never get any of it.
        let mut c = spec(BackendKind::Claude, None, Role::ChatSeat, PermissionProfile::ReadOnly);
        c.mcp_servers = s.mcp_servers.clone();
        c.account_connectors = true;
        let a = args(&plan(&c));
        assert!(a.contains(&"--strict-mcp-config".to_string()) && !a.contains(&"--mcp-config".to_string()));
    }

    #[test]
    fn user_approved_rules_are_added() {
        let mut s = spec(BackendKind::Claude, None, Role::Worker, PermissionProfile::EditInWorktree);
        s.extra_allow = vec!["Bash(curl -s https://example.com)".into(), "bad,rule".into()];
        s.allowed_sites = vec!["godotengine.org".into(), "*.github.io".into()];
        let a = args(&plan(&s));
        let allowed = after(&a, "--allowedTools").unwrap();
        assert!(allowed.contains("Bash(curl -s https://example.com)"));
        for r in ["WebFetch(domain:godotengine.org)", "WebFetch(domain:*.godotengine.org)", "WebFetch(domain:*.github.io)"] {
            assert!(allowed.contains(r), "{r}");
        }
        assert!(after(&a, "--tools").unwrap().contains("WebFetch"));
        assert!(!after(&a, "--disallowedTools").unwrap().split(',').any(|r| r == "WebFetch"), "a bare deny would override the domain rules");
        assert_eq!(after(&a, "--setting-sources").unwrap(), "", "no settings files unless the project asks");
        let mut r = s.clone();
        r.repo_settings = true;
        assert_eq!(after(&plan(&r).args_str(), "--setting-sources").unwrap(), "project");
        let mut c = LaunchSpec::chat_seat(r.program.clone(), r.account.clone(), r.cwd.clone());
        c.repo_settings = true;
        assert_eq!(after(&plan(&c).args_str(), "--setting-sources").unwrap(), "", "never for chat seats");
        assert!(!allowed.contains("bad"));
    }

    #[test]
    fn web_research_allows_search_and_any_page() {
        let mut s = spec(BackendKind::Claude, None, Role::Coordinator, PermissionProfile::ReadOnly);
        let a = plan(&s).args_str();
        assert!(after(&a, "--disallowedTools").unwrap().split(',').any(|r| r == "WebSearch"));
        s.web_research = true;
        let a = plan(&s).args_str();
        let tools = after(&a, "--tools").unwrap();
        assert!(tools.contains("WebSearch") && tools.contains("WebFetch"));
        let allowed = after(&a, "--allowedTools").unwrap();
        assert!(allowed.split(',').any(|r| r == "WebSearch") && allowed.split(',').any(|r| r == "WebFetch"));
        let denied = after(&a, "--disallowedTools").unwrap();
        assert!(!denied.split(',').any(|r| r == "WebSearch" || r == "WebFetch"));
        assert!(denied.contains("Bash(curl:*)"), "commands still have no network");
    }

    #[test]
    fn pasted_images_become_image_blocks() {
        let d = tempfile::tempdir().unwrap();
        let img = d.path().join("a.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\nfake").unwrap();
        let msg = Prompt { text: "look at this".into(), images: vec![img.clone()] };
        let v: Value = serde_json::from_str(&user_message_line(&msg).unwrap()).unwrap();
        let c = v["message"]["content"].as_array().unwrap();
        assert_eq!(c[0]["type"], "image");
        assert_eq!(c[0]["source"]["media_type"], "image/png");
        assert_eq!(c[1]["text"], "look at this");
        let plain: Value = serde_json::from_str(&user_message_line(&"hi".into()).unwrap()).unwrap();
        assert_eq!(plain["message"]["content"], "hi");
        let x = super::super::codex::turn_start_params("t", &msg).unwrap();
        assert_eq!(x["input"][0]["text"], "look at this");
        assert_eq!(x["input"][1]["type"], "image");
        assert_eq!(x["input"][1]["url"], format!("data:image/png;base64,{}", c[0]["source"]["data"].as_str().unwrap()));
        assert_eq!(super::super::codex::turn_steer_params("t", "u", &msg).unwrap()["input"], x["input"]);
        let missing = Prompt { text: "hi".into(), images: vec![d.path().join("missing")] };
        assert!(user_message_line(&missing).is_err());
        assert!(super::super::codex::turn_start_params("t", &missing).is_err());
    }

    #[test]
    fn device_workers_use_that_computers_tools() {
        let mut s = spec(BackendKind::Claude, None, Role::Worker, PermissionProfile::EditInWorktree);
        assert!(args(&plan(&s)).contains(&"--strict-mcp-config".to_string()));
        s.device_tools = Some(vec!["claude-in-firefox".into(), "blender".into()]);
        let a = plan(&s).args_str();
        assert!(!a.contains(&"--strict-mcp-config".to_string()), "the device's own MCP config loads");
        let allowed = after(&a, "--allowedTools").unwrap();
        for r in ["mcp__claude-in-firefox", "mcp__claude_in_firefox", "mcp__blender"] {
            assert!(allowed.split(',').any(|x| x == r), "{r}");
        }
    }

    #[test]
    fn mcp_config_is_inline_json() {
        let mut s = spec(BackendKind::Claude, None, Role::Coordinator, PermissionProfile::ReadOnly);
        s.mcp = Some(McpLaunch { command: "/bin/council".into(), args: vec!["mcp".into()], env: vec![("COUNCIL_TOKEN".into(), "t".into())] });
        let a = args(&plan(&s));
        let cfg: Value = serde_json::from_str(after(&a, "--mcp-config").unwrap()).unwrap();
        assert_eq!(cfg["mcpServers"]["council"]["command"], "/bin/council");
        assert_eq!(cfg["mcpServers"]["council"]["env"]["COUNCIL_TOKEN"], "t");
        assert!(after(&a, "--allowedTools").unwrap().contains("mcp__council__*"));
    }

    #[test]
    fn control_lines() {
        let v: Value = serde_json::from_str(&approval_line("r1", false, &json!({}), "no")).unwrap();
        assert_eq!(v["response"]["request_id"], "r1");
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        let v: Value = serde_json::from_str(&approval_line("r1", true, &json!({"command": "x"}), "")).unwrap();
        assert_eq!(v["response"]["response"]["updatedInput"]["command"], "x");
        let v: Value = serde_json::from_str(&user_message_line(&"hi".into()).unwrap()).unwrap();
        assert_eq!(v["message"]["content"], "hi");
    }

    fn parse_all(s: &str) -> Vec<BackendEvent> {
        s.lines().flat_map(parse_line).collect()
    }

    #[test]
    fn parses_chat_sample() {
        let ev = parse_all(include_str!("../../../docs/samples/claude-chat.jsonl"));
        assert!(matches!(&ev[0], BackendEvent::Started { session_id, .. } if session_id == "b8e9df57-c6de-457a-876d-653272a2ce2f"));
        let deltas: String = ev.iter().filter_map(|e| if let BackendEvent::TextDelta { text } = e { Some(text.as_str()) } else { None }).collect();
        assert_eq!(deltas, "pong");
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::RateLimit { limited: false, .. })));
        assert!(matches!(ev.last(), Some(BackendEvent::TurnDone { ok: true, text: Some(t), .. }) if t == "pong"));
    }

    #[test]
    fn parses_worker_sample_with_tools_and_denial() {
        let ev = parse_all(include_str!("../../../docs/samples/claude-worker-streamin.jsonl"));
        assert_eq!(ev.iter().filter(|e| matches!(e, BackendEvent::Started { .. })).count(), 2, "init per turn");
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::ToolCall { kind: ToolKind::Read, .. })));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::ToolResult { output, .. } if output.contains("hello from notes"))));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::Denied { tool, .. } if tool == "Bash")));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::UserEcho { .. })));
        assert_eq!(ev.iter().filter(|e| matches!(e, BackendEvent::TurnDone { ok: true, .. })).count(), 2);
    }

    #[test]
    fn parses_permission_request() {
        let ev = parse_all(include_str!("../../../docs/samples/claude-permission-host.jsonl"));
        let req = ev.iter().find_map(|e| if let BackendEvent::ApprovalNeeded { id, tool, input, .. } = e { Some((id, tool, input)) } else { None }).unwrap();
        assert_eq!(req.0, "8d34c298-a00c-4b49-a105-bc573d5dba0c");
        assert_eq!(req.1, "Bash");
        assert_eq!(req.2["command"], "touch made.txt");
    }

    /// Hand-made: no limited-state sample could be recorded safely.
    #[test]
    fn parses_usage_limit_fixtures() {
        let ev = parse_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1798052400,"unifiedWindows":{"five_hour":{"utilization":1.0}}}}"#);
        assert_eq!(ev, vec![BackendEvent::RateLimit { limited: true, used_pct: Some(100.0), resets_at: Some(1798052400) }]);
        let ev = parse_line(r#"{"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached|1798052400","permission_denials":[]}"#);
        assert!(matches!(&ev[0], BackendEvent::TurnDone { ok: false, error: Some(BackendError::UsageLimit), .. }));
        let ev = parse_line(r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}"#);
        assert!(matches!(&ev[0], BackendEvent::TurnDone { ok: false, error: Some(BackendError::NotSignedIn), .. }));
    }

    /// Recorded for real: account at its weekly limit.
    #[test]
    fn parses_real_usage_limit_sample() {
        let ev = parse_all(include_str!("../../../docs/samples/claude-usage-limit.jsonl"));
        assert!(ev.iter().any(|e| matches!(e, BackendEvent::RateLimit { limited: true, used_pct: Some(u), .. } if *u == 100.0)));
        assert!(matches!(ev.last(), Some(BackendEvent::TurnDone { ok: false, error: Some(BackendError::UsageLimit), .. })));
    }

    #[test]
    fn ignores_garbage_and_subagent_text() {
        assert!(parse_line("not json").is_empty());
        assert!(parse_line(r#"{"type":"assistant","parent_tool_use_id":"x","message":{"content":[{"type":"text","text":"sub"}]}}"#).is_empty());
    }
}
