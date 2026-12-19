//! Everything that knows how the `claude` and `codex` CLIs are started and what they print.
//! See docs/cli-notes.md for the verified flags and event shapes.
//!
//! `plan()` is pure (spec in → exact program, arguments, environment, working folder out) so it can be
//! unit-tested argument by argument. Parsers are pure too and are tested against docs/samples/.

pub mod claude;
pub mod codex;
pub mod oneshot;
pub mod turn;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Claude,
    Codex,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            _ => bail!("unknown backend {s:?}"),
        }
    }
    /// Environment variable that selects the account's config folder.
    pub fn account_env(self) -> &'static str {
        match self {
            Self::Claude => "CLAUDE_CONFIG_DIR",
            Self::Codex => "CODEX_HOME",
        }
    }
}

/// One signed-in CLI account. `folder: None` means the CLI's default; the variable is then *removed*
/// from the child's environment (setting `CLAUDE_CONFIG_DIR=~/.claude` breaks the default account).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub kind: BackendKind,
    pub name: String,
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Ask / group chat: no tools, no files, empty temp folder.
    ChatSeat,
    Coordinator,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionProfile {
    ReadOnly,
    EditInWorktree,
    EditAndPush,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    /// One prompt on stdin, then the process exits (setup checks, codex exec turns).
    OneShot,
    /// Long-running process that takes many messages (Claude stream-json in, Codex app-server).
    Streaming,
}

/// Council's own MCP helper, as the CLI should start it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpLaunch {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub account: Account,
    pub role: Role,
    pub profile: PermissionProfile,
    pub input: InputMode,
    pub cwd: PathBuf,
    pub extra_dirs: Vec<PathBuf>,
    pub system_append: Option<String>,
    pub model: Option<String>,
    pub mcp: Option<McpLaunch>,
    pub required_probes: Vec<(String, String)>,
    /// Session/thread id to resume.
    pub resume: Option<String>,
    /// Session id to create (Claude only; lets us know the id before the first event).
    pub new_session_id: Option<String>,
    /// Command prefixes from Settings for the edit profiles.
    pub allowlist: Vec<String>,
    /// The worker's own branch (Edit and push only).
    pub branch: Option<String>,
    /// Don't save the session (group-chat turns: the transcript is the only context).
    pub ephemeral: bool,
    /// Codex feature flags to turn off (already filtered to ones this Codex knows; unknown names are an error).
    pub disable_features: Vec<String>,
    /// Claude: extra allow rules the user approved for this worker (exact, e.g. `Bash(curl -s https://x)`).
    pub extra_allow: Vec<String>,
    /// Codex: the user's own MCP servers to switch off for this session (`-c mcp_servers.<n>.enabled=false`).
    pub disable_mcp: Vec<String>,
    /// Codex: extra writable folders besides the working folder (a worktree's shared `.git`, so it can commit).
    pub writable_roots: Vec<PathBuf>,
    /// The user's MCP servers to give this session (Claude: added to `--mcp-config` and allowed; Codex:
    /// added with `-c` overrides when its own config doesn't already have them).
    pub mcp_servers: Vec<crate::settings::McpServer>,
    /// Let the CLI load the account's own connectors and MCP config (claude.ai connectors, ChatGPT apps).
    pub account_connectors: bool,
    /// Websites the session may fetch without asking (Settings → Allowed websites).
    pub allowed_sites: Vec<String>,
    /// Claude: load the repo's CLAUDE.md, skills and .claude/settings.json (`--setting-sources project`).
    pub repo_settings: bool,
    /// Runs on another computer (Settings → Devices).
    pub remote: Option<RemoteTarget>,
    /// Chat seat in a project group chat: may read (never change) the repo it runs in.
    pub read_repo: bool,
    /// May search the web and read any page (Claude WebSearch + WebFetch; Codex `web_search="live"`, which
    /// runs on OpenAI's side, so the sandbox stays without network).
    pub web_research: bool,
    /// Extra environment for the session (a worker's own temp folder).
    pub env_extra: Vec<(String, String)>,
}

