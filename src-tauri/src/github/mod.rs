//! GitHub through the user's signed-in `gh` (argument lists, no shell). Off unless Settings → GitHub
//! features is on. Council never merges a PR and never adds a `cleared` label: there is no code path
//! for either, and a test checks every command built here.

pub mod board;
mod issue_review;

use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Labels and words Council must never apply or run.
const FORBIDDEN: &[&str] = &["cleared", "merge"];

pub fn gh_program(st: &AppState) -> Result<PathBuf> {
    let s = st.settings();
    if !s.gh_path.trim().is_empty() {
        return crate::paths::validate_executable(&s.gh_path, &st.paths.home);
    }
    crate::paths::which("gh").context("`gh` (GitHub CLI) was not found on PATH")
}

pub fn enabled(st: &AppState) -> Result<()> {
    if !st.settings().github_enabled {
        bail!("GitHub features are off. Turn them on in Settings → Git and GitHub.");
    }
    Ok(())
}

/// Refuse any `gh` command that would merge or add the `cleared` label.
fn check_args(args: &[String]) -> Result<()> {
    if args.first().map(String::as_str) == Some("pr") && args.get(1).map(String::as_str) == Some("merge") {
        bail!("Council never merges pull requests");
    }
    match (args.first().map(String::as_str), args.get(1).map(String::as_str)) {
        (Some("label"), Some("create")) => bail!("Council never creates repository labels"),
        (Some("issue" | "pr"), Some("edit" | "create")) => issue_review::check_label_args(&args[2..])?,
        (Some("api"), Some("graphql")) => {
            let query = args.join(" ").to_lowercase();
            if query.contains("mergepullrequest") || query.contains("enablepullrequestautomerge") {
                bail!("Council never merges pull requests");
            }
        }
        _ => {}
    }
    Ok(())
}

pub async fn gh(st: &AppState, args: &[String]) -> Result<String> {
    check_args(args)?;
    let program = gh_program(st)?;
    let mut c = tokio::process::Command::new(program);
    c.args(args)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(90), c.output()).await.context("gh took too long")??;
    if !out.status.success() {
        bail!("gh {}: {}", args.iter().take(3).cloned().collect::<Vec<_>>().join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn a(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

pub fn check_repo(repo: &str) -> Result<()> {
    let ok = repo.split('/').count() == 2 && repo.split('/').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)));
    if !ok {
        bail!("Repository must look like owner/repo");
    }
    Ok(())
}

pub fn lane_label(backend: &str) -> String {
    format!("lane: {backend}")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Issue {
    pub number: i64,
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created_at: String,
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x[key].as_str().map(String::from)).collect()
}

pub fn parse_issue(v: &Value) -> Issue {
    Issue {
        number: v["number"].as_i64().unwrap_or(0),
        title: v["title"].as_str().unwrap_or("").into(),
        state: v["state"].as_str().unwrap_or("").into(),
        url: v["url"].as_str().unwrap_or("").into(),
        labels: names(&v["labels"], "name"),
        assignees: names(&v["assignees"], "login"),
        body: v["body"].as_str().map(String::from),
        comments: v["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| Comment { author: c["author"]["login"].as_str().unwrap_or("").into(), body: c["body"].as_str().unwrap_or("").into(), created_at: c["createdAt"].as_str().unwrap_or("").into() })
            .collect(),
        updated_at: v["updatedAt"].as_str().map(String::from),
    }
}

pub async fn issues(st: &AppState, repo: &str, search: Option<&str>) -> Result<Vec<Issue>> {
    enabled(st)?;
    check_repo(repo)?;
    let mut args = a(&["issue", "list", "--repo", repo, "--state", "open", "--limit", "300", "--json", "number,title,state,url,labels,assignees,updatedAt"]);
    if let Some(q) = search.filter(|q| !q.trim().is_empty()) {
        args.extend(["--search".into(), q.to_string()]);
    }
    let v: Value = serde_json::from_str(&gh(st, &args).await?)?;
    Ok(v.as_array().into_iter().flatten().map(parse_issue).collect())
}

pub async fn issue(st: &AppState, repo: &str, number: i64) -> Result<Issue> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["issue", "view", &number.to_string(), "--repo", repo, "--json", "number,title,state,url,labels,assignees,body,comments,updatedAt"])).await?)?;
    Ok(parse_issue(&v))
}

