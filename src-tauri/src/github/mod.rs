//! GitHub through the user's signed-in `gh` (argument lists, no shell). Off unless Settings → GitHub
//! features is on. Council never merges a PR: there is no code path for it, and `check_args` checks every
//! command built here. The `cleared` label, which lets a repository merge by itself, is added only by
//! `clearance`, for a commit whose review passed.

pub mod board;
pub(crate) mod clearance;
pub(crate) mod publication;
pub(crate) mod reservation;
pub(crate) mod robot;

pub mod review;

use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// Labels no one can ask Council for. `cleared` comes only from `clearance::add`.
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
        bail!("GitHub features are off. Turn them on in Settings → GitHub and backup.");
    }
    Ok(())
}

/// One plain label that may be asked for. `gh` reads label arguments as CSV, so a quote, comma or
/// line break could hide a second or a forbidden one.
pub(crate) fn check_label(label: &str) -> Result<()> {
    if label.contains(['"', ',']) || label.chars().any(char::is_control) {
        bail!("A label can't contain quotes, commas or line breaks");
    }
    if FORBIDDEN.contains(&label.trim().to_lowercase().as_str()) {
        bail!("Council never adds the `{}` label on request: it adds `cleared` itself when a review passes", label.trim());
    }
    Ok(())
}

/// Refuse any `gh` command that would merge, or add the `cleared` label outside `clearance::add`.
fn check_args(args: &[String]) -> Result<()> {
    let joined = args.join(" ").to_lowercase();
    if args.first().map(String::as_str) == Some("pr") && args.get(1).map(String::as_str) == Some("merge") {
        bail!("Council never merges pull requests");
    }
    if args.len() > 2 && args[0] == "label" && args[1] == "create" {
        check_label(&args[2])?;
    }
    // `gh` reads a label argument as CSV, and also takes `--flag=value`.
    let flags = ["--add-label", "--label"];
    let labels = args.windows(2).filter(|w| flags.contains(&w[0].as_str())).map(|w| w[1].as_str())
        .chain(args.iter().filter_map(|x| x.split_once('=')).filter(|(k, _)| flags.contains(k) || (args[0] == "api" && k.starts_with("labels"))).map(|(_, v)| v));
    if !clearance::is_add(args) {
        for l in labels {
            check_label(l)?;
        }
    }
    if args.first().is_some_and(|x| x == "api") && args.iter().map(|p| p.trim_matches('/')).any(|p| p.starts_with("repos/") && p.contains("/pulls/") && p.ends_with("/merge")) {
        bail!("Council never merges pull requests");
    }
    if joined.contains("mergepullrequest") || joined.contains("enablepullrequestautomerge") {
        bail!("Council never merges pull requests");
    }
    Ok(())
}

fn gh_command(st: &AppState, args: &[String]) -> Result<tokio::process::Command> {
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
    Ok(c)
}

/// The error of a `gh` call that ran out of time.
pub(crate) const TOO_LONG: &str = "gh took too long";

pub async fn gh(st: &AppState, args: &[String]) -> Result<String> {
    gh_within(st, args, Duration::from_secs(90)).await
}

pub(crate) async fn gh_within(st: &AppState, args: &[String], limit: Duration) -> Result<String> {
    let mut c = gh_command(st, args)?;
    // Its own group, so that a `git` it started ends with it when the time is up.
    c.process_group(0).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // As in `backends::spawn_checked`: a `gh` that is being replaced can't be started for a moment.
    let mut tries = 0;
    let child = loop {
        match c.spawn() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 20 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            started => break started?,
        }
    };
    let group = child.id();
    let out = match tokio::time::timeout(limit, child.wait_with_output()).await {
        Ok(out) => out?,
        Err(e) => {
            if let Some(id) = group {
                // SAFETY: a plain signal to the process group created above.
                unsafe { libc::killpg(id as i32, libc::SIGKILL) };
            }
            return Err(e).context(TOO_LONG);
        }
    };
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

