//! The Council tools over the shared verification service.

use super::{Request, Served, Source};
use crate::mcp::{Grant, Owner};
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Default and longest wait inside one tool call (the CLIs allow 15 minutes per call).
const WAIT_DEFAULT: u64 = 420;
const WAIT_MAX: u64 = 600;

pub const NAMES: [&str; 4] = ["verify", "verification_result", "verification_log", "verification_status"];

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description, "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false}})
}

pub fn list(owner: Owner) -> Vec<Value> {
    let sha = json!({"type":"string","pattern":"^[a-f0-9]{40}$"});
    let commit_note = match owner {
        Owner::Worker => "Optional: verify this pinned commit in Council's own clean checkout instead of your worktree as it is now.",
        _ => "Required: the pinned commit to verify, in Council's own clean checkout.",
    };
    vec![
        tool(
            "verify",
            "Run a build, test or lint through Council instead of the shell. Council runs each exact source tree and command once: an identical run already in progress is joined, a passing result for the same tree is reused, compilers run one at a time on this computer (grouped by tree) while light checks run alongside, and the full log is kept. Supported: cargo build/check/test/clippy/doc/nextest run, cargo fmt --check, npm/pnpm/yarn test or run <script>, pytest, python3 -m unittest, python3 <script>.py (a script in the checkout), go test/build/vet. Plain command only (no shell syntax). Returns the outcome, or state running with an id to pass to verification_result.",
            json!({
                "command": {"type":"string","maxLength":2000,"description":"e.g. \"cargo test --lib\""},
                "dir": {"type":"string","maxLength":512,"description":"Folder inside the checkout to run in, e.g. \"src-tauri\". Default: the top."},
                "commit": {"allOf":[sha, {"description": commit_note}]},
                "fresh": {"type":"boolean","description":"Run again even if a passing result exists. Use only to recheck a suspected flaky pass."},
                "wait_seconds": {"type":"integer","minimum":0,"maximum":WAIT_MAX,"description":"How long to wait for the result in this call (default 420)."}
            }),
            if owner == Owner::Worker { &["command"] } else { &["command", "commit"] },
        ),
        tool(
            "verification_result",
            "Wait for a verification run started by verify, and return its outcome and the end of its log.",
            json!({"id":{"type":"string","maxLength":64},"wait_seconds":{"type":"integer","minimum":0,"maximum":WAIT_MAX}}),
            &["id"],
        ),
        tool(
            "verification_log",
            "Read a verification run's full log, in pages of up to 64 KiB. Follow next_offset.",
            json!({"id":{"type":"string","maxLength":64},"offset":{"type":"integer","minimum":0}}),
            &["id"],
        ),
        tool(
            "verification_status",
            "Council's verification lanes now (running and waiting), this project's recent runs, and totals: runs, reused and joined results, queue waits and the build time saved.",
            json!({"hours":{"type":"integer","minimum":1,"maximum":720,"description":"Totals over this many hours (default 24)"}}),
            &[],
        ),
    ]
}

fn tail(path: &str, lines: usize) -> String {
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    let mut out = all[start..].join("\n");
    if out.len() > 16_000 {
        let cut = out.len() - 16_000;
        let cut = (cut..out.len()).find(|i| out.is_char_boundary(*i)).unwrap_or(out.len());
        out = out[cut..].to_string();
    }
    out
}

fn report(r: &super::Record, served: Option<Served>) -> String {
    let lines = if r.state == "passed" { 15 } else { 80 };
    let mut v = json!({
        "id": r.id, "state": r.state, "command": r.command, "dir": r.dir, "source": r.source, "tree": r.tree,
        "lane": r.lane, "exit_code": r.exit_code, "reusable": r.reusable,
        "queue_ms": r.started_ms.map(|s| s - r.queued_ms), "duration_ms": r.duration_ms(),
        "log_path": r.log_path, "note": r.note,
    });
    if let Some(s) = served {
        v["served"] = json!(s);
    }
    if r.finished() {
        v["log_tail"] = json!(tail(&r.log_path, lines));
    } else {
        v["next"] = json!(format!("Still {}. Call verification_result with id {} to keep waiting; do other work meanwhile if you can.", r.state, r.id));
    }
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn wait_of(args: &Value) -> Result<Duration> {
    match args.get("wait_seconds") {
        None => Ok(Duration::from_secs(WAIT_DEFAULT)),
        Some(v) => Ok(Duration::from_secs(v.as_u64().context("wait_seconds must be a whole number")?.min(WAIT_MAX))),
    }
}

/// What to verify for this caller, or why it can't.
fn source_for(st: &AppState, g: &Grant, args: &Value) -> Result<Source> {
    let commit = match args.get("commit") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let c = v.as_str().context("commit must be a string")?;
            if c.len() != 40 || !c.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                bail!("commit must be a full lowercase 40-character SHA");
            }
            Some(c.to_string())
        }
    };
    let local = |p: &str| -> Result<PathBuf> {
        if crate::devices::split(p).is_some() {
            bail!("Council verifies on this computer only; this folder is on another computer. Run the check there yourself");
        }
        Ok(PathBuf::from(p))
    };
    if let Some(sha) = commit {
        let project = st.store.project(&g.project_id)?;
        let repo = project.repo_path.as_deref().context("This project has no repository folder on this computer")?;
        return Ok(Source::Commit { repo: local(repo)?, sha });
    }
    if g.owner != Owner::Worker {
        bail!("Give `commit`: the pinned commit to verify");
    }
    let t = st.store.thread(&g.thread_id)?;
    if t.profile == "read_only" {
        bail!("Read-only sessions verify a pinned `commit` in Council's own checkout, never their folder");
    }
    if t.cloud {
        bail!("Cloud workers can't use Council's verification");
    }
    let wt = t.worktree_path.as_deref().context("This worker has no folder")?;
    let wt = local(wt)?;
    if crate::projects::git::repo_root(&wt).is_err() {
        bail!("Your folder isn't a git checkout; Council verifies git trees only");
    }
    Ok(Source::Worktree(wt))
}