impl LaunchSpec {
    pub fn chat_seat(program: PathBuf, account: Account, cwd: PathBuf) -> Self {
        Self {
            program,
            account,
            role: Role::ChatSeat,
            profile: PermissionProfile::ReadOnly,
            input: InputMode::Streaming,
            cwd,
            extra_dirs: vec![],
            system_append: None,
            model: None,
            mcp: None,
            required_probes: vec![],
            resume: None,
            new_session_id: None,
            allowlist: vec![],
            branch: None,
            ephemeral: false,
            disable_features: vec![],
            extra_allow: vec![],
            disable_mcp: vec![],
            writable_roots: vec![],
            mcp_servers: vec![],
            account_connectors: false,
            allowed_sites: vec![],
            repo_settings: false,
            read_repo: false,
            remote: None,
            web_research: false,
            env_extra: vec![],
        }
    }
}

/// Exactly what will be executed. Built without a shell; `to_command` is the only place it becomes a
/// process.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandPlan {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub cwd: PathBuf,
    /// Written to stdin first (a request to `council node` on another computer).
    pub preamble: Option<String>,
}

impl CommandPlan {
    /// Start it with piped stdio. Retries briefly on "Text file busy" (ETXTBSY): a just-written
    /// executable can still be open for writing in another thread's freshly forked child.
    pub async fn spawn_piped(&self) -> std::io::Result<tokio::process::Child> {
        use std::process::Stdio;
        let mut tries = 0;
        loop {
            match self.to_command().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
                Err(e) if e.raw_os_error() == Some(26) && tries < 20 => {
                    tries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Ok(mut child) => {
                    if let (Some(p), Some(stdin)) = (&self.preamble, child.stdin.as_mut()) {
                        use tokio::io::AsyncWriteExt;
                        stdin.write_all(p.as_bytes()).await?;
                    }
                    return Ok(child);
                }
                r => return r,
            }
        }
    }

    pub fn to_command(&self) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(&self.program);
        c.args(&self.args).current_dir(&self.cwd).kill_on_drop(true);
        for k in &self.env_remove {
            c.env_remove(k);
        }
        for (k, v) in &self.env_set {
            c.env(k, v);
        }
        // Own process group, so Stop can end the CLI and anything it started.
        c.process_group(0);
        c
    }

    pub fn args_str(&self) -> Vec<String> {
        self.args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }
}

pub fn plan(spec: &LaunchSpec) -> CommandPlan {
    let p = match spec.account.kind {
        BackendKind::Claude => claude::plan(spec),
        BackendKind::Codex => codex::plan(spec),
    };
    match &spec.remote {
        Some(r) => remote_plan(spec, p, r),
        None => p,
    }
}

/// The same CLI, started on another computer through `council node` over SSH (see devices.rs). The
/// device's own CLI and sign-ins are used: the account's config-folder variable is left unset there.
fn remote_plan(spec: &LaunchSpec, p: CommandPlan, r: &RemoteTarget) -> CommandPlan {
    let var = spec.account.kind.account_env().to_string();
    let env_set: Vec<(String, String)> = p.env_set.into_iter().filter(|(k, _)| *k != var).collect();
    let mut env_remove = p.env_remove;
    env_remove.push(var);
    let program = match spec.account.kind {
        BackendKind::Claude => "claude",
        BackendKind::Codex => "codex",
    };
    let req = serde_json::json!({
        "op": "run",
        "program": program,
        "args": p.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "cwd": r.cwd,
        "worker_mcp": r.servers,
        "env_set": env_set,
        "env_remove": env_remove,
    });
    crate::devices::node_plan(&r.device, &req, &r.forwards)
}

/// Where a worker runs when it isn't this computer.
#[derive(Debug, Clone)]
pub struct RemoteTarget {
    pub device: crate::devices::DeviceConfig,
    pub servers: Vec<crate::capabilities::Binding>,
    /// The working folder there.
    pub cwd: String,
    /// `ssh -R` socket forwards (Council's tools socket): (path there, path here).
    pub forwards: Vec<(String, PathBuf)>,
}

pub(crate) fn account_env(account: &Account) -> (Vec<(String, String)>, Vec<String>) {
    let var = account.kind.account_env().to_string();
    match &account.folder {
        Some(f) => (vec![(var, f.to_string_lossy().into_owned())], vec![]),
        None => (vec![], vec![var]),
    }
}

