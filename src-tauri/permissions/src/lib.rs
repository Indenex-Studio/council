//! Council's local delegation boundary. Callers supply trusted context, never tool-supplied scope.
pub mod discovery;
pub mod publication;
pub mod server;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub project: String,
    pub device: String,
    pub workspace: String,
    pub role: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Read,
    Edit,
    Build,
    Test,
    Stage,
    Commit,
    Branch,
    Server,
    Github,
    Browse,
    Download,
    Publish,
}
use Operation::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub scope: Scope,
    pub tool: String,
    pub operation: Operation,
    pub argv: Vec<String>,
    pub target: String,
    pub expires_ms: Option<i64>,
    pub persistent: bool,
    pub revoked: bool,
}

impl Grant {
    pub fn valid(&self) -> bool {
        let s = &self.scope;
        let tool = self.tool.as_str();
        let worker = s.role == "worker";
        !s.project.trim().is_empty()
            && s.device == "this"
            && Path::new(&s.workspace).is_absolute()
            && s.workspace
                .split('/')
                .skip(1)
                .all(|c| !matches!(c, "" | "." | ".."))
            && !s.workspace.chars().any(char::is_control)
            && (worker || s.role == "coordinator" || s.role == "reviewer")
            && matches!(
                (self.persistent, self.expires_ms),
                (true, None) | (false, Some(1..))
            )
            && (self.argv.is_empty()
                || (tool == "commandExecution"
                    && self
                        .argv
                        .iter()
                        .all(|a| !a.is_empty() && !a.chars().any(char::is_control))))
            && match self.operation {
                Github => github_read(tool) && repo(&self.target),
                Publish => s.role == "coordinator" && tool == "open_pr" && repo(&self.target),
                Browse => worker && tool == "mcp__browser__navigate" && domain(&self.target),
                Download => {
                    worker && tool == "mcp__browser__download" && download_url(&self.target)
                }
                _ => {
                    worker
                        && self.target.is_empty()
                        && match self.operation {
                            Read => matches!(tool, "Read" | "commandExecution"),
                            Edit => matches!(tool, "Edit" | "Write"),
                            Server => tool == "sandbox_server",
                            _ => tool == "commandExecution",
                        }
                }
            }
    }
}

fn repo(name: &str) -> bool {
    name.split_once('/').is_some_and(|(o, r)| {
        [o, r].iter().all(|v| {
            !v.is_empty()
                && !v.starts_with(['.', '-'])
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    })
}
fn domain(s: &str) -> bool {
    s.contains('.')
        && s.split('.').all(|p| {
            !p.is_empty()
                && !p.starts_with('-')
                && !p.ends_with('-')
                && p.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && s.rsplit('.')
            .next()
            .is_some_and(|v| v.bytes().all(|b| b.is_ascii_lowercase()))
}
pub fn host(url: &str) -> Option<&str> {
    if url.contains('\\') || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let h = url.strip_prefix("https://")?.split('/').next()?;
    (domain(h)
        && h != "localhost"
        && !h.ends_with(".localhost")
        && !h.ends_with(".local")
        && !url.contains('#')
        && !url.split('/').any(|s| matches!(s, "." | "..")))
    .then_some(h)
}
fn download_url(url: &str) -> bool {
    let Some(h) = host(url) else { return false };
    let path = &url[8 + h.len()..];
    path.len() > 1
        && !path.ends_with('/')
        && !path.contains("//")
        && path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
}

/// Both the concrete source and the owner-approved website must match exactly.
pub fn allowed_source(url: &str, sites: &[String]) -> bool {
    host(url).is_some_and(|h| sites.iter().any(|site| site == h))
}

pub fn github_read(tool: &str) -> bool {
    matches!(
        tool,
        "github_pr_view"
            | "github_pr_checks"
            | "github_actions_runs"
            | "github_actions_logs"
            | "github_releases_list"
            | "github_issue_list"
            | "github_issue_view"
            | "board_list"
    )
}

pub struct Context<'a> {
    pub scope: &'a Scope,
    pub allowed_sites: &'a [String],
    pub writable: bool,
    pub now_ms: i64,
}
/// Only trusted adapters can attest isolation/review. Unknown and owner-only actions have no variant.
pub enum Request<'a> {
    File {
        tool: &'a str,
        path: &'a str,
    },
    /// cwd must be provided by the execution host for this command.
    Command {
        tool: &'a str,
        argv: &'a [String],
        cwd: &'a str,
    },
    IsolatedServer,
    Github {
        tool: &'a str,
        repo: &'a str,
    },
    Browser {
        tool: &'a str,
        url: &'a str,
    },
    ReviewedPublish {
        repo: &'a str,
    },
}

fn confined(root: &str, path: &str, create: bool) -> bool {
    let root = Path::new(root);
    if root.canonicalize().ok().as_deref() != Some(root) {
        return false;
    }
    let p = Path::new(path);
    let p = p.strip_prefix(root).unwrap_or(p);
    if p.as_os_str().is_empty() || path.contains('\\') {
        return false;
    }
    let mut current = root.to_owned();
    for c in p.components() {
        let Component::Normal(name) = c else {
            return false;
        };
        let low = name.to_string_lossy().to_lowercase();
        if low.starts_with('.')
            || [
                "credentials",
                "secret",
                "token",
                "id_rsa",
                "id_ed25519",
                ".pem",
                ".key",
            ]
            .iter()
            .any(|s| low.contains(s))
        {
            return false;
        }
        current.push(name);
        match current.symlink_metadata() {
            Ok(m) if m.is_dir() => (),
            Ok(m) if m.is_file() && !m.is_symlink() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if m.nlink() != 1 {
                        return false;
                    }
                }
            }
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return false,
        }
    }
    current.is_file() || (create && !current.exists())
}

