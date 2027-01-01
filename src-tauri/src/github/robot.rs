//! What Council reads and does for the workflow in a repository that merges `cleared` pull requests
//! by itself (its merge robot). Council starts a pass of that workflow, or has GitHub merge the main
//! branch into a pull request. Neither merges a pull request: the robot decides that by its own rules.
use super::{a, check_pr_url, check_repo, clearance, enabled, gh, names};
use crate::state::AppState;
use anyhow::{ensure, Context, Result};
use serde_json::Value;

/// The file names a merge robot goes by. Its display name can be anything.
const FILES: [&str; 4] = ["auto-merge.yml", "auto-merge.yaml", "automerge.yml", "automerge.yaml"];
/// Labels that keep a pull request from merging.
const HOLDS: [&str; 4] = ["hold", "do-not-merge", "wipe", "world-wipe"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Checks {
    Running,
    /// Names of the failed checks, and when the last check ended.
    Red(Vec<String>, i64),
    /// None when nothing ran.
    Green(Option<i64>),
}

#[derive(Debug, Clone)]
pub(crate) struct Pr {
    pub number: i64,
    pub url: String,
    pub title: String,
    pub head: String,
    pub conflict: bool,
    pub checks: Checks,
}

/// GitHub's timestamps, always `2026-12-26T23:08:19Z`, in milliseconds.
pub(crate) fn time(text: &str) -> Option<i64> {
    let n = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    if text.len() != 20 || !text.ends_with('Z') {
        return None;
    }
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    // Days since 1970, counting years from March so that a leap day comes last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1 - 719_468;
    Some((days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?) * 1000)
}

/// The newest result of each check counts. One that was cancelled or skipped says nothing: a newer
/// run replaced it, or the change didn't need it. Only when nothing passed do the cancelled ones count
/// as failed: GitHub cancels checks that no runner took within a day.
fn checks(rollup: &Value) -> Checks {
    let mut newest: std::collections::BTreeMap<(String, String), (i64, Option<bool>)> = Default::default();
    let mut ended = None;
    let mut cancelled = vec![];
    for c in rollup.as_array().into_iter().flatten() {
        let text = |k: &str| c[k].as_str().unwrap_or_default();
        // A commit status, which services outside GitHub Actions set, has other fields.
        let status = c["context"].is_string();
        let name = if status { text("context") } else { text("name") };
        let (started, passed) = if status {
            (time(text("startedAt")), match text("state") { "SUCCESS" => Some(true), "PENDING" | "EXPECTED" => None, _ => Some(false) })
        } else if text("status") != "COMPLETED" {
            (time(text("startedAt")), None)
        } else {
            match text("conclusion") {
                "SKIPPED" => continue,
                "CANCELLED" => {
                    ended = ended.max(time(text("completedAt")));
                    cancelled.push(name.to_owned());
                    continue;
                }
                "SUCCESS" | "NEUTRAL" => (time(text("startedAt")), Some(true)),
                _ => (time(text("startedAt")), Some(false)),
            }
        };
        // Some repositories mark a check that holds nothing back in its name.
        if name.ends_with("(advisory)") {
            continue;
        }
        ended = ended.max(if status { started } else { time(text("completedAt")) });
        // One that hasn't started yet is the newest.
        let at = if passed.is_none() { i64::MAX } else { started.unwrap_or(0) };
        let entry = newest.entry((text("workflowName").to_owned(), name.to_owned())).or_insert((at, passed));
        if at >= entry.0 {
            *entry = (at, passed);
        }
    }
    if newest.values().any(|(_, passed)| passed.is_none()) {
        return Checks::Running;
    }
    let passed = !newest.is_empty();
    let red: Vec<String> = newest.into_iter().filter(|(_, (_, passed))| *passed == Some(false)).map(|((_, name), _)| name).collect();
    if red.is_empty() && !cancelled.is_empty() && !passed {
        cancelled.sort();
        cancelled.dedup();
        return Checks::Red(cancelled, ended.unwrap_or(0));
    }
    if red.is_empty() { Checks::Green(ended) } else { Checks::Red(red, ended.unwrap_or(0)) }
}

/// A label that keeps a pull request from merging.
pub(crate) fn holds(label: &str) -> bool {
    HOLDS.iter().any(|h| label.trim().eq_ignore_ascii_case(h))
}

fn held(title: &str, labels: &[String]) -> bool {
    labels.iter().any(|l| holds(l))
        || title.to_lowercase().contains("do not merge")
        || title.split(|c: char| !c.is_ascii_alphabetic()).any(|w| w == "HOLD")
}

/// Open, cleared, ready and not held, into `base`.
fn waiting(v: &Value, base: &str) -> bool {
    v["state"] == "OPEN" && v["isDraft"] == false && v["baseRefName"] == base && clearance::labelled(v)
        && !held(v["title"].as_str().unwrap_or_default(), &names(&v["labels"], "name"))
}

const FIELDS: &str = "number,url,title,state,isDraft,baseRefName,headRefOid,labels";

/// The pull requests that wait for the robot, as (URL, head).
pub(crate) async fn cleared(st: &AppState, repo: &str, base: &str) -> Result<Vec<(i64, String, String)>> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "list", "--repo", repo, "--state", "open", "--search", &format!("label:{}", clearance::LABEL), "--limit", "100", "--json", FIELDS])).await?)?;
    v.as_array().context("Unexpected pull requests")?.iter().filter(|pr| waiting(pr, base)).map(|pr| {
        let url = pr["url"].as_str().context("Missing pull request address")?;
        check_pr_url(repo, url)?;
        Ok((pr["number"].as_i64().context("Missing pull request number")?, url.to_owned(), pr["headRefOid"].as_str().context("Missing pull request head")?.to_owned()))
    }).collect()
}