/// Fails for a pull request, which GitHub numbers and changes as an issue, and when GitHub doesn't say which it is.
pub(crate) async fn only_issue(st: &AppState, repo: &str, number: i64) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["api", &format!("repos/{repo}/issues/{number}")])).await?)
        .with_context(|| format!("Couldn't read whether #{number} is an issue"))?;
    if v["number"] != number {
        bail!("Couldn't read whether #{number} is an issue");
    }
    if !v["pull_request"].is_null() {
        bail!("#{number} is a pull request, which only the coordinator changes. Ask it with message_coordinator");
    }
    Ok(())
}

/// The newest open issues, newest first, with a label if one is given. Without their text.
pub(crate) async fn newest_issues(st: &AppState, repo: &str, label: &str, limit: usize) -> Result<Vec<Issue>> {
    enabled(st)?;
    check_repo(repo)?;
    let mut args = a(&["issue", "list", "--repo", repo, "--state", "open", "--limit", &limit.to_string(), "--json", "number,title,state,url,labels"]);
    if !label.is_empty() {
        args.extend(["--label".into(), label.into()]);
    }
    let v: Value = serde_json::from_str(&gh(st, &args).await?)?;
    Ok(v.as_array().context("Unexpected list of issues")?.iter().map(parse_issue).collect())
}

/// The highest issue number so far, open or closed. 0 in a repository without issues.
pub(crate) async fn newest_issue(st: &AppState, repo: &str) -> Result<i64> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["issue", "list", "--repo", repo, "--state", "all", "--limit", "1", "--json", "number"])).await?)?;
    Ok(v.as_array().context("Unexpected list of issues")?.iter().filter_map(|i| i["number"].as_i64()).max().unwrap_or(0))
}

/// Make sure these labels exist in the repo (creating missing ones), so `--add-label` can't fail.
async fn ensure_labels(st: &AppState, repo: &str, labels: &[String], publication: Option<(&publication::Destination, &str, &str)>, check: &(dyn Fn() -> Result<()> + Sync)) -> Result<()> {
    let have: Value = serde_json::from_str(&gh(st, &a(&["label", "list", "--repo", repo, "--limit", "500", "--json", "name"])).await?)?;
    let have = names(&have, "name");
    for l in labels {
        if !have.iter().any(|h| h.eq_ignore_ascii_case(l)) {
            if let Some((destination, branch, commit)) = publication {
                if branch_head(st, repo, branch).await?.as_deref() != Some(commit) {
                    bail!("Remote branch changed during label lookup");
                }
                destination.recheck(st).await?;
            }
            check()?;
            gh(st, &a(&["label", "create", l, "--repo", repo, "--color", "5319e7", "--description", "Used by Council"])).await?;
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
            p.push(format!("add labels {}", self.add_labels.join(", ")));
        }
        if !self.remove_labels.is_empty() {
            p.push(format!("remove labels {}", self.remove_labels.join(", ")));
        }
        if !self.add_assignees.is_empty() {
            p.push(format!("assign {}", self.add_assignees.join(", ")));
        }
        if !self.remove_assignees.is_empty() {
            p.push(format!("unassign {}", self.remove_assignees.join(", ")));
        }
        if let Some(c) = &self.comment {
            p.push(format!("comment: “{}”", c.chars().take(300).collect::<String>()));
        }
        if self.close {
            p.push("close it".into());
        }
        format!("On issue #{number}: {}", p.join("; "))
    }
}

/// Labels, assignees, a comment, closing. All through `gh issue edit/comment/close`.
pub async fn update_issue(st: &AppState, repo: &str, number: i64, ch: &IssueChange) -> Result<()> {
    update_issue_checked(st, repo, number, ch, &|| Ok(())).await
}