/// Verify both directions against one repository snapshot. Only additions
/// are subject to the forbidden-label policy. Removing cleared is allowed.
pub(crate) async fn require_labels(st: &AppState, repo: &str, additions: &[String], removals: &[String]) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    for label in additions { issue_review::check_single_label(label)?; }
    let have: Value = serde_json::from_str(&gh(st, &a(&["label", "list", "--repo", repo, "--limit", "500", "--json", "name"])).await?)?;
    let have = names(&have, "name");
    for label in additions.iter().chain(removals) {
        if !have.iter().any(|h| h.eq_ignore_ascii_case(label)) {
            bail!("Could not verify label {label:?} in {repo}. Council cannot create repository labels.");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct IssueChange {
    #[serde(default)]
    pub add_labels: Vec<String>,
    #[serde(default)]
    pub remove_labels: Vec<String>,
    #[serde(default)]
    pub add_assignees: Vec<String>,
    #[serde(default)]
    pub remove_assignees: Vec<String>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub close: bool,
}

impl IssueChange {
    pub fn describe(&self, number: i64) -> String {
        let mut p = vec![];
        if !self.add_labels.is_empty() {
            p.push(format!("add labels {:?}", self.add_labels));
        }
        if !self.remove_labels.is_empty() {
            p.push(format!("remove labels {:?}", self.remove_labels));
        }
        if !self.add_assignees.is_empty() {
            p.push(format!("assign {:?}", self.add_assignees));
        }
        if !self.remove_assignees.is_empty() {
            p.push(format!("unassign {:?}", self.remove_assignees));
        }
        if let Some(c) = &self.comment {
            p.push(format!("comment {c:?}"));
        }
        if self.close {
            p.push("close it".into());
        }
        format!("On issue #{number}: {}", p.join("; "))
    }
}

/// Bind each write to the project seen at confirmation, including changes
/// away from the repository and back while an earlier gh call was pending.
pub(crate) fn check_issue_target(st: &AppState, project: &crate::store::Project, session: Option<&crate::mcp::Grant>) -> Result<()> {
    enabled(st)?;
    let current = st.store.project(&project.id)?;
    if current.updated_at != project.updated_at || current.github_repo != project.github_repo || current.github_repo.is_none() {
        bail!("Project changed during issue update");
    }
    if let Some(g) = session {
        let caller = st.store.thread(&g.thread_id)?;
        if g.project_id != project.id || g.owner != crate::mcp::Owner::Coordinator
            || caller.project_id != project.id || caller.kind != "coordinator"
            || !crate::projects::routine::current(st, &g.thread_id, &g.policy) || !st.grants.active(g) {
            bail!("Session expired during issue update");
        }
    }
    Ok(())
}

/// Labels, assignees, a comment, closing. All through `gh issue edit/comment/close`.
pub async fn update_issue(st: &AppState, repo: &str, number: i64, ch: &IssueChange, check: impl Fn() -> Result<()> + Sync) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    let ch = ch.normalized()?;
    let n = number.to_string();
    if !ch.add_labels.is_empty() || !ch.remove_labels.is_empty() {
        check()?;
        require_labels(st, repo, &ch.add_labels, &ch.remove_labels).await?;
    }
    let mut args = a(&["issue", "edit", &n, "--repo", repo]);
    let before = args.len();
    for l in &ch.add_labels {
        args.extend(["--add-label".into(), l.clone()]);
    }
    for l in &ch.remove_labels {
        args.extend(["--remove-label".into(), l.clone()]);
    }
    for u in &ch.add_assignees {
        args.extend(["--add-assignee".into(), u.clone()]);
    }
    for u in &ch.remove_assignees {
        args.extend(["--remove-assignee".into(), u.clone()]);
    }
    if args.len() > before {
        check()?;
        gh(st, &args).await?;
    }
    if let Some(c) = ch.comment.as_deref().filter(|c| !c.trim().is_empty()) {
        check()?;
        gh(st, &a(&["issue", "comment", &n, "--repo", repo, "--body", c])).await?;
    }
    if ch.close {
        check()?;
        gh(st, &a(&["issue", "close", &n, "--repo", repo])).await?;
    }
    Ok(())
}

pub async fn create_issue(st: &AppState, repo: &str, title: &str, body: &str) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    if title.trim().is_empty() {
        bail!("An issue needs a title");
    }
    Ok(gh(st, &a(&["issue", "create", "--repo", repo, "--title", title, "--body", body])).await?.trim().to_string())
}

/// The claim protocol: labels `claimed` + `lane: <backend>`, assignee @me, and a CLAIM comment.
pub async fn claim(st: &AppState, repo: &str, number: i64, backend: &str, branch: &str, next: &str, check: impl Fn() -> Result<()> + Sync) -> Result<()> {
    let ch = IssueChange {
        add_labels: vec!["claimed".into(), lane_label(backend)],
        add_assignees: vec!["@me".into()],
        comment: Some(format!("CLAIM lane:{backend} branch:{branch} next:{}", council_permissions::Claim::canonical_title(next))),
        ..Default::default()
    };
    update_issue(st, repo, number, &ch, check).await
}

pub async fn release(st: &AppState, repo: &str, number: i64, backend: &str, where_: &str, check: impl Fn() -> Result<()> + Sync) -> Result<()> {
    let ch = IssueChange { remove_labels: vec!["claimed".into(), lane_label(backend)], comment: Some(format!("RELEASE {}", one_line(where_))), ..Default::default() };
    update_issue(st, repo, number, &ch, check).await
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()
}