/// One of them with its checks. None when it no longer waits for the robot.
pub(crate) async fn read(st: &AppState, repo: &str, base: &str, url: &str) -> Result<Option<Pr>> {
    enabled(st)?;
    check_pr_url(repo, url)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", url, "--json", &format!("{FIELDS},mergeable,statusCheckRollup")])).await?)?;
    ensure!(v["url"] == url, "Unexpected pull request");
    if !waiting(&v, base) {
        return Ok(None);
    }
    Ok(Some(Pr {
        number: v["number"].as_i64().context("Missing pull request number")?,
        url: url.to_owned(),
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        head: v["headRefOid"].as_str().context("Missing pull request head")?.to_owned(),
        conflict: v["mergeable"] == "CONFLICTING",
        checks: checks(&v["statusCheckRollup"]),
    }))
}

pub(crate) async fn default_branch(st: &AppState, repo: &str) -> Result<String> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["api", &format!("repos/{repo}"), "--method", "GET"])).await?)?;
    Ok(v["default_branch"].as_str().context("Missing default branch")?.to_owned())
}

/// The ID of the repository's active merge workflow.
pub(crate) async fn find(st: &AppState, repo: &str) -> Result<Option<i64>> {
    Ok(workflow(st, repo).await?.map(|(id, _)| id))
}

/// The ID and the file of the repository's active merge workflow.
async fn workflow(st: &AppState, repo: &str) -> Result<Option<(i64, String)>> {
    enabled(st)?;
    check_repo(repo)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["api", &format!("repos/{repo}/actions/workflows?per_page=100"), "--method", "GET"])).await?)?;
    Ok(v["workflows"].as_array().context("Unexpected workflows")?.iter()
        .find(|w| w["state"] == "active" && w["path"].as_str().and_then(|p| p.rsplit('/').next()).is_some_and(|f| FILES.contains(&f)))
        .and_then(|w| Some((w["id"].as_i64()?, w["path"].as_str()?.to_owned()))))
}

/// How many minutes a commit has to be on GitHub before `cleared` may go on it. A robot that refuses
/// a label put on sooner sets `CLEAR_WINDOW` in its workflow, or in a script that the workflow runs.
/// None when there is no robot or no such rule. Read afresh each time, so a changed rule counts at once.
pub(crate) async fn clear_window(st: &AppState, repo: &str) -> Result<Option<i64>> {
    let Some((_, path)) = workflow(st, repo).await? else { return Ok(None) };
    let Some(text) = file(st, repo, &path).await? else { return Ok(None) };
    // The workflow's own number overrides the script's, also a 0 that turns the rule off.
    if let Some(minutes) = window(&text) {
        return Ok((minutes > 0).then_some(minutes));
    }
    for script in scripts(&text) {
        if let Some(minutes) = file(st, repo, &script).await?.as_deref().and_then(window) {
            return Ok((minutes > 0).then_some(minutes));
        }
    }
    Ok(None)
}