fn command(root: &str, argv: &[String]) -> Option<Operation> {
    let args: Vec<_> = argv.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["pwd"]
        | ["git", "status" | "log" | "diff"]
        | ["git", "status", "--short"]
        | ["git", "diff", "--stat"] => Some(Read),
        ["cat" | "head" | "tail" | "wc", file]
            if !file.starts_with('-') && confined(root, file, false) =>
        {
            Some(Read)
        }
        ["cargo", "build" | "check" | "clippy"] | ["npm", "run", "build" | "check" | "lint"] => {
            Some(Build)
        }
        ["cargo", "test"]
        | ["cargo", "test", "--lib"]
        | ["npm", "test"]
        | ["npm", "run", "test"] => Some(Test),
        ["git", "add", "--", files @ ..]
            if !files.is_empty()
                && files
                    .iter()
                    .all(|f| !f.contains([':', '*', '?', '[']) && confined(root, f, false)) =>
        {
            Some(Stage)
        }
        ["git", "commit", "-m", msg] if !msg.trim().is_empty() && !msg.contains(['\n', '\r']) => {
            Some(Commit)
        }
        ["git", "branch", branch]
        | ["git", "switch", "-c", branch]
        | ["git", "checkout", "-b", branch]
            if !branch.starts_with(['-', '/'])
                && !branch.contains("..")
                && branch
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
                && !matches!(*branch, "main" | "master" | "production" | "prod") =>
        {
            Some(Branch)
        }
        _ => None,
    }
}

/// Classify first. Even exact argv cannot turn a disallowed action into a grantable one.
pub fn evaluate(grants: &[Grant], ctx: &Context<'_>, request: Request<'_>) -> bool {
    let root = &ctx.scope.workspace;
    let (tool, op, target, argv): (&str, Operation, &str, &[String]) = match request {
        Request::File { tool, path }
            if ctx.scope.device == "this"
                && confined(root, path, tool == "Write")
                && (tool != "Write" || !Path::new(root).join(path).exists()) =>
        {
            (tool, if tool == "Read" { Read } else { Edit }, "", &[])
        }
        Request::Command { tool, argv, cwd } => {
            if argv
                .iter()
                .any(|a| a.is_empty() || a.chars().any(char::is_control))
            {
                return false;
            }
            if tool != "commandExecution"
                || cwd != root
                || ctx.scope.device != "this"
                || !Path::new(cwd).is_dir()
                || Path::new(cwd).canonicalize().ok().as_deref() != Some(Path::new(root))
            {
                return false;
            }
            let Some(op) = command(root, argv) else {
                return false;
            };
            (tool, op, "", argv)
        }
        Request::IsolatedServer => ("sandbox_server", Server, "", &[]),
        Request::Github { tool, repo } => (tool, Github, repo, &[]),
        Request::ReviewedPublish { repo } => ("open_pr", Publish, repo, &[]),
        Request::Browser { tool, url } => {
            if !allowed_source(url, ctx.allowed_sites) {
                return false;
            }
            let Some(h) = host(url) else { return false };
            if tool == "mcp__browser__navigate" {
                (tool, Browse, h, &[])
            } else {
                (tool, Download, url, &[])
            }
        }
        _ => return false,
    };
    if ctx.now_ms <= 0 || (!ctx.writable && !matches!(op, Github | Publish)) {
        return false;
    }
    grants.iter().any(|g| {
        g.valid()
            && !g.revoked
            && &g.scope == ctx.scope
            && g.tool == tool
            && g.operation == op
            && g.target == target
            && (g.argv.is_empty() || g.argv == argv)
            && g.expires_ms.map_or(true, |end| ctx.now_ms < end)
    })
}

#[cfg(test)]
mod tests;