/// The PR body Council writes: lane first line, issue link, summary.
pub fn pr_body(backend: &str, issue: Option<i64>, closes: bool, summary: &str) -> String {
    let who = if backend == "codex" { "Built by Codex" } else { "Built by Claude" };
    let mut b = format!("{who} (via Council).\n\n");
    if let Some(n) = issue {
        b.push_str(&format!("{} #{n}\n\n", if closes { "Closes" } else { "Part of" }));
    }
    b.push_str(summary.trim());
    b
}

/// Create a PR only for the reviewed commit already on GitHub. Never merges.
pub async fn open_pr_for_pushed(st: &AppState, repo: &str, branch: &str, base: &str, title: &str, body: &str, backend: &str, approved: &str, check: impl Fn() -> Result<()> + Sync) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let lane = lane_label(backend);
    if branch_head(st, repo, branch).await?.as_deref() != Some(approved) {
        bail!("Remote branch changed before label lookup");
    }
    check()?;
    require_labels(st, repo, std::slice::from_ref(&lane), &[]).await?;
    if branch_head(st, repo, branch).await?.as_deref() != Some(approved) {
        bail!("The remote branch no longer matches the approved commit");
    }
    check()?;
    let url = gh(st, &a(&["pr", "create", "--repo", repo, "--head", branch, "--base", base, "--title", title, "--body", body, "--label", &lane])).await?;
    Ok(url.lines().last().unwrap_or("").trim().to_string())
}

/// The latest commit of a branch on GitHub, if it exists.
pub async fn branch_head(st: &AppState, repo: &str, branch: &str) -> Result<Option<String>> {
    enabled(st)?;
    check_repo(repo)?;
    if branch.contains("..") || branch.starts_with('-') || branch.contains(char::is_whitespace) {
        bail!("bad branch name");
    }
    match gh(st, &a(&["api", &format!("repos/{repo}/branches/{branch}"), "-q", ".commit.sha"])).await {
        Ok(s) => Ok(Some(s.trim().to_string()).filter(|s| s.len() >= 7)),
        Err(e) if e.to_string().contains("Branch not found") || e.to_string().contains("404") => Ok(None),
        Err(e) => Err(e),
    }
}

/// Push only the checked commit. Use a private bare repository with the worker's
/// objects, so later changes to its remotes, URL rewriting, hooks or push defaults
/// cannot change the destination or add refs. Authentication stays with gh.
pub async fn push_branch(st: &AppState, repo: &str, worktree: &Path, branch: &str, approved: &str, check: impl Fn() -> Result<()>) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    if !worktree.is_absolute() { bail!("Publishing requires a local worktree") }
    let git = |args: &[&str]| crate::projects::git::git(worktree, args);
    let objects = git(&["rev-parse", "--path-format=absolute", "--git-path", "objects"])?;
    let objects = Path::new(objects.trim_end());
    if !objects.is_absolute() || !objects.is_dir() { bail!("Invalid Git object directory") }
    let gh_path = gh_program(st)?;
    let gh = gh_path.to_str().context("Invalid gh path")?;
    if !gh_path.is_absolute() || !gh.bytes().all(|c| c.is_ascii_alphanumeric() || b"/-._+".contains(&c)) {
        bail!("Choose a simple absolute gh executable path before publishing");
    }
    let dir = tempfile::Builder::new().prefix("publish-").tempdir_in(&st.paths.runtime)?;
    let isolated = || {
        let mut c = tokio::process::Command::new("git");
        for key in std::env::vars_os().map(|(k, _)| k).filter(|k| k.as_encoded_bytes().starts_with(b"GIT_")) {
            c.env_remove(key);
        }
        c.current_dir(dir.path()).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0").env("GIT_ALLOW_PROTOCOL", "https").env("GH_HOST", "github.com")
            .stdin(std::process::Stdio::null()).kill_on_drop(true);
        c
    };
    if !isolated().args(["init", "--quiet", "--bare", "--template="]).output().await?.status.success() {
        bail!("Could not isolate Git publication");
    }
    let plan = council_permissions::publication::prepare(repo, branch, approved, git)?;
    check()?;
    let out = isolated().env("GIT_OBJECT_DIRECTORY", objects)
        .args(["-c", "http.followRedirects=false", "-c", "credential.helper=", "-c",
            &format!("credential.helper={gh} auth git-credential"), "push", "--no-follow-tags",
            "--recurse-submodules=no", "--", &plan.url, &plan.refspec])
        .output().await?;
    if !out.status.success() { bail!("Git refused to push the approved commit") }
    Ok(())
}

// ---- Read-only views for the coordinator and workers (PRs, checks, Actions runs and logs, releases) ----

/// A value passed to gh as an argument, not a flag.
fn plain(v: &str, what: &str) -> Result<String> {
    let v = v.trim();
    if v.is_empty() || v.starts_with('-') || v.len() > 200 || v.contains('\n') {
        bail!("Not a valid {what}");
    }
    Ok(v.to_string())
}