// Each gh process is a separate write. An earlier successful edit does not
// authorize a later comment if the project or its reservation has changed.
pub(crate) async fn update_issue_checked(st: &AppState, repo: &str, number: i64, ch: &IssueChange, check: &(dyn Fn() -> Result<()> + Sync)) -> Result<()> {
    check()?;
    enabled(st)?;
    check_repo(repo)?;
    let n = number.to_string();
    // Before the first write: a refused label must not have been created in the repository.
    ch.add_labels.iter().try_for_each(|l| check_label(l))?;
    if !ch.add_labels.is_empty() {
        ensure_labels(st, repo, &ch.add_labels, None, check).await?;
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

/// The issue whose text holds a mark that Council put there, among the newest ones. For a creation whose answer got lost.
pub(crate) async fn find_marked(st: &AppState, repo: &str, mark: &str) -> Result<Option<i64>> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["issue", "list", "--repo", repo, "--state", "all", "--limit", "100", "--json", "number,body"])).await?)?;
    Ok(v.as_array().context("Unexpected list of issues")?.iter().find(|i| i["body"].as_str().is_some_and(|b| b.contains(mark))).and_then(|i| i["number"].as_i64()))
}

/// Put an issue into another one, as its sub-issue. It leaves the one it was in. `again`: an earlier try may have worked.
pub(crate) async fn add_sub_issue(st: &AppState, repo: &str, parent: i64, child: i64, again: bool) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    if again && gh(st, &a(&["api", &format!("repos/{repo}/issues/{child}/parent"), "--jq", ".number"])).await.is_ok_and(|n| n.trim() == parent.to_string()) {
        return Ok(());
    }
    let id = issue_id(st, repo, child).await?;
    gh(st, &a(&["api", &format!("repos/{repo}/issues/{parent}/sub_issues"), "--method", "POST", "-F", &format!("sub_issue_id={id}"), "-F", "replace_parent=true"])).await?;
    Ok(())
}

pub(crate) async fn remove_sub_issue(st: &AppState, repo: &str, parent: i64, child: i64) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    let id = issue_id(st, repo, child).await?;
    gh(st, &a(&["api", &format!("repos/{repo}/issues/{parent}/sub_issue"), "--method", "DELETE", "-F", &format!("sub_issue_id={id}")])).await?;
    Ok(())
}

/// GitHub's own ID of an issue, which isn't its number.
async fn issue_id(st: &AppState, repo: &str, number: i64) -> Result<i64> {
    let out = gh(st, &a(&["api", &format!("repos/{repo}/issues/{number}"), "--jq", ".id"])).await?;
    out.trim().parse().with_context(|| format!("GitHub gave no ID for #{number}"))
}

pub(crate) async fn reopen_issue(st: &AppState, repo: &str, number: i64) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    gh(st, &a(&["issue", "reopen", &number.to_string(), "--repo", repo])).await?;
    Ok(())
}

/// Whether an issue was last closed by a merge or a commit that names it, and not by somebody who meant to.
pub(crate) async fn closed_by_code(st: &AppState, repo: &str, number: i64) -> Result<bool> {
    enabled(st)?;
    check_repo(repo)?;
    let (owner, name) = repo.split_once('/').context("Repository must look like owner/name")?;
    let query = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { issue(number: $number) { timelineItems(itemTypes: [CLOSED_EVENT], last: 1) { nodes { ... on ClosedEvent { closer { __typename } } } } } } }";
    let v: Value = serde_json::from_str(&gh(st, &a(&["api", "graphql", "-f", &format!("query={query}"), "-f", &format!("owner={owner}"), "-f", &format!("name={name}"), "-F", &format!("number={number}")])).await?)?;
    let nodes = &v["data"]["repository"]["issue"]["timelineItems"]["nodes"];
    Ok(matches!(nodes[0]["closer"]["__typename"].as_str(), Some("PullRequest" | "Commit")))
}

