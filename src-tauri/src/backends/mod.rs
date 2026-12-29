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
    pub effort: Option<String>,
    pub route_reason: Option<String>,
    pub mcp: Option<McpLaunch>,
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
    /// Verified on the execution host. Shared by the process and permission builders.
    pub(crate) checkout: Option<Box<crate::projects::workspace::Checkout>>,
    /// Chat seat in a project group chat: may read (never change) the repo it runs in.
    pub read_repo: bool,
    /// May search the web and read any page (Claude WebSearch + WebFetch; Codex `web_search="live"`, which
    /// runs on OpenAI's side, so the sandbox stays without network).
    pub web_research: bool,
    /// Extra environment for the session (a worker's own temp folder).
    pub env_extra: Vec<(String, String)>,
    /// Runs on another computer with that computer's own MCP servers (its claude/codex config), since
    /// this computer's tool commands don't exist there. These names are allowed without asking.
    pub device_tools: Option<Vec<String>>,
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
            effort: None,
            route_reason: None,
            mcp: None,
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
            checkout: None,
            web_research: false,
            env_extra: vec![],
            device_tools: None,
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
    /// Background work on this computer (a local worker): started at lower CPU and I/O
    /// priority, with starts staggered (see `priority`).
    pub background: bool,
}

impl CommandPlan {
    /// Start it with piped stdio. Retries briefly on "Text file busy" (ETXTBSY): a just-written
    /// executable can still be open for writing in another thread's freshly forked child.
    pub async fn spawn_piped(&self) -> anyhow::Result<tokio::process::Child> {
        self.spawn_checked(|| Ok(())).await
    }