/// A PR by number or github.com URL.
fn pr_ref(v: &Value) -> Result<String> {
    if let Some(n) = v.as_i64() {
        return Ok(n.to_string());
    }
    let s = v.as_str().unwrap_or("").trim().trim_start_matches('#');
    if s.parse::<i64>().is_ok() || s.starts_with("https://github.com/") {
        return plain(s, "pull request");
    }
    bail!("Give the pull request's number or URL")
}

fn tail(s: &str, lines: usize) -> String {
    let v: Vec<&str> = s.lines().collect();
    let start = v.len().saturating_sub(lines);
    let mut out = String::new();
    if start > 0 {
        out.push_str(&format!("… ({start} earlier lines left out)\n"));
    }
    out.push_str(&v[start..].join("\n"));
    out
}

pub async fn pr_view(st: &AppState, repo: &str, pr: &Value) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let r = pr_ref(pr)?;
    let out = gh(st, &a(&["pr", "view", &r, "--repo", repo, "--json", "number,title,state,isDraft,url,author,headRefName,headRefOid,baseRefName,mergeable,mergeStateStatus,reviewDecision,labels,createdAt,updatedAt,mergedAt,closedAt,additions,deletions,changedFiles,body,statusCheckRollup,reviews,comments"])).await?;
    let mut v: Value = serde_json::from_str(&out)?;
    // Keep it readable: short body, last comments and reviews, checks as name/status/conclusion.
    if let Some(b) = v["body"].as_str() {
        v["body"] = json!(b.chars().take(4000).collect::<String>());
    }
    for k in ["comments", "reviews"] {
        if let Some(arr) = v[k].as_array() {
            let keep: Vec<Value> = arr.iter().rev().take(10).rev().map(|c| json!({"author": c["author"]["login"], "state": c["state"], "body": c["body"].as_str().unwrap_or("").chars().take(1500).collect::<String>(), "at": c["createdAt"].as_str().or(c["submittedAt"].as_str())})).collect();
            v[k] = json!(keep);
        }
    }
    if let Some(arr) = v["statusCheckRollup"].as_array() {
        let checks: Vec<Value> = arr.iter().map(|c| json!({"name": c["name"].as_str().or(c["context"].as_str()), "workflow": c["workflowName"], "status": c["status"], "conclusion": c["conclusion"].as_str().or(c["state"].as_str()), "url": c["detailsUrl"].as_str().or(c["targetUrl"].as_str())})).collect();
        v["statusCheckRollup"] = json!(checks);
    }
    Ok(serde_json::to_string_pretty(&v)?)
}

pub async fn pr_checks(st: &AppState, repo: &str, pr: &Value) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let r = pr_ref(pr)?;
    // From the PR's check rollup (works with every gh version; `gh pr checks --json` is newer).
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", &r, "--repo", repo, "--json", "number,headRefOid,statusCheckRollup"])).await?)?;
    let mut counts = std::collections::BTreeMap::new();
    let checks: Vec<Value> = v["statusCheckRollup"].as_array().into_iter().flatten().map(|c| {
        let status = c["status"].as_str().unwrap_or("COMPLETED");
        let concl = c["conclusion"].as_str().or(c["state"].as_str()).unwrap_or("");
        let bucket = match (status, concl) {
            (s, _) if s != "COMPLETED" => "pending",
            (_, "SUCCESS") => "pass",
            (_, "SKIPPED" | "NEUTRAL") => "skipping",
            (_, "CANCELLED") => "cancel",
            (_, "PENDING" | "EXPECTED") => "pending",
            _ => "fail",
        };
        *counts.entry(bucket).or_insert(0) += 1;
        json!({"name": c["name"].as_str().or(c["context"].as_str()), "workflow": c["workflowName"], "bucket": bucket, "status": status, "conclusion": concl, "started": c["startedAt"], "completed": c["completedAt"], "url": c["detailsUrl"].as_str().or(c["targetUrl"].as_str())})
    }).collect();
    Ok(serde_json::to_string_pretty(&json!({"pr": v["number"], "commit": v["headRefOid"], "summary": counts, "checks": checks}))?)
}

pub async fn actions_runs(st: &AppState, repo: &str, args: &Value) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let limit = args["limit"].as_i64().unwrap_or(20).clamp(1, 100).to_string();
    let mut v = a(&["run", "list", "--repo", repo, "--limit", &limit, "--json", "databaseId,displayTitle,workflowName,headBranch,headSha,event,status,conclusion,createdAt,updatedAt,startedAt,url"]);
    for (k, flag) in [("branch", "--branch"), ("workflow", "--workflow"), ("status", "--status"), ("event", "--event"), ("commit", "--commit")] {
        if let Some(x) = args[k].as_str().filter(|x| !x.trim().is_empty()) {
            v.push(flag.into());
            v.push(plain(x, k)?);
        }
    }
    let out: Value = serde_json::from_str(&gh(st, &v).await?)?;
    Ok(serde_json::to_string_pretty(&out)?)
}