/// One pull request of a list, with what tells whose it is.
#[derive(Debug, Clone)]
pub(crate) struct Pull {
    pub number: i64,
    pub title: String,
    pub url: String,
    /// OPEN | DRAFT | MERGED | CLOSED
    pub state: String,
    pub branch: String,
    pub body: String,
    pub merged_at: String,
    /// Made by an app such as Dependabot, or from a copy of the repository.
    pub foreign: bool,
}

/// The newest pull requests in `state` (open or merged).
pub(crate) async fn pulls(st: &AppState, repo: &str, state: &str, limit: usize) -> Result<Vec<Pull>> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "list", "--repo", repo, "--state", state, "--limit", &limit.to_string(), "--json", "number,title,url,state,isDraft,headRefName,body,mergedAt,author,isCrossRepository"])).await?)?;
    let text = |p: &Value, k: &str| p[k].as_str().unwrap_or("").to_string();
    Ok(v.as_array().context("Unexpected list of pull requests")?.iter().filter_map(|p| Some(Pull {
        number: p["number"].as_i64()?, title: text(p, "title"), url: text(p, "url"), branch: text(p, "headRefName"), body: text(p, "body"), merged_at: text(p, "mergedAt"),
        state: if p["state"] == "OPEN" && p["isDraft"] == true { "DRAFT".into() } else { text(p, "state") },
        foreign: p["author"]["is_bot"] == true || p["isCrossRepository"] == true,
    })).collect())
}

/// The claim protocol: labels `claimed` + `lane: <backend>`, assignee @me, and a CLAIM comment.
/// `instead_of`: the lane of an earlier claim that this one takes the place of.
#[allow(clippy::too_many_arguments)]
pub async fn claim(st: &AppState, repo: &str, number: i64, backend: &str, branch: &str, next: &str, instead_of: Option<&str>, check: impl Fn() -> Result<()> + Sync) -> Result<()> {
    let ch = IssueChange {
        add_labels: vec!["claimed".into(), lane_label(backend)],
        remove_labels: instead_of.map(lane_label).into_iter().collect(),
        add_assignees: vec!["@me".into()],
        comment: Some(format!("CLAIM lane:{backend} branch:{branch} next:{}", one_line(next))),
        ..Default::default()
    };
    update_issue_checked(st, repo, number, &ch, &check).await
}

pub async fn release(st: &AppState, repo: &str, number: i64, backend: &str, where_: &str, check: impl Fn() -> Result<()> + Sync) -> Result<()> {
    let ch = IssueChange { remove_labels: vec!["claimed".into(), lane_label(backend)], comment: Some(format!("RELEASE {}", one_line(where_))), ..Default::default() };
    update_issue_checked(st, repo, number, &ch, &check).await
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

/// GitHub accepts a mutable branch, with no expected-SHA precondition on PR creation.
/// Opens it as a draft; `publish_reviewed` marks it ready once the reviewed commit is verified on it.
/// Every write goes to the canonical name of the approved destination, whose identity is
/// rechecked just before. Create is sent once: an unclear result is never retried.
pub(crate) async fn open_pr_for_pushed(st: &AppState, destination: &publication::Destination, branch: &str, base: &str, title: &str, body: &str, backend: &str, reviewed: &str, check: impl Fn() -> Result<()> + Sync) -> Result<String> {
    let lane = lane_label(backend);
    let repo = destination.canonical();
    let target = publication::DraftTarget::preflight(st, destination, branch, base).await?;
    if branch_head(st, repo, branch).await?.as_deref() != Some(reviewed) {
        bail!("Remote branch changed before label setup");
    }
    check()?;
    ensure_labels(st, repo, std::slice::from_ref(&lane), Some((destination, branch, reviewed)), &check).await?;
    if branch_head(st, repo, branch).await?.as_deref() != Some(reviewed) {
        bail!("The remote branch no longer matches the reviewed commit");
    }
    destination.recheck(st).await?;
    check()?;
    let out = gh(st, &a(&["pr", "create", "--draft", "--repo", repo, "--head", branch, "--base", base, "--title", title, "--body", body, "--label", &lane])).await?;
    target.readback(st, reviewed, &out).await
        .with_context(|| format!("Draft verification failed. Inspect {repo} on GitHub before retrying"))
}

pub(crate) fn check_pr_url(repo: &str, url: &str) -> Result<()> {
    check_repo(repo)?;
    let prefix = format!("https://github.com/{repo}/pull/");
    if !url.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(&prefix))
        || !url[prefix.len()..].bytes().all(|c| c.is_ascii_digit())
        || !url[prefix.len()..].parse::<u64>().is_ok_and(|n| n > 0) {
        bail!("Unexpected GitHub pull request URL");
    }
    Ok(())
}