    /// A guard returned by the check serializes the actual spawn with Stop.
    /// Release it before any I/O or retry delay and reacquire on each attempt.
    pub async fn spawn_checked<G>(&self, check: impl Fn() -> anyhow::Result<G>) -> anyhow::Result<tokio::process::Child> {
        use std::process::Stdio;
        if self.background {
            crate::priority::stagger().await;
        }
        let mut tries = 0;
        loop {
            let mut command = self.to_command();
            command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let spawned = {
                let _guard = check()?;
                command.spawn()
            };
            match spawned {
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
                r => return r.map_err(Into::into),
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
        if self.background {
            crate::priority::lower(&mut c, crate::priority::worker_nice());
        }
        c
    }

    pub fn args_str(&self) -> Vec<String> {
        self.args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }
}

pub fn plan(spec: &LaunchSpec) -> CommandPlan {
    let mut p = match spec.account.kind {
        BackendKind::Claude => claude::plan(spec),
        BackendKind::Codex => codex::plan(spec),
    };
    if spec.role == Role::Worker {
        p.env_remove.extend(["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"].map(String::from));
        if spec.remote.is_none() {
            // Workers' own builds and tests run here: let the desktop and Council's window go first.
            p.background = true;
            // The PATH and DOTNET_ROOT a terminal here has (Council may be started from the desktop).
            // Shared build servers would outlive the worker and be ended with it
            // (projects::lifecycle), so a local worker's .NET builds don't start them.
            let no_shared_servers = [("MSBUILDDISABLENODEREUSE", "1"), ("DOTNET_CLI_USE_MSBUILD_SERVER", "0"), ("UseSharedCompilation", "false")]
                .map(|(k, v)| (k.to_string(), v.to_string()));
            for (k, v) in crate::priority::worker_env().into_iter().chain(crate::user_env::worker_env()).chain(no_shared_servers) {
                if !p.env_set.iter().any(|(e, _)| *e == k) {
                    p.env_set.push((k, v));
                }
            }
        }
    }
    match &spec.remote {
        Some(r) => remote_plan(spec, p, r),
        None => p,
    }
}

/// The same CLI, started on another computer through `council node` over SSH (see devices.rs). The
/// device's own CLI is used, with the account's config folder: a folder under this computer's home
/// is the same folder under the device's home (`~/…`), and the default folder stays the default.
/// devices::check_account verifies the device is signed in there as the same account.
fn remote_plan(spec: &LaunchSpec, p: CommandPlan, r: &RemoteTarget) -> CommandPlan {
    let var = spec.account.kind.account_env().to_string();
    let mut env_set: Vec<(String, String)> = p.env_set.into_iter().filter(|(k, _)| *k != var).collect();
    let mut env_remove = p.env_remove;
    match crate::devices::account_folder(&spec.account) {
        Some(folder) => {
            env_remove.retain(|k| *k != var);
            env_set.push((var, folder));
        }
        None if !env_remove.contains(&var) => env_remove.push(var),
        None => {}
    }
    let program = match spec.account.kind {
        BackendKind::Claude => "claude",
        BackendKind::Codex => "codex",
    };
    let req = serde_json::json!({
        "op": "run_worker",
        "checkout": spec.checkout,
        "program": program,
        "args": p.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "cwd": spec.cwd,
        "env_set": env_set,
        "env_remove": env_remove,
    });
    crate::devices::node_plan(&r.device, &req, &r.forwards)
}

/// Where a worker runs when it isn't this computer.
#[derive(Debug, Clone)]
pub struct RemoteTarget {
    pub device: crate::devices::DeviceConfig,
    /// `ssh -R` socket forwards (Council's tools socket): (path there, path here).
    pub forwards: Vec<(String, PathBuf)>,
    /// devices::check_account confirmed the device is signed in as this account, so its usage
    /// limits are the account's own.
    pub verified: bool,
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
    ApprovalCancelled { id: String },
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

/// Whether a turn that ended with this message only lost its connection, or found the service down.
/// Nothing is wrong with the turn itself, so going on later is safe and likely to work. A request the
/// service refused (4xx) fails the same way every time, and the last words of a process that died
/// can be about anything.
pub fn connection_lost(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    let code = ["error: ", "error ", "status ", "status: "].iter()
        .flat_map(|k| m.match_indices(k).map(|(i, _)| &m[i + k.len()..]))
        .find_map(|rest| {
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            rest[..digits].parse::<u16>().ok().filter(|n| (400..600).contains(n))
        });
    if m.contains(" process ended: ") || code.is_some_and(|n| n < 500) {
        return false;
    }
    classify_error_text(msg) == BackendError::Other
        && (code.is_some() || ["no internet route", "check your connection", "connection error", "unable to connect", "network is unreachable",
            "waiting for network", "ehostunreach", "enetunreach", "enotfound", "eai_again", "econnrefused", "econnreset", "etimedout",
            "socket hang up", "fetch failed", "connection reset", "connection closed", "request timed out", "stream disconnected",
            "stream closed before", "connection failed:", "error while reading the server response", "overloaded", "service unavailable"]
            .iter().any(|k| m.contains(k)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_connection_is_told_from_other_errors() {
        for m in ["API Error: No internet route — check your connection or VPN (EHOSTUNREACH)", "API Error: Connection error.",
            "API Error: 503 Service Unavailable", "API Error: Request timed out.", "unexpected status 502 Bad Gateway: x", "TypeError: fetch failed",
            "API Error: 529 {\"type\":\"overloaded_error\"}", "stream disconnected before completion: error sending request",
            "Connection failed: error sending request for url (https://example.com)", "Error while reading the server response: error decoding response body, request id: r1"] {
            assert!(connection_lost(m), "{m}");
        }
        for m in ["API Error: 400 prompt is too long", "You've hit your weekly limit", "Please run /login · API Error: 401 unauthorized", "The turn failed", "interrupted",
            "API Error: 400 {\"message\":\"Unable to download image: request timed out\"}", "unexpected status 404 Not Found: connection closed", "API Error: 5 tools failed",
            "The claude process ended: Error: MCP server failed to start: connection closed", "The codex process ended: ECONNREFUSED /run/council.sock"] {
            assert!(!connection_lost(m), "{m}");
        }
    }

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

/// Only validated Council files enter the queue. Prompt text is never parsed as a path.
#[derive(Debug, Clone)]
pub struct Prompt {
    pub text: String,
    pub images: Vec<PathBuf>,
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self { text, images: vec![] }
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self { text.to_owned().into() }
}

impl Prompt {
    pub fn body(&self) -> &str {
        if self.text.trim().is_empty() && !self.images.is_empty() { "(image)" } else { &self.text }
    }
}

fn encoded_image(path: &std::path::Path) -> Result<(&'static str, String)> {
    use base64::Engine;
    use anyhow::Context;
    let bytes = std::fs::read(path).context("Cannot read attachment. Paste the image again")?;
    let (mime, _) = crate::visuals::sniff(&bytes).filter(|(m, _)| m.starts_with("image/")).context("Invalid image attachment")?;
    Ok((mime, base64::engine::general_purpose::STANDARD.encode(bytes)))
}