pub async fn actions_logs(st: &AppState, repo: &str, args: &Value) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let run = args["run_id"].as_i64().map(|n| n.to_string()).or_else(|| args["run_id"].as_str().map(|s| s.trim().to_string())).filter(|s| s.parse::<u64>().is_ok()).context("`run_id` (a number from github_actions_runs) is required")?;
    let lines = args["lines"].as_u64().unwrap_or(300).clamp(20, 3000) as usize;
    // The run's jobs and steps first, so the log has context.
    let info: Value = serde_json::from_str(&gh(st, &a(&["run", "view", &run, "--repo", repo, "--json", "databaseId,displayTitle,workflowName,headBranch,headSha,status,conclusion,url,jobs"])).await?)?;
    let jobs: Vec<Value> = info["jobs"].as_array().into_iter().flatten().map(|j| {
        let failed: Vec<&str> = j["steps"].as_array().into_iter().flatten().filter(|s| s["conclusion"] == "failure").filter_map(|s| s["name"].as_str()).collect();
        json!({"id": j["databaseId"], "name": j["name"], "status": j["status"], "conclusion": j["conclusion"], "failed_steps": failed, "url": j["url"]})
    }).collect();
    let mut log_args = a(&["run", "view", &run, "--repo", repo]);
    if let Some(job) = args["job_id"].as_i64().map(|n| n.to_string()).or_else(|| args["job_id"].as_str().map(String::from)).filter(|s| s.parse::<u64>().is_ok()) {
        log_args.extend(["--job".to_string(), job]);
    }
    let failed_only = args["failed_only"].as_bool().unwrap_or(true);
    log_args.push(if failed_only { "--log-failed" } else { "--log" }.into());
    let log = match gh(st, &log_args).await {
        Ok(l) if l.trim().is_empty() => if failed_only { "(no failed steps; pass failed_only false for the whole log)".into() } else { "(empty log)".into() },
        Ok(l) => tail(&l, lines),
        Err(e) => format!("(log not available: {e:#}; a run still in progress has no log yet)"),
    };
    let head = json!({"run": run, "title": info["displayTitle"], "workflow": info["workflowName"], "branch": info["headBranch"], "commit": info["headSha"], "status": info["status"], "conclusion": info["conclusion"], "url": info["url"], "jobs": jobs});
    Ok(format!("{}\n\n--- log ({}last {lines} lines) ---\n{log}", serde_json::to_string_pretty(&head)?, if failed_only { "failed steps, " } else { "" }))
}

pub async fn releases(st: &AppState, repo: &str, limit: i64) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let out: Value = serde_json::from_str(&gh(st, &a(&["release", "list", "--repo", repo, "--limit", &limit.clamp(1, 100).to_string(), "--json", "name,tagName,isDraft,isPrerelease,isLatest,publishedAt,createdAt"])).await?)?;
    Ok(serde_json::to_string_pretty(&out)?)
}

#[derive(Debug, Clone, Serialize)]
pub struct PrState {
    pub state: String,
    pub url: String,
}