/// Parse a single literal command. Reject expansions, redirection, nested shells and stdin.
fn literal(mut cmd: &str) -> Option<Vec<String>> {
    for prefix in ["/usr/bin/bash -lc ", "/bin/bash -lc ", "/bin/sh -c "] {
        if let Some(rest) = cmd.strip_prefix(prefix) {
            let quote = rest.chars().next()?;
            if !matches!(quote, '\'' | '"') {
                return None;
            }
            cmd = rest.strip_prefix(quote)?.strip_suffix(quote)?;
            if cmd.contains(quote) {
                return None;
            }
            break;
        }
    }
    let mut args = vec![];
    let mut word = String::new();
    let mut quote = None;
    for c in cmd.chars() {
        if c.is_ascii_alphanumeric() || "-_./".contains(c) || (c == ' ' && quote.is_some()) {
            word.push(c)
        } else if c == ' ' {
            if !word.is_empty() {
                args.push(std::mem::take(&mut word))
            }
        } else if matches!(c, '\'' | '"') {
            if quote == Some(c) && !word.is_empty() {
                quote = None
            } else if quote.is_none() && word.is_empty() {
                quote = Some(c)
            } else {
                return None;
            }
        } else {
            return None;
        }
    }
    if !word.is_empty() {
        args.push(word)
    }
    quote.is_none().then_some(args)
}

pub fn approval(
    grants: &[Grant],
    ctx: &Context<'_>,
    tool: &str,
    input: &serde_json::Value,
) -> bool {
    let Some(obj) = input.as_object() else {
        return false;
    };
    let keys = |allowed: &[&str]| obj.keys().all(|k| allowed.contains(&k.as_str()));
    if ctx.scope.role != "worker" || !ctx.writable {
        return false;
    }
    match tool {
        "Read" | "Write" | "Edit" => {
            let Some(path) = input["file_path"].as_str() else {
                return false;
            };
            if tool == "Edit"
                && (!input["old_string"].as_str().is_some_and(|s| !s.is_empty())
                    || !input["new_string"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
                    || input["replace_all"] == true)
            {
                return false;
            }
            Path::new(path).is_absolute()
                && keys(&[
                    "file_path",
                    "offset",
                    "limit",
                    "pages",
                    "content",
                    "old_string",
                    "new_string",
                    "replace_all",
                ])
                && evaluate(grants, ctx, Request::File { tool, path })
        }
        "mcp__browser__navigate" | "mcp__browser__download" => {
            keys(&["url"])
                && input["url"]
                    .as_str()
                    .is_some_and(|url| evaluate(grants, ctx, Request::Browser { tool, url }))
        }
        // Claude Bash tool input is model-provided. Even a claimed cwd is not
        // evidence of the persistent shell's actual working directory.
        "Bash" => false,
        "commandExecution" => {
            let Some(cwd) = input["cwd"].as_str() else {
                return false;
            };
            if !keys(&[
                "threadId",
                "turnId",
                "itemId",
                "approvalId",
                "command",
                "cwd",
                "reason",
                "commandActions",
                "availableDecisions",
                "networkApprovalContext",
                "additionalPermissions",
                "proposedNetworkPolicyAmendments",
                "proposedExecpolicyAmendment",
                "kind",
            ]) || input["cwd"].as_str() != Some(ctx.scope.workspace.as_str())
                || !input["networkApprovalContext"].is_null()
                || !input["additionalPermissions"].is_null()
                || !input["proposedNetworkPolicyAmendments"].is_null()
                || !input["kind"].is_null()
                || !input["proposedExecpolicyAmendment"].is_null()
                || (!input["availableDecisions"].is_null()
                    && !input["availableDecisions"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == "accept")))
                || input["reason"].as_str().is_some_and(|s| {
                    [
                        "network",
                        "domain",
                        "allowlist",
                        "internet",
                        "proxy",
                        "privilege",
                        "outside",
                    ]
                    .iter()
                    .any(|w| s.to_lowercase().contains(w))
                })
            {
                return false;
            }
            let Some(argv) = input["command"].as_str().and_then(literal) else {
                return false;
            };
            evaluate(
                grants,
                ctx,
                Request::Command {
                    tool,
                    argv: &argv,
                    cwd,
                },
            )
        }
        _ => false,
    }
}

/// The complete issue-write target shown to the owner before a coordinator spawn.
#[derive(PartialEq, Eq)]
pub struct Claim {
    project: String,
    repo: String,
    issue: i64,
    backend: String,
    cloud: bool,
    title: String,
}

impl Claim {
    /// One line for the approval card, stored issue thread and CLAIM comment.
    pub fn canonical_title(title: &str) -> String {
        title.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub fn new(
        project: &str,
        repo: &str,
        issue: i64,
        backend: &str,
        cloud: bool,
        title: &str,
    ) -> Self {
        Self {
            project: project.into(),
            repo: repo.into(),
            issue,
            backend: backend.into(),
            cloud,
            title: Self::canonical_title(title),
        }
    }
    pub fn authorized(&self, creator: &str, approval: Option<&Self>) -> bool {
        creator == "user" || (creator == "coordinator" && approval == Some(self))
    }
}