/// A file on the default branch, which is where the robot runs from. None when it isn't there.
async fn file(st: &AppState, repo: &str, path: &str) -> Result<Option<String>> {
    match gh(st, &a(&["api", &format!("repos/{repo}/contents/{path}"), "--method", "GET", "-H", "Accept: application/vnd.github.raw+json"])).await {
        Ok(text) => Ok(Some(text)),
        Err(e) if format!("{e:#}").contains("HTTP 404") => Ok(None),
        Err(e) => Err(e),
    }
}

fn code(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|l| !l.trim_start().starts_with('#')).map(|l| l.split(" #").next().unwrap_or(l))
}

/// The scripts of the repository that a workflow names outside its comments, at most five.
fn scripts(workflow: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for word in code(workflow).flat_map(|l| l.split(|c: char| !(c.is_ascii_alphanumeric() || "-_./".contains(c)))) {
        let path = word.strip_prefix("./").unwrap_or(word);
        if [".sh", ".py", ".js", ".mjs", ".ts"].iter().any(|e| path.ends_with(e)) && !path.starts_with('/') && !path.contains("..") && !found.iter().any(|f| f == path) {
            found.push(path.to_owned());
        }
    }
    found.truncate(5);
    found
}

/// The first number that `CLEAR_WINDOW` is set to, as in `CLEAR_WINDOW=${CLEAR_WINDOW:-10}`. More than
/// a day can't be meant in minutes.
fn window(text: &str) -> Option<i64> {
    const NAME: &str = "CLEAR_WINDOW";
    code(text).find_map(|line| {
        let at = line.find(NAME)?;
        let rest = line[at + NAME.len()..].trim_start();
        if line[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') || !rest.starts_with(['=', ':']) {
            return None;
        }
        let digits: String = rest.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
        digits.parse().ok().filter(|m| (0..=24 * 60).contains(m))
    })
}

/// When `sha` last became the head of the branch, by GitHub's own log of pushes. A commit's own date
/// says nothing about that. None when the log doesn't show it, as in the first moments after a push.
pub(crate) async fn pushed_at(st: &AppState, repo: &str, branch: &str, sha: &str) -> Result<Option<i64>> {
    enabled(st)?;
    check_repo(repo)?;
    let args = a(&["api", &format!("repos/{repo}/activity"), "--method", "GET", "-f", &format!("ref=refs/heads/{branch}"), "-F", "per_page=100", "-f", "direction=desc"]);
    let v: Value = serde_json::from_str(&gh(st, &args).await?)?;
    v.as_array().context("Unexpected log of pushes")?.iter().find(|p| p["after"] == sha)
        .map(|p| p["timestamp"].as_str().and_then(time).context("Missing push time")).transpose()
}

pub(crate) struct Run {
    pub id: i64,
    pub at: i64,
    pub ended: bool,
    pub failed: bool,
    pub url: String,
}

/// The robot's latest full passes, newest first. Runs that another workflow set off are left out:
/// they look at one pull request, or are skipped.
pub(crate) async fn passes(st: &AppState, repo: &str, robot: i64) -> Result<Vec<Run>> {
    enabled(st)?;
    check_repo(repo)?;
    let mut runs = vec![];
    for event in ["schedule", "workflow_dispatch"] {
        let path = format!("repos/{repo}/actions/workflows/{robot}/runs?event={event}&per_page=10");
        let v: Value = serde_json::from_str(&gh(st, &a(&["api", &path, "--method", "GET"])).await?)?;
        for r in v["workflow_runs"].as_array().context("Unexpected workflow runs")? {
            runs.push(Run {
                id: r["id"].as_i64().context("Missing run ID")?,
                at: r["created_at"].as_str().and_then(time).context("Missing run time")?,
                ended: r["status"] == "completed",
                failed: ["failure", "timed_out", "startup_failure"].iter().any(|c| r["conclusion"] == *c),
                url: r["html_url"].as_str().unwrap_or_default().to_owned(),
            });
        }
    }
    runs.sort_by_key(|r| std::cmp::Reverse(r.at));
    Ok(runs)
}

/// Start one pass of the robot, as its own timer would.
pub(crate) async fn start(st: &AppState, repo: &str, robot: i64, base: &str) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    gh(st, &a(&["api", &format!("repos/{repo}/actions/workflows/{robot}/dispatches"), "--method", "POST", "-f", &format!("ref={base}")])).await?;
    Ok(())
}