pub async fn pr_state(st: &AppState, url: &str) -> Result<PrState> {
    if !url.starts_with("https://github.com/") {
        bail!("Not a GitHub PR link");
    }
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", url, "--json", "state,url"])).await?)?;
    Ok(PrState { state: v["state"].as_str().unwrap_or("").into(), url: v["url"].as_str().unwrap_or(url).into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_merge_never_cleared() {
        assert!(check_args(&a(&["pr", "merge", "5"])).is_err());
        assert!(check_args(&a(&["issue", "edit", "5", "--add-label", "cleared"])).is_err());
        assert!(check_args(&a(&["issue", "edit", "5", "--add-label", "Cleared"])).is_err());
        assert!(check_args(&a(&["pr", "create", "--label", "cleared"])).is_err());
        assert!(check_args(&a(&["api", "graphql", "-f", "query=mutation{mergePullRequest(input:{})}"])).is_err());
        assert!(check_args(&a(&["issue", "edit", "5", "--add-label", "claimed"])).is_ok());
        assert!(check_args(&a(&["issue", "edit", "5", "--remove-label", "cleared"])).is_ok(), "removing is fine");
    }

    #[test]
    fn bodies_and_descriptions() {
        let b = pr_body("codex", Some(5777), false, "Fixed it.");
        assert!(b.starts_with("Built by Codex"));
        assert!(b.contains("Part of #5777"));
        assert!(pr_body("claude", Some(1), true, "").contains("Closes #1"));
        let d = IssueChange { add_labels: vec!["bug".into()], comment: Some("hi".into()), ..Default::default() }.describe(7);
        assert_eq!(d, r#"On issue #7: add labels ["bug"]; comment "hi""#);
        assert!(check_repo("Indenex-Studio/Hearthwood").is_ok());
        assert!(check_repo("bad repo").is_err());
        assert_eq!(one_line("a\n  b\tc"), "a b c");
    }

    #[test]
    fn parses_issue_json() {
        let v: Value = serde_json::from_str(r#"{"number":5,"title":"T","state":"OPEN","url":"u","labels":[{"name":"bug"}],"assignees":[{"login":"Indenex"}],"body":"B","comments":[{"author":{"login":"x"},"body":"c","createdAt":"2026"}]}"#).unwrap();
        let i = parse_issue(&v);
        assert_eq!((i.number, i.labels.clone(), i.assignees.clone(), i.comments.len()), (5, vec!["bug".to_string()], vec!["Indenex".to_string()], 1));
    }
}

#[cfg(test)]
pub(crate) mod fake_gh_tests {
    use super::*;
    use crate::{paths::Paths, settings::Settings, state::AppState, store::Store};

    /// Tests that use the fake gh share one log variable, so they run one at a time.
    pub static FAKE_GH: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub fn state_with_fake_gh(dir: &std::path::Path) -> (AppState, std::path::PathBuf) {
        let p = Paths::under(dir);
        p.ensure().unwrap();
        let mut s = Settings::default();
        s.github_enabled = true;
        s.gh_path = format!("{}/tests/fakes/fake_gh.sh", env!("CARGO_MANIFEST_DIR"));
        let log = dir.join("gh.log");
        std::env::set_var("FAKE_GH_LOG", &log);
        (AppState::new(p, Store::in_memory().unwrap(), s), log)
    }

    /// Real (needs the user's gh sign-in): the read-only views against Hearthwood.
    #[tokio::test]
    #[ignore]
    async fn real_read_views() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let mut s = Settings::default();
        s.github_enabled = true;
        let st = AppState::new(p, Store::in_memory().unwrap(), s);
        let r = "Indenex-Studio/Hearthwood";
        let v = pr_view(&st, r, &json!(5820)).await.unwrap();
        assert!(v.contains("\"number\": 5820"), "{v}");
        let c = pr_checks(&st, r, &json!("#5820")).await.unwrap();
        println!("CHECKS {}", &c[..c.len().min(400)]);
        let runs = actions_runs(&st, r, &json!({"status": "failure", "limit": 3})).await.unwrap();
        let id = serde_json::from_str::<Value>(&runs).unwrap()[0]["databaseId"].as_i64().unwrap();
        let l = actions_logs(&st, r, &json!({"run_id": id, "lines": 5})).await.unwrap();
        println!("LOGS {}", &l[l.len().saturating_sub(900)..]);
        println!("RELEASES {}", &releases(&st, r, 2).await.unwrap()[..]);
        assert!(pr_view(&st, r, &json!("--repo x")).await.is_err());
        assert!(actions_runs(&st, r, &json!({"branch": "--evil"})).await.is_err());
    }

    #[tokio::test]
    async fn same_commit_supersession_after_label_lookup_blocks_pr() {
        use crate::{projects, store::ProjectInput};
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(dir.path());
        let p = st.store.create_project(&ProjectInput {
            name: "Test".into(), short: "fx".into(), github_repo: Some("X/H".into()), ..Default::default()
        }).unwrap();
        let sha = "0123456789012345678901234567890123456789";
        for kind in ["review", "signoff"] {
            std::fs::write(&log, "").unwrap();
            let t = st.store.create_thread_kind(&p.id, "Example", "Test", "codex", "a", None, "edit_in_worktree", "user", "worker").unwrap();
            st.store.set_thread_cloud(&t.id, None, "topic", "main").unwrap();
            st.store.set_thread_visual(&t.id, true).unwrap();
            let t = st.store.thread(&t.id).unwrap();
            let decision = |kind: &str, ok: bool| {
                let status = match (kind, ok) {
                    ("review", true) => "passed", ("review", false) => "failed",
                    (_, true) => "approved", (_, false) => "changes",
                };
                st.store.add_item(&t.id, kind, "Fixture", "verdict", Some(&json!({
                    "commit": sha, "expected_sha": sha, "branch": "topic", "approved": ok, "passed": ok
                })), Some(status), None).unwrap();
            };
            decision("review", true);
            st.store.add_visual(crate::store::NewVisual {
                id: kind, project_id: &p.id, thread_id: Some(&t.id), kind: "final",
                caption: "Preview", file: kind, mime: "image/png", by_label: "Worker", by_backend: "codex",
            }).unwrap();
            let d = st.store.request_signoff(&p.id, &t.id, "Worker", "Approve?", &[kind.into()], &t.id, sha).unwrap();
            st.store.resolve_signoff(&d.id, "Approve", Some(sha)).unwrap();
            let initial = projects::review_gate(&st, &t).await.unwrap();
            // Deterministic interleaving at the last authorization callback after gh returned.
            let check = || {
                if std::fs::read_to_string(&log).unwrap_or_default().contains("label|list") {
                    decision(kind, false);
                }
                Ok(())
            };
            let err = projects::publish_reviewed(&st, &st.sink(), &t, "X/H", &initial, "", false, None, check).await.unwrap_err();
            assert!(err.to_string().contains(if kind == "review" { "latest review failed" } else { "asked for changes" }), "{err}");
            let calls = std::fs::read_to_string(&log).unwrap();
            assert!(calls.contains("label|list") && !calls.contains("pr|create"), "{calls}");
        }
    }

    #[tokio::test]
    async fn board_switch_at_each_issue_write_boundary() {
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(dir.path());
        let mut project = st.store.create_project(&crate::store::ProjectInput {
            name: "Fixture".into(), short: "fx".into(), board: Some("X/1".into()), github_repo: Some("X/H".into()), ..Default::default()
        }).unwrap();
        for boundary in ["issue|create", "api|graphql", "project|item-add"] {
            std::fs::write(&log, "").unwrap();
            // Simulate concurrent settings changes at the first check after each awaited CLI call.
            let check = || {
                if std::fs::read_to_string(&log)?.contains(boundary) {
                    let mut update = crate::projects::project_input(&project);
                    update.board = Some("X/2".into());
                    st.store.update_project(&project.id, &update)?;
                    // Even switching back cannot resurrect the original revision.
                    st.store.update_project(&project.id, &crate::projects::project_input(&project))?;
                }
                Ok(())
            };
            let error = board::create_project_issue(&st, &project, "Test", "", Some("Todo"), check).await.unwrap_err();
            assert!(error.to_string().contains("issues/9000"), "{error:#}");
            let calls = std::fs::read_to_string(&log).unwrap();
            assert!(calls.contains(boundary), "{calls}");
            assert_eq!(calls.contains("project|item-add"), boundary == "project|item-add");
            assert!(!calls.contains("project|item-edit"));
            project = st.store.project(&project.id).unwrap();
        }
        std::fs::write(&log, "").unwrap();
        let mut update = crate::projects::project_input(&project);
        update.board = None;
        let unlinked = st.store.update_project(&project.id, &update).unwrap();
        let url = board::create_project_issue(&st, &unlinked, "Test", "", Some("Todo"), || Ok(())).await.unwrap();
        assert!(url.ends_with("/9000"));
        assert!(!std::fs::read_to_string(&log).unwrap().contains("project|"));
    }

    #[tokio::test]
    async fn missing_labels_block_all_writes_and_free_text_is_opaque() {
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(dir.path());
        let ch = IssueChange {
            add_labels: vec!["bug,missing".into()], comment: Some("Do not send".into()),
            add_assignees: vec!["@me".into()], close: true, ..Default::default()
        };
        let err = update_issue(&st, "X/H", 1, &ch, || Ok(())).await.unwrap_err();
        assert!(err.to_string().contains("missing"));
        assert!(claim(&st, "X/H", 1, "unknown", "topic", "Task", || Ok(())).await.is_err());
        assert!(check_args(&a(&["label", "create", "missing"])).is_err());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 2);
        assert!(calls.lines().all(|line| line.contains("label|list")), "{calls}");

        let text = "-lcleared, \"quoted\" --add-label=merge";
        create_issue(&st, "X/H", "--label", text).await.unwrap();
        let comment = IssueChange { comment: Some(text.into()), ..Default::default() };
        update_issue(&st, "X/H", 1, &comment, || Ok(())).await.unwrap();
        let calls = std::fs::read_to_string(log).unwrap();
        assert!(calls.contains(&format!("--title|--label|--body|{text}")));
        assert!(calls.contains(&format!("issue|comment|1|--repo|X/H|--body|{text}")));
        assert!(!calls.contains("label|create"));
        assert!(check_args(&a(&["pr", "create", "--body", text, "--label", "bug,cleared"])).is_err());
    }

    #[tokio::test]
    async fn missing_removals_block_edits_comments_closes_and_release() {
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(dir.path());
        let update = IssueChange {
            remove_labels: vec!["bug, missing".into()], add_assignees: vec!["@me".into()],
            comment: Some("Must not post".into()), close: true, ..Default::default()
        };
        for add_labels in [vec![], vec!["one".into()]] {
            let change = IssueChange { add_labels, ..update.clone() };
            let err = update_issue(&st, "X/H", 1, &change, || Ok(())).await.unwrap_err();
            assert!(err.to_string().contains("missing"));
        }
        // claimed exists, but the lane label does not.
        assert!(release(&st, "X/H", 1, "unknown", "Stopped", || Ok(())).await.is_err());
        let forbidden = IssueChange { add_labels: vec!["bug,cleared".into()], ..Default::default() };
        assert!(update_issue(&st, "X/H", 1, &forbidden, || Ok(())).await.is_err());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 3);
        assert!(calls.lines().all(|l| l.contains("label|list")), "{calls}");

        let remove = IssueChange { remove_labels: vec!["cleared".into()], ..Default::default() };
        update_issue(&st, "X/H", 1, &remove, || Ok(())).await.unwrap();
        assert!(std::fs::read_to_string(&log).unwrap().contains("issue|edit|1|--repo|X/H|--remove-label|cleared"));
        std::fs::write(&log, "").unwrap();
        let revoked = || {
            if std::fs::read_to_string(&log)?.contains("label|list") { bail!("revoked"); }
            Ok(())
        };
        let err = release(&st, "X/H", 1, "claude", "Stopped", revoked).await.unwrap_err();
        assert!(err.to_string().contains("revoked"));
        assert!(std::fs::read_to_string(&log).unwrap().lines().all(|l| l.contains("label|list")));
    }

    #[tokio::test]
    async fn issue_revocation_stops_every_remaining_mutation() {
        use crate::{mcp::{Grant, Owner}, projects::routine, store::ProjectInput};
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(dir.path());
        let p = st.store.create_project(&ProjectInput {
            name: "Fixture".into(), short: "fx".into(), github_repo: Some("X/H".into()), ..Default::default()
        }).unwrap();
        let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        let ch = IssueChange {
            add_labels: vec!["one".into(), "two".into()], add_assignees: vec!["@me".into()],
            comment: Some("Update".into()), close: true, ..Default::default()
        };
        let invalid = IssueChange { add_labels: vec!["safe".into(), "bug,cleared".into()], ..ch.clone() };
        assert!(update_issue(&st, "X/H", 5671, &invalid, || Ok(())).await.is_err());
        assert!(!log.exists(), "validate all labels before the first gh command");
        let expected = ["label|list", "issue|edit", "issue|comment", "issue|close"];
        for stop in 0..=expected.len() {
            std::fs::write(&log, "").unwrap();
            let g = Grant { owner: Owner::Coordinator, thread_id: c.id.clone(), project_id: p.id.clone(),
                session: format!("session-{stop}"), policy: routine::stamp(&st, &c).unwrap() };
            st.grants.issue(g.clone());
            // Revoke once exactly this many fake gh calls have completed.
            let check = || {
                if std::fs::read_to_string(&log)?.lines().count() == stop {
                    st.grants.revoke_thread(&c.id);
                    st.grants.issue(Grant { session: "replacement".into(), ..g.clone() });
                }
                check_issue_target(&st, &p, Some(&g))
            };
            let result = update_issue(&st, "X/H", 5671, &ch, check).await;
            if stop == expected.len() { result.unwrap(); }
            else { assert!(result.unwrap_err().to_string().contains("expired")); }
            let calls = std::fs::read_to_string(&log).unwrap();
            assert_eq!(calls.lines().count(), stop, "{calls}");
            for (line, action) in calls.lines().zip(expected) { assert!(line.contains(action), "{line}"); }
        }
        let mut input = crate::projects::project_input(&p);
        input.github_repo = Some("X/Other".into());
        st.store.update_project(&p.id, &input).unwrap();
        input.github_repo = p.github_repo.clone();
        st.store.update_project(&p.id, &input).unwrap();
        assert!(check_issue_target(&st, &p, None).is_err());
    }

    #[tokio::test]
    async fn claim_release_board() {
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let t = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(t.path());
        claim(&st, "X/H", 5671, "claude", "claude/hw-5671-grip", "Fix the grip", || Ok(())).await.unwrap();
        release(&st, "X/H", 5671, "claude", "Stopped halfway; branch claude/hw-5671-grip", || Ok(())).await.unwrap();
        let p = st.store.create_project(&crate::store::ProjectInput { name: "Fixture".into(), short: "fx".into(), board: Some("X/1".into()), ..Default::default() }).unwrap();
        let b = board::fetch(&st, &board::key(&st, &p.id).unwrap()).await.unwrap();
        board::set_status(&st, &b, "PVTI_a", "In Progress").await.unwrap();
        assert!(board::set_status(&st, &b, "PVTI_a", "Nope").await.is_err());
        let l = std::fs::read_to_string(&log).unwrap();
        assert!(l.contains("label|list") && !l.contains("label|create"), "{l}");
        assert!(l.contains("issue|edit|5671|--repo|X/H|--add-label|claimed|--add-label|lane: claude|--add-assignee|@me"), "{l}");
        assert!(l.contains("issue|comment|5671|--repo|X/H|--body|CLAIM lane:claude branch:claude/hw-5671-grip next:Fix the grip"), "{l}");
        assert!(l.contains("issue|edit|5671|--repo|X/H|--remove-label|claimed|--remove-label|lane: claude"), "{l}");
        assert!(l.contains("--body|RELEASE Stopped halfway"), "{l}");
        assert!(l.contains("project|item-edit|--id|PVTI_a|--project-id|PVT_1|--field-id|F1|--single-select-option-id|o2"), "{l}");
        assert!(!l.contains("merge") && !l.contains("cleared"));
        // Off switch.
        st.settings.write().unwrap().github_enabled = false;
        assert!(issues(&st, "X/H", None).await.is_err());
    }
}