/// Builds and tests compile on this computer, which is a last resort. With cloud first on, the
/// coordinator's checks of a project on GitHub run in the cloud instead: a Codex cloud worker (or
/// reviewer) builds and tests the pushed commit in its own environment. Workers that had to run
/// here (GPU or desktop work) and reviewers that had to run here still use verify.
fn cloud_first_check(st: &AppState, g: &Grant) -> Result<()> {
    if g.owner == Owner::Worker && crate::projects::autopilot::builds_held(&st.store.thread(&g.thread_id)?) {
        bail!("Council doesn't build or test here for this review: either Codex is out of usage and no cloud reviewer could take it, or the tests already ran in the cloud and their results are in your task. Judge what you can read, and name the checks nobody has run");
    }
    if g.owner != Owner::Coordinator || !st.settings().cloud_first {
        return Ok(());
    }
    let project = st.store.project(&g.project_id)?;
    if project.github_repo.as_deref().is_some_and(|r| !r.trim().is_empty()) {
        bail!("Cloud first: builds and tests run in the cloud, not on this computer. To check a pushed commit, start a cloud worker with spawn_worker (omit cloud), for example task_kind=review with review_of set to the worker, or a task that runs this command on that branch and reports the result. Council reviews already build and test in the cloud.");
    }
    Ok(())
}

pub async fn call(st: &Arc<AppState>, g: &Grant, name: &str, args: &Value) -> Result<String> {
    let svc = super::service(&st.paths.data)?;
    match name {
        "verify" => {
            let command = args["command"].as_str().filter(|c| !c.trim().is_empty()).context("`command` is required")?.to_string();
            // Refuse early, with the reason, before touching any folder.
            let argv = super::command::parse(&command)?;
            super::command::classify(&argv)?;
            let s = st.settings();
            if !super::command::permitted(&argv, &s.command_allowlist, &s.auto_approve) {
                bail!("`{}` isn't in the commands the user allows workers to run (Settings → allowed commands). Ask the user, or run an allowed command", argv.join(" "));
            }
            cloud_first_check(st, g)?;
            let source = source_for(st, g, args)?;
            let dir = args["dir"].as_str().unwrap_or("").to_string();
            let fresh = args["fresh"].as_bool().unwrap_or(false);
            let wait = wait_of(args)?;
            let ticket = svc
                .submit(Request { project_id: g.project_id.clone(), thread_id: g.thread_id.clone(), command, dir, source, fresh })
                .await?;
            let r = svc.wait(&ticket.id, wait).await?;
            Ok(report(&r, Some(ticket.served)))
        }
        "verification_result" => {
            let id = args["id"].as_str().context("`id` is required")?;
            let r = svc.wait(id, wait_of(args)?).await?;
            if r.project_id != g.project_id {
                bail!("No verification run {id} in this project");
            }
            Ok(report(&r, None))
        }
        "verification_log" => {
            let id = args["id"].as_str().context("`id` is required")?;
            let r = svc.record(id)?.filter(|r| r.project_id == g.project_id).with_context(|| format!("No verification run {id} in this project"))?;
            let bytes = std::fs::read(&r.log_path).unwrap_or_default();
            let offset = (args["offset"].as_u64().unwrap_or(0) as usize).min(bytes.len());
            let end = (offset + 65_536).min(bytes.len());
            Ok(serde_json::to_string_pretty(&json!({
                "id": r.id, "state": r.state, "size": bytes.len(), "offset": offset,
                "text": String::from_utf8_lossy(&bytes[offset..end]),
                "next_offset": if end < bytes.len() { json!(end) } else { Value::Null },
            }))?)
        }
        "verification_status" => {
            let hours = args["hours"].as_i64().unwrap_or(24).clamp(1, 720);
            let since = super::now_ms() - hours * 3_600_000;
            let active: Vec<Value> = svc
                .active()?
                .into_iter()
                .map(|r| {
                    // Other projects' runs share the lanes; show only that they exist.
                    if r.project_id == g.project_id {
                        json!({"id": r.id, "state": r.state, "lane": r.lane, "command": r.command, "dir": r.dir, "source": r.source, "queued_ms": r.queued_ms, "started_ms": r.started_ms})
                    } else {
                        json!({"state": r.state, "lane": r.lane, "other_project": true})
                    }
                })
                .collect();
            let recent: Vec<Value> = svc
                .recent(&g.project_id, 20)?
                .into_iter()
                .map(|r| json!({"id": r.id, "state": r.state, "command": r.command, "dir": r.dir, "source": r.source, "reusable": r.reusable, "duration_ms": r.duration_ms()}))
                .collect();
            Ok(serde_json::to_string_pretty(&json!({
                "lanes": svc.lanes(), "active": active, "recent": recent,
                "totals": svc.stats(&g.project_id, since)?, "hours": hours,
            }))?)
        }
        _ => bail!("Unknown verification tool {name}"),
    }
}