/// Have GitHub merge the base branch into the pull request, which starts its checks afresh. GitHub
/// refuses when the head has moved from `head`.
pub(crate) async fn update(st: &AppState, repo: &str, pr: &Pr) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    gh(st, &a(&["api", &format!("repos/{repo}/pulls/{}/update-branch", pr.number), "--method", "PUT", "-f", &format!("expected_head_sha={}", pr.head)])).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_times() {
        assert_eq!(time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(time("2026-12-18T20:33:20Z"), Some(1_797_626_000_000));
        assert_eq!(time("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
        for bad in ["", "0001-01-01T00:00:00", "2026-12-18 20:33"] {
            assert_eq!(time(bad), None);
        }
    }

    #[test]
    fn the_newest_result_of_each_check_counts() {
        let run = |name: &str, hour: u32, status: &str, conclusion: &str| json!({"__typename": "CheckRun", "workflowName": "Build", "name": name, "status": status,
            "conclusion": conclusion, "startedAt": format!("2026-12-26T{hour:02}:00:00Z"), "completedAt": format!("2026-12-26T{hour:02}:30:00Z")});
        let at = |hour: u32| time(&format!("2026-12-26T{hour:02}:30:00Z")).unwrap();
        assert_eq!(checks(&json!([])), Checks::Green(None));
        // Listed in any order; a skipped or cancelled run never hides one that ran.
        let list = json!([run("a", 5, "COMPLETED", "SUCCESS"), run("a", 3, "COMPLETED", "FAILURE"), run("a", 6, "COMPLETED", "SKIPPED"), run("b", 7, "COMPLETED", "CANCELLED")]);
        assert_eq!(checks(&list), Checks::Green(Some(at(7))));
        assert_eq!(checks(&json!([run("b", 7, "COMPLETED", "CANCELLED"), run("a", 6, "COMPLETED", "SKIPPED")])), Checks::Red(vec!["b".into()], at(7)));
        let list = json!([run("a", 5, "COMPLETED", "FAILURE"), run("a", 3, "COMPLETED", "SUCCESS"), run("c (advisory)", 9, "COMPLETED", "FAILURE")]);
        assert_eq!(checks(&list), Checks::Red(vec!["a".into()], at(5)));
        assert_eq!(checks(&json!([run("a", 5, "COMPLETED", "FAILURE"), run("a", 6, "QUEUED", "")])), Checks::Running);
        // Results reported from outside GitHub Actions.
        let status = |state: &str| json!([{"__typename": "StatusContext", "context": "ci", "state": state, "startedAt": "2026-12-26T05:30:00Z"}]);
        assert_eq!(checks(&status("SUCCESS")), Checks::Green(Some(at(5))));
        assert_eq!(checks(&status("PENDING")), Checks::Running);
        assert_eq!(checks(&status("ERROR")), Checks::Red(vec!["ci".into()], at(5)));
    }

    #[test]
    fn a_robots_waiting_time_is_read_from_what_it_runs() {
        for (text, minutes) in [
            ("CLEAR_WINDOW=${CLEAR_WINDOW:-10}   # minutes. Of 58 PRs, 5 were", Some(10)),
            ("# CLEAR_WINDOW=99\n  env:\n    CLEAR_WINDOW: \"15\"", Some(15)),
            ("CLEAR_WINDOW: ${{ vars.CLEAR_WINDOW || 20 }}", Some(20)),
            ("from=$(date -u -d \"$at -$CLEAR_WINDOW minutes 30\")", None),
            ("OLD_CLEAR_WINDOW=5\nCLEAR_WINDOW=0", Some(0)),
            ("CLEAR_WINDOW=$(minutes)", None),
            ("timeout-minutes: 20", None),
        ] {
            assert_eq!(window(text), minutes, "{text}");
        }
        let workflow = "# rules: docs/x.md and tools/test_merge.py\n  sparse-checkout: |\n    tools/ci\n  run: bash ./tools/ci/auto-merge.sh && python3 tools/a.py # old.sh\n  run: bash tools/ci/auto-merge.sh ../up.sh /etc/x.sh";
        assert_eq!(scripts(workflow), ["tools/ci/auto-merge.sh", "tools/a.py"]);
    }

    #[test]
    fn a_hold_is_a_label_or_a_word_in_the_title() {
        for (title, label) in [("Work", "Hold"), ("Work", "world-wipe"), ("Do not merge: work", "x"), ("[HOLD] work", "x")] {
            assert!(held(title, &[label.to_owned()]), "{title} {label}");
        }
        assert!(!held("Hold the door in the household", &["cleared".to_owned()]));
    }
}