// ---- events -------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Command,
    Read,
    Edit,
    Search,
    Mcp,
    Todo,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendError {
    UsageLimit,
    NotSignedIn,
    Other,
}

/// What both CLIs' streams are reduced to. Status is worked out from these, never from text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BackendEvent {
    Started { session_id: String, model: Option<String> },
    TextDelta { text: String },
    /// A complete assistant message (or block). `final_answer` when the CLI says so.
    AssistantText { text: String, final_answer: bool },
    UserEcho { text: String },
    ToolCall { id: String, kind: ToolKind, title: String, input: Value },
    ToolResult { id: String, output: String, is_error: bool },
    ApprovalNeeded { id: String, tool: String, summary: String, input: Value },
    Denied { tool: String, input: Value },
    Plan { items: Vec<TodoItem> },
    RateLimit { limited: bool, used_pct: Option<f64>, resets_at: Option<i64> },
    Activity { text: String },
    TurnDone { ok: bool, text: Option<String>, error: Option<BackendError>, message: Option<String> },
    Error { error: BackendError, message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TodoItem {
    pub text: String,
    pub status: String,
}

/// Fallback classification when a CLI only gives us an error *message*. Kept in one place so it is
/// easy to fix; structured codes (Codex `codexErrorInfo`) are preferred where they exist.
pub fn classify_error_text(msg: &str) -> BackendError {
    let m = msg.to_ascii_lowercase();
    let hit_limit = m.contains("hit your") && m.contains("limit");
    if hit_limit
        || ["usage limit", "rate limit", "limit reached", "weekly limit", "out of usage", "quota", "usagelimitexceeded"]
            .iter()
            .any(|k| m.contains(k))
    {
        BackendError::UsageLimit
    } else if ["not logged in", "please run /login", "log in again", "login expired", "unauthorized",
        "authentication", "invalid api key", "not signed in", "codex login"]
        .iter()
        .any(|k| m.contains(k))
    {
        BackendError::NotSignedIn
    } else {
        BackendError::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn acct(kind: BackendKind, folder: Option<&str>) -> Account {
        Account { id: "a1".into(), kind, name: "A".into(), folder: folder.map(PathBuf::from) }
    }

    pub(crate) fn spec(kind: BackendKind, folder: Option<&str>, role: Role, profile: PermissionProfile) -> LaunchSpec {
        let mut s = LaunchSpec::chat_seat(PathBuf::from(format!("/bin/{}", kind.as_str())), acct(kind, folder), PathBuf::from("/w"));
        s.role = role;
        s.profile = profile;
        s.allowlist = vec!["cargo test".into(), "git status".into()];
        s.branch = Some("claude/x-1-fix".into());
        s
    }

    #[test]
    fn remote_mcp_request_uses_only_device_names_and_session_forward() {
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            let mut s = spec(kind, Some("/host/private-account"), Role::Worker, PermissionProfile::EditInWorktree);
            s.input = InputMode::Streaming;
            s.cwd = "/device/work".into();
            s.mcp = Some(McpLaunch { command: "/device/council".into(), args: vec!["mcp".into()], env: vec![("COUNCIL_SOCKET".into(), "/device/fwd".into()), ("COUNCIL_TOKEN".into(), "fixture".into())] });
            s.remote = Some(RemoteTarget {
                device: crate::devices::DeviceConfig { host: "fixture".into(), ..Default::default() },
                servers: vec![],
                cwd: "~/work".into(),
                forwards: vec![("/device/fwd".into(), "/host/mcp".into())],
            });
            s.required_probes = vec![("firefox".into(), "list_tabs".into()), ("council".into(), "share_media".into())];
            let bindings = ["blender","firefox"].map(|name| crate::capabilities::Binding::new(
                &serde_json::from_value(serde_json::json!({"name":name,"command":"private-endpoint"})).unwrap()));
            crate::capabilities::bind(&mut s, &[], &bindings).unwrap();
            let p = plan(&s);
            let request = p.preamble.unwrap();
            assert!(request.contains("checked-mcp") && request.contains("list_tabs"));
            assert_eq!(s.mcp_servers[0].command.as_deref(), Some("/device/council"));
            assert_eq!(s.mcp_servers[0].args[..3], ["checked-mcp", "firefox", "list_tabs"]);
            assert_eq!(s.mcp_servers[0].args[3], bindings[1].digest);
            assert!(!request.contains("private-endpoint"));
            assert!(!request.contains("/host/"));
            assert!(request.contains("/device/council") && request.contains("/device/fwd"));
            let v: Value = serde_json::from_str(&request).unwrap();
            assert_eq!(v["worker_mcp"], serde_json::json!([bindings[0]]));
            assert!(p.args.iter().any(|a| a == "-R"));
            assert!(!p.args.iter().any(|a| a.to_string_lossy().contains("COUNCIL_TOKEN")));
            if kind == BackendKind::Codex {
                assert_eq!(codex::thread_resume_params(&s, "saved")["cwd"], "/device/work");
            }
        }
    }

    /// No plan, for any backend, role, profile or input mode, may contain a bypass flag.
    #[test]
    fn no_plan_ever_bypasses_permissions() {
        let forbidden = ["dangerously", "bypass", "danger-full-access", "--approve-for-me", "--trust", "gh pr merge", "cleared"];
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            for role in [Role::ChatSeat, Role::Coordinator, Role::Worker] {
                for profile in [PermissionProfile::ReadOnly, PermissionProfile::EditInWorktree, PermissionProfile::EditAndPush] {
                    for input in [InputMode::OneShot, InputMode::Streaming] {
                        for resume in [None, Some("abc".to_string())] {
                            let mut s = spec(kind, None, role, profile);
                            s.input = input;
                            s.resume = resume.clone();
                            let p = plan(&s);
                            // The deny list is allowed to *name* forbidden things.
                            let a = p.args_str();
                            let all = a
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| *i == 0 || a[i - 1] != "--disallowedTools")
                                .map(|(_, x)| x.as_str())
                                .collect::<Vec<_>>()
                                .join(" ");
                            for f in forbidden {
                                assert!(!all.contains(f), "{kind:?} {role:?} {profile:?} has {f}: {all}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn account_folder_sets_or_removes_env() {
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            let var = kind.account_env().to_string();
            let p = plan(&spec(kind, None, Role::ChatSeat, PermissionProfile::ReadOnly));
            assert!(p.env_set.is_empty());
            assert_eq!(p.env_remove, vec![var.clone()]);
            let p = plan(&spec(kind, Some("/h/.alt"), Role::ChatSeat, PermissionProfile::ReadOnly));
            assert_eq!(p.env_set, vec![(var, "/h/.alt".to_string())]);
            assert!(p.env_remove.is_empty());
        }
    }

    #[test]
    fn error_classification() {
        assert_eq!(classify_error_text("Claude AI usage limit reached|1798052400"), BackendError::UsageLimit);
        assert_eq!(classify_error_text("You've hit your limit · resets 5pm"), BackendError::UsageLimit);
        // Real text from Claude Code 2.1.352 (docs/samples/claude-usage-limit.jsonl).
        assert_eq!(classify_error_text("You've hit your weekly limit · resets Dec 18, 9pm (UTC) · out of usage credits"), BackendError::UsageLimit);
        assert_eq!(classify_error_text("Invalid API key · Please run /login"), BackendError::NotSignedIn);
        assert_eq!(classify_error_text("401 Unauthorized"), BackendError::NotSignedIn);
        assert_eq!(classify_error_text("disk full"), BackendError::Other);
    }
}

/// Pasted images travel inside a message's text as `[[council-image:<path>]]` lines (messages are plain
/// strings through Council's queues); each CLI gets them as real images when the message is sent.
pub const IMAGE_MARK: &str = "[[council-image:";

pub fn image_marker(path: &std::path::Path) -> String {
    format!("{IMAGE_MARK}{}]]", path.display())
}

/// The message's text without the markers, and the images' paths.
pub fn split_images(text: &str) -> (String, Vec<PathBuf>) {
    let mut out = vec![];
    let mut imgs = vec![];
    for l in text.lines() {
        match l.trim().strip_prefix(IMAGE_MARK).and_then(|r| r.strip_suffix("]]")) {
            Some(p) => imgs.push(PathBuf::from(p)),
            None => out.push(l),
        }
    }
    if imgs.is_empty() {
        return (text.to_string(), imgs);
    }
    (out.join("\n").trim_end().to_string(), imgs)
}