pub(crate) async fn verify_pr(st: &AppState, repo: &str, branch: &str, base: &str, url: &str, reviewed: &str) -> Result<()> {
    enabled(st)?;
    check_pr_url(repo, url)?;
    let fields = "url,state,isDraft,isCrossRepository,headRefName,baseRefName,headRefOid";
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", url, "--json", fields])).await?)?;
    if v["url"] != url || v["state"] != "OPEN" || v["isCrossRepository"] != false
        || v["headRefName"] != branch || v["baseRefName"] != base || v["headRefOid"] != reviewed {
        bail!("PR {url} does not match the expected publication target or reviewed commit. Inspect it manually.");
    }
    Ok(())
}

/// Mark a verified pull request ready for review (a no-op when it already is). Never merges.
pub(crate) async fn mark_ready(st: &AppState, repo: &str, url: &str) -> Result<()> {
    enabled(st)?;
    check_pr_url(repo, url)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", url, "--json", "isDraft"])).await?)?;
    if v["isDraft"] == true {
        gh(st, &a(&["pr", "ready", url])).await?;
    }
    Ok(())
}

/// The latest commit of a branch on GitHub, if it exists.
pub async fn branch_head(st: &AppState, repo: &str, branch: &str) -> Result<Option<String>> {
    review::branch_head(st, repo, branch).await
}

/// How large GitHub says the repository is, in bytes.
pub async fn repo_size(st: &AppState, repo: &str) -> Result<u64> {
    let v: Value = serde_json::from_str(&gh(st, &a(&["api", &format!("repos/{repo}"), "--method", "GET"])).await?)?;
    Ok(v["size"].as_u64().context("GitHub gave no repository size")? * 1000)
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
        assert!(check_args(&a(&["api", "repos/X/H/pulls/5/merge", "--method", "PUT"])).is_err());
        assert!(check_args(&a(&["api", "--method", "PUT", "/repos/X/H/pulls/5/merge"])).is_err());
        assert!(check_args(&a(&["api", "repos/X/H/pulls/5/update-branch", "--method", "PUT"])).is_ok());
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
        assert_eq!(d, "On issue #7: add labels bug; comment: “hi”");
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
    async fn claim_release_board() {
        let _one = FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let t = tempfile::tempdir().unwrap();
        let (st, log) = state_with_fake_gh(t.path());
        claim(&st, "X/H", 5671, "claude", "claude/hw-5671-grip", "Fix the grip", None, || Ok(())).await.unwrap();
        release(&st, "X/H", 5671, "claude", "Stopped halfway; branch claude/hw-5671-grip", || Ok(())).await.unwrap();
        let b = board::fetch(&st, "p1", "X/1").await.unwrap();
        board::set_status(&st, &b, "PVTI_a", "In Progress").await.unwrap();
        assert!(board::set_status(&st, &b, "PVTI_a", "Nope").await.is_err());
        let l = std::fs::read_to_string(&log).unwrap();
        assert!(l.contains("label|create|claimed|--repo|X/H"), "{l}");
        assert!(l.contains("label|create|lane: claude"), "{l}");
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
