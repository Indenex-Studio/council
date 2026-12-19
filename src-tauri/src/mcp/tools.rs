//! The tools themselves. Every argument is checked; every id must belong to the caller's project.

use super::{Grant, Owner};
use crate::artifacts::NewArtifact;
use crate::projects::{self, files, routine, worker::{emit, Cmd}};
use crate::state::AppState;
use crate::store::Thread;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// How long `ask_user` waits before telling the model the answer will come later as a message.
pub const ASK_WAIT: Duration = Duration::from_secs(9 * 60);

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description, "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false}})
}

pub fn list(owner: Owner) -> Vec<Value> {
    let id = json!({"type": "string", "description": "Worker thread id, or its number (e.g. \"3\")"});
    let mut t = vec![];
    if owner == Owner::Worker {
        t.push(tool("sandbox_server", "Serve one in-memory HTML test fixture on a private loopback URL. No scripts, files or outbound requests. One per worker for up to five minutes.",
            json!({"html":{"type":"string","maxLength":262144},"seconds":{"type":"integer","minimum":1,"maximum":300}}), &["html","seconds"]));
        t.push(tool("stop_sandbox_server", "Close this worker's test fixture.", json!({}), &[]));
    }
    if owner == Owner::Coordinator {
        t.push(tool(
            "spawn_worker",
            "Start a worker (a Claude Code or Codex session) on one task, in its own git worktree and branch. Give it a self-contained brief. Returns its id. If too many workers are running it is queued.",
            json!({
                "title": {"type": "string", "description": "Short title, e.g. 'Fix login bug'"},
                "task": {"type": "string", "description": "Self-contained brief: goal, where, constraints, how to check it's done"},
                "backend": {"type": "string", "enum": ["claude", "codex"]},
                "account": {"type": "string", "description": "Account name (optional; defaults to the project's default worker account for that backend)"},
                "issue": {"type": "integer", "description": "GitHub issue number this work is for (optional)"},
                "permission_profile": {"type": "string", "enum": ["read_only", "edit_in_worktree"], "description": "read_only requires cloud=false for reviewers; edit_in_worktree (default) for work. Only the coordinator publishes after review."},
                "visual": {"type": "boolean", "description": "Graphical work (models, textures, animation, UI art, levels): concept art first, progress images, and the user's visual sign-off before its PR"},
                "start_from_branch": {"type": "string", "description": "Continue from this branch (pushed to GitHub) instead of the base branch: e.g. to move a stopped worker's work to another computer"},
                "device": {"type": "string", "description": "Which computer runs it: a device name from list_devices (e.g. \"laptop\"), or \"this\" for the computer Council runs on. Default: the user's choice in Settings → Devices (they may have moved local work to another computer, e.g. while gaming); graphical work has its own choice there"},
                "cloud": {"type": "boolean", "description": "Codex only: run as a Codex cloud task (its builds and tests use the cloud, not this computer). Default: the project's setting. Cloud workers can't use Council's tools, local apps (Blender, Gaea, Cascadeur, Tripo in the browser) or share media; they push their branch and Council handles review and the PR"}
            }),
            &["title", "task"],
        ));
    }
    if owner == Owner::Coordinator {
        t.push(tool("list_runners", "The CI runner services (GitHub self-hosted runners) on each computer and whether they're running.", json!({}), &[]));
        t.push(tool(
            "move_runners",
            "Only when the user asks (e.g. \"I'm gaming, move the runners to the laptop\"): start the CI runners on one computer and stop them on the others.",
            json!({"to": {"type": "string", "description": "A device name from list_devices, or \"this\" for the computer Council runs on"}}),
            &["to"],
        ));
        t.push(tool("list_devices", "The computers that can run workers: this one and the user's other devices (Settings → Devices), with where new workers go by default.", json!({}), &[]));
    }
    if owner != Owner::Worker {
        t.push(tool("list_workers", "List this project's workers: id, number, title, status, last activity, branch, issue.", json!({}), &[]));
        t.push(tool(
            "read_worker",
            "Read a worker's recent messages, a short summary of its tool calls, and the files it changed.",
            json!({"id": id, "since": {"type": "integer", "description": "Only items after this time (ms since epoch)"}}),
            &["id"],
        ));
    }
    if owner == Owner::Coordinator {
        t.push(tool("message_worker", "Send a message to a worker (it is labelled as coming from the coordinator).", json!({"id": id, "text": {"type": "string"}}), &["id", "text"]));
        t.push(tool("stop_worker", "Stop a worker's process. It can be resumed later.", json!({"id": id}), &["id"]));
        t.push(tool(
            "schedule_followup",
            "Have Council remind you about something later (e.g. check a CI run, look at a long task again). Council sends you the note when it's due, even after a restart. Returns its id and your other pending follow-ups.",
            json!({"minutes": {"type": "integer", "minimum": 1, "maximum": 10080, "description": "How long from now"}, "note": {"type": "string", "description": "What to do then, in a sentence"}}),
            &["minutes", "note"],
        ));
        t.push(tool("cancel_followup", "Cancel a pending follow-up by its id.", json!({"id": {"type": "string"}}), &["id"]));
        t.push(tool(
            "approve_worker_request",
            "Answer only the browser requests delegated by the owner for this worker and project.",
            json!({"id": id, "request": {"type": "string", "description": "The request id from Council's note"}, "allow": {"type": "boolean"}, "reason": {"type": "string", "description": "One short sentence, shown to the user"}}),
            &["id", "request", "allow"],
        ));
    }
    if owner == Owner::Coordinator {
        t.push(tool("council_setup", "Read how Council is set up for this project (accounts, settings, project switches, repo files found) and what looks missing. Use it to walk the user through setup.", json!({}), &[]));
        t.push(tool(
            "change_settings",
            "Propose changes to Council's Settings. The user sees the exact changes and approves or declines. Lists are edited by add/remove.",
            json!({
                "add_allowed_sites": {"type": "array", "items": {"type": "string"}, "description": "e.g. tripo3d.ai (covers subdomains)"},
                "remove_allowed_sites": {"type": "array", "items": {"type": "string"}},
                "add_allowed_commands": {"type": "array", "items": {"type": "string"}, "description": "Command prefixes workers may run without asking, e.g. godot --headless"},
                "remove_allowed_commands": {"type": "array", "items": {"type": "string"}},
                "claude_model": {"type": "string"}, "codex_model": {"type": "string"},
                "max_workers": {"type": "integer"},
                "github_enabled": {"type": "boolean"}, "github_confirm_writes": {"type": "boolean"},
                "auto_update": {"type": "boolean"}, "notifications": {"type": "boolean"}
            }),
            &[],
        ));
        t.push(tool(
            "change_project",
            "Propose changes to this project's setup. The user sees the exact changes and approves or declines. Accounts are given by name.",
            json!({
                "github_repo": {"type": "string", "description": "owner/name, or empty for none"},
                "board": {"type": "string", "description": "GitHub Projects board as owner/number, or empty"},
                "second_seat": {"type": "string", "description": "Account name, or none"},
                "both_reply": {"type": "boolean"},
                "default_worker_accounts": {"type": "array", "items": {"type": "string"}},
                "repo_settings": {"type": "boolean"}, "coordinator_approves": {"type": "boolean"}, "codex_browser": {"type": "boolean"},
                "tools_off": {"type": "array", "items": {"type": "string"}}, "tools_on": {"type": "array", "items": {"type": "string"}},
                "instructions": {"type": "string", "description": "The full new project instructions"},
                "coordinator_rules": {"type": "string", "description": "The full new rules for you as this project's coordinator (only when the user asks to change them)"}
            }),
            &[],
        ));
        t.push(tool("github_issue_list", "List open issues in the project's GitHub repo (optionally a GitHub search, e.g. 'label:bug no:assignee').", json!({"search": {"type": "string"}}), &[]));
        t.push(tool("github_issue_view", "Read one issue with its body and comments.", json!({"number": {"type": "integer"}}), &["number"]));
        t.push(tool(
            "github_issue_update",
            "Change an issue: add/remove labels or assignees, comment, or close it. The user confirms each change first.",
            json!({"number": {"type": "integer"}, "add_labels": {"type": "array", "items": {"type": "string"}}, "remove_labels": {"type": "array", "items": {"type": "string"}}, "add_assignees": {"type": "array", "items": {"type": "string"}}, "remove_assignees": {"type": "array", "items": {"type": "string"}}, "comment": {"type": "string"}, "close": {"type": "boolean"}}),
            &["number"],
        ));
        t.push(tool("github_issue_create", "Create an issue in the project's repo (and put it on the board, optionally in a Status column). The user confirms first.", json!({"title": {"type": "string"}, "body": {"type": "string"}, "status": {"type": "string"}}), &["title"]));
        t.push(tool("board_list", "List the project's GitHub board: columns, and the cards (number, title, status, assignees, labels). Optionally only one Status column.", json!({"status": {"type": "string"}}), &[]));
        t.push(tool("board_set_status", "Move the configured repository's unique issue card to a Status column on the board (e.g. 'In Progress'). The user confirms first.", json!({"number": {"type": "integer"}, "status": {"type": "string"}}), &["number", "status"]));
    }
    if owner != Owner::Coordinator {
        t.push(tool(
            "record_review",
            "Record another worker's review. Before inspecting changes resolve the full SHA of the worker branch. Review that immutable commit against its base, then supply that same SHA as expected_sha. If the branch moved, review again.",
            json!({"id": id, "expected_sha": {"type": "string", "pattern": "^[a-f0-9]{40}$", "description": "Full SHA captured before review"}, "passed": {"type": "boolean"}, "summary": {"type": "string", "description": "What you checked and found. For a fail, what must change"}}),
            &["id", "expected_sha", "passed", "summary"],
        ));
    }
    if owner == Owner::Coordinator {
        t.push(tool(
            "open_pr",
            "Push a worker's branch and open its pull request, once a reviewer has passed the branch's current commit. If the worker already has an open PR, this pushes its newly reviewed commits to it (same review rules). Requires a publish grant. Never merges.",
            json!({"id": id, "title": {"type": "string"}, "closes": {"type": "boolean", "description": "Say `Closes #N` instead of `Part of #N` for the worker's issue"}}),
            &["id"],
        ));
    }
    t.push(tool(
        "search_knowledge",
        "Search the project's Knowledge: its repo docs (README, DECISIONS, docs/, wiki/ …, split into sections), recorded decisions and design choices, finished work, reviews, notes and chat summaries, plus its chats. Use it before deciding something that may already be settled. Returns matches with ids; read one with read_knowledge.",
        json!({"query": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 50}}),
        &["query"],
    ));
    t.push(tool("read_knowledge", "Read one Knowledge entry in full by its id.", json!({"id": {"type": "string"}}), &["id"]));
    t.push(tool(
        "park_idea",
        "Put a side idea on the project's parking lot so it isn't lost: something the user or you raised that isn't part of the current task (a tangent, a 'later', an idea for another system, a question you set aside). One short title and a sentence of context. Don't chase it now.",
        json!({"title": {"type": "string", "description": "Short, e.g. 'Day/night cycle for the hub town'"}, "detail": {"type": "string", "description": "One or two sentences: what, and why it came up"}}),
        &["title"],
    ));
    if owner != Owner::Worker {
        t.push(tool("list_parked", "The project's parking lot: parked side ideas and where they stand (parked, next, doing, done, dropped).", json!({}), &[]));
        t.push(tool(
            "update_parked",
            "Move a parking-lot card (e.g. to doing when you start a worker on it, done when it's finished, dropped if the user says so).",
            json!({"id": {"type": "string"}, "status": {"type": "string", "enum": ["parked", "next", "doing", "done", "dropped"]}}),
            &["id", "status"],
        ));
    }
    if owner != Owner::Worker {
        t.push(tool(
            "record_knowledge",
            "Record a decision, design choice or note in the project's Knowledge, as soon as it's made (keep it short: what, why, and what it rules out). The repo stays the source of truth: if it belongs in the repo's DECISIONS or docs, also have a worker add it there.",
            json!({
                "kind": {"type": "string", "enum": ["decision", "design", "note"]},
                "title": {"type": "string", "description": "One line, e.g. 'Server is authoritative for movement'"},
                "body": {"type": "string", "description": "Markdown: the decision, why, alternatives rejected, consequences"},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "A few topic words, e.g. networking, combat"}
            }),
            &["kind", "title", "body"],
        ));
    }
    t.push(tool(
        "share_media",
        "Show the user media in Council: concept art, a progress screenshot or render, a turntable or gameplay video, an animation, or a 3D model. Give the file's absolute path under the home folder (e.g. in your worktree or ~/TripoAssets): images PNG/JPEG/WebP/GIF (≤50 MB), videos WebM (best) or MP4/MOV (≤500 MB), 3D models GLB or binary FBX (≤300 MB; animations in the file can be played). It appears in the worker's timeline and the project's Visuals.",
        json!({"path": {"type": "string"}, "kind": {"type": "string", "enum": ["concept", "progress", "final"]}, "caption": {"type": "string", "description": "What it shows and what changed"}, "id": {"type": "string", "description": "Coordinator only: the worker this image belongs to"}}),
        &["path", "kind", "caption"],
    ));
    if owner != Owner::Reviewer {
        t.push(tool(
            "request_visual_signoff",
            "Ask the user to approve a worker's visuals (concept art before building, or the finished look before its PR), showing the images. Scratch workers can request concept approval only. Publication requires at least one final image in the approved set. Waits for the answer. Workers may only ask about their own work (leave id out).",
            json!({"id": id, "question": {"type": "string", "description": "What to approve, e.g. 'Approve this concept for the bridge?'"}, "images": {"type": "array", "items": {"type": "string"}, "description": "Visual ids from share_media; default: the worker's images not yet approved"}}),
            &["question"],
        ));
    }
    t.push(tool(
        "ask_user",
        "Ask the user a question and wait for the answer. Use for design choices and decisions. Give 2 to 4 short options when you can, and mark one as recommended.",
        json!({"question": {"type": "string"}, "options": {"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 4}, "recommended": {"type": "integer", "description": "Index (0-based) of the recommended option"}}),
        &["question"],
    ));
    t.push(tool(
        "create_artifact",
        "Save an output for the user to see in Council's preview: an HTML page (may include scripts; runs sandboxed, no network), a Markdown document, a code file, an SVG, a Mermaid diagram or a CSV table.",
        json!({"title": {"type": "string"}, "kind": {"type": "string", "enum": ["html", "md", "code", "svg", "mermaid", "csv"]}, "content": {"type": "string"}, "lang": {"type": "string", "description": "Language for kind=code"}}),
        &["title", "kind", "content"],
    ));
    t.push(tool("update_artifact", "Save a new version of an artifact.", json!({"id": {"type": "string"}, "content": {"type": "string"}, "note": {"type": "string"}}), &["id", "content"]));
    t.push(tool("list_artifacts", "List this project's artifacts.", json!({}), &[]));
    t.push(tool("read_artifact", "Read an artifact (latest version unless one is given).", json!({"id": {"type": "string"}, "version": {"type": "integer"}}), &["id"]));
    // GitHub, read only, through the user's gh sign-in (no network needed in the caller's sandbox).
    t.push(tool("github_pr_view", "Read a pull request in the project's repo: state, branch and commit, mergeability, review decision, labels, body, latest reviews and comments, and each check's result.", json!({"pr": {"description": "Number or URL", "type": ["integer", "string"]}}), &["pr"]));
    t.push(tool("github_pr_checks", "A pull request's CI checks with their state (pass, fail, pending, skipping), timings and links.", json!({"pr": {"description": "Number or URL", "type": ["integer", "string"]}}), &["pr"]));
    t.push(tool(
        "github_actions_runs",
        "List GitHub Actions workflow runs in the project's repo, newest first. Filter by branch, workflow (name or file), status (queued, in_progress, completed, success, failure…), event or commit.",
        json!({"branch": {"type": "string"}, "workflow": {"type": "string"}, "status": {"type": "string"}, "event": {"type": "string"}, "commit": {"type": "string"}, "limit": {"type": "integer", "description": "Default 20, at most 100"}}),
        &[],
    ));
    t.push(tool(
        "github_actions_logs",
        "A workflow run's jobs (with failed steps) and the end of its log: by default only the failed steps' log. Narrow to one job with job_id.",
        json!({"run_id": {"type": ["integer", "string"]}, "job_id": {"type": ["integer", "string"]}, "failed_only": {"type": "boolean", "description": "Default true"}, "lines": {"type": "integer", "description": "How many last lines (default 300, at most 3000)"}}),
        &["run_id"],
    ));
    t.push(tool("github_releases_list", "The project's GitHub releases, newest first.", json!({"limit": {"type": "integer", "description": "Default 20"}}), &[]));
    t.push(tool("list_files", "List the project's shared files.", json!({}), &[]));
    t.push(tool("read_file", "Read one of the project's shared files (text).", json!({"name": {"type": "string"}}), &["name"]));
    t
}

fn s<'a>(args: &'a Value, k: &str) -> Result<&'a str> {
    args[k].as_str().filter(|x| !x.trim().is_empty()).with_context(|| format!("`{k}` is required"))
}

/// A worker of the caller's project, by id or number.
fn worker_of(st: &AppState, g: &Grant, id: &str) -> Result<Thread> {
    let t = match id.trim().trim_start_matches('#').parse::<i64>() {
        Ok(n) => st.store.threads(Some(&g.project_id))?.into_iter().find(|t| t.number == n && t.kind == "worker"),
        Err(_) => st.store.thread(id).ok(),
    };
    match t {
        Some(t) if t.project_id == g.project_id && t.kind == "worker" => Ok(t),
        _ => bail!("No worker {id:?} in this project"),
    }
}

fn author(st: &AppState, g: &Grant) -> (String, String) {
    let t = st.store.thread(&g.thread_id).ok();
    let backend = t.as_ref().map(|t| t.backend.clone()).unwrap_or_else(|| "claude".into());
    let label = match (g.owner, &t) {
        (Owner::Coordinator, _) => "Coordinator".to_string(),
        (Owner::Reviewer, _) => "Reviewer".to_string(),
        (Owner::Worker, Some(t)) => format!("Thread {}: {}", t.number, t.title),
        _ => "Worker".into(),
    };
    (backend, label)
}

pub async fn call(st: &Arc<AppState>, g: &Grant, name: &str, args: &Value) -> Result<String> {
    let allowed = list(g.owner).iter().any(|t| t["name"] == name);
    if !allowed {
        bail!("The tool {name:?} isn't available to this session");
    }
    let caller = st.store.thread(&g.thread_id)?;
    let role = match g.owner { Owner::Worker => "worker", Owner::Coordinator => "coordinator", Owner::Reviewer => "reviewer" };
    if caller.project_id != g.project_id || caller.kind != role {
        bail!("This session does not match the project and role");
    }
    let board_key = if matches!(name, "board_list" | "board_set_status") {
        Some(crate::github::board::key(st, &g.project_id)?)
    } else { None };
    let read_target = if council_permissions::github_read(name) {
        let repo = if name == "board_list" {
            board_key.as_ref().context("No board")?.board.clone()
        } else { repo_of(st, g)? };
        if !st.settings().github_enabled ||
            !routine::permits(st, &caller, routine::Request::Github { tool: name, repo: &repo }) {
            bail!("This session has no active grant for this GitHub read");
        }
        if matches!(name, "github_pr_view" | "github_pr_checks") {
            let pr = &args["pr"];
            let number = pr.as_str().unwrap_or("").trim_start_matches('#');
            let prefix = format!("https://github.com/{repo}/pull/");
            if pr.as_u64().or_else(|| number.strip_prefix(&prefix).unwrap_or(number).parse().ok()).unwrap_or(0) == 0 {
                bail!("Use a PR number or URL in the project's repository");
            }
        }
        Some(repo)
    } else { None };
    let read_repo = || read_target.as_deref().context("Missing GitHub read authorization");
    let sink = st.sink();
    match name {
        "sandbox_server" => {
            if args.as_object().map(|a| a.len()) != Some(2) { bail!("Only html and seconds are accepted") }
            let html = args["html"].as_str().context("Expected HTML")?.to_owned();
            let seconds = args["seconds"].as_u64().context("Expected seconds")?;
            let weak = Arc::downgrade(st);
            let session = g.clone();
            let server = council_permissions::server::Server::start(html, seconds, move || {
                let Some(st) = weak.upgrade() else { return false };
                st.grants.active(&session) && routine::current(&st, &session.thread_id, &session.policy) && st.store.thread(&session.thread_id).is_ok_and(|t|
                    t.project_id == session.project_id && t.kind == "worker" && !t.visual &&
                    routine::permits(&st, &t, routine::Request::IsolatedServer))
            }).await?;
            let mut servers = st.test_servers.lock().unwrap_or_else(|e| e.into_inner());
            if !st.grants.active(g) { bail!("Expired session") }
            if servers.get(&caller.id).is_some_and(|s| s.running()) { bail!("Stop the current fixture first") }
            let result = json!({"url":server.url,"seconds":seconds}).to_string();
            servers.insert(caller.id, server);
            Ok(result)
        }
        "stop_sandbox_server" => {
            st.test_servers.lock().unwrap_or_else(|e|e.into_inner()).remove(&caller.id);
            Ok("Fixture closed".into())
        }
        "spawn_worker" => {
            let backend = args["backend"].as_str().unwrap_or("claude");
            if !["claude", "codex"].contains(&backend) {
                bail!("backend must be claude or codex");
            }
            let project = st.store.project(&g.project_id)?;
            let account = projects::coordinator::pick_account(st, &project, backend, args["account"].as_str())?;
            let profile = args["permission_profile"].as_str().unwrap_or("edit_in_worktree").to_string();
            if !matches!(profile.as_str(), "read_only" | "edit_in_worktree") {
                bail!("Only the owner can assign that worker profile");
            }
            let issue = args["issue"].as_i64();
            let cloud = args["cloud"].as_bool().unwrap_or(backend == "codex" && project.worker_tools.cloud_default);
            if cloud {
                projects::cloud::check_profile(&profile)?;
                if backend != "codex" { bail!("This backend cannot launch cloud workers"); }
            }
            let raw_title = s(args, "title")?;
            let title = if issue.is_some() { council_permissions::Claim::canonical_title(raw_title) } else { raw_title.trim().to_owned() };
            if title.chars().count() > 120 { bail!("Thread title must be 1 to 120 characters"); }
            if cloud && routine::scoped(st, &project.id) { bail!("Scoped projects require a local worker"); }
            let claim = match (issue, project.github_repo.as_deref()) {
                (Some(number), Some(repo)) if st.settings().github_enabled => {
                    if number <= 0 { bail!("Issue numbers are positive") }
                    let mode = if cloud { "cloud" } else { "local" };
                    let question = format!("Start a {mode} {backend} worker and claim {repo}#{number}? This applies existing labels claimed and lane: {backend}, assigns you and posts a CLAIM comment with its branch and title {title:?}.");
                    if question.chars().count() > 2000 || !ask_allow(st, g, &question).await? {
                        bail!("The owner did not approve this issue claim");
                    }
                    Some(projects::ClaimApproval {
                        target: council_permissions::Claim::new(&project.id, repo, number, backend, cloud, &title),
                        session: g.clone(), revision: project.updated_at,
                    })
                }
                _ => None,
            };
            let (t, claim_result) = projects::start_with_claim(
                st.clone(),
                sink,
                projects::NewThread { project_id: g.project_id.clone(), title, task: s(args, "task")?.into(), account_id: account.id.clone(), profile, model: None, created_by: "coordinator".into(), issue, visual: args["visual"].as_bool().unwrap_or(false), cloud, device: args["device"].as_str().map(|d| if d == "this" || d == "here" { String::new() } else { d.to_string() }), start_from: args["start_from_branch"].as_str().filter(|b| !b.trim().is_empty() && !b.starts_with('-')).map(String::from) },
                claim,
            )
            .await?;
            Ok(json!({"id": t.id, "number": t.number, "status": t.status, "branch": t.branch, "account": account.name, "claim": claim_result}).to_string())
        }
        "list_workers" => {
            let rows: Vec<Value> = st
                .store
                .threads(Some(&g.project_id))?
                .into_iter()
                .filter(|t| t.kind == "worker")
                .map(|t| {
                    let d = projects::delivery_of(&t);
                    json!({"id": t.id, "number": t.number, "title": t.title, "status": t.status, "backend": t.backend, "cloud": t.cloud, "device": t.worktree_path.as_deref().and_then(crate::devices::split).map(|(d, _)| d).unwrap_or("this"), "last_activity": t.last_activity, "cloud_task": if t.cloud { t.session_id.clone() } else { None }, "branch": t.branch, "issue": t.issue, "pr_url": t.pr_url,
                        "delivery": d.as_ref().map(|d| json!({"uncommitted": d.uncommitted, "commits": d.commits, "unpushed": d.unpushed, "pushed": d.pushed, "summary": d.summary()}))})
                })
                .collect();
            Ok(serde_json::to_string_pretty(&rows)?)
        }
        "read_worker" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            let items = st.store.items(&t.id, args["since"].as_i64())?;
            let recent: Vec<Value> = items
                .iter()
                .rev()
                .take(40)
                .rev()
                .map(|i| match i.kind.as_str() {
                    "tool" => json!({"kind": "tool", "what": i.text.chars().take(200).collect::<String>(), "status": i.status, "at": i.created_at}),
                    _ => json!({"kind": i.kind, "from": i.label, "text": i.text.chars().take(2000).collect::<String>(), "status": i.status, "at": i.created_at}),
                })
                .collect();
            let changed: Vec<String> = projects::changes(st, &t.id).map(|c| c.into_iter().map(|c| format!("{} {} (+{} -{})", c.status, c.path, c.added, c.removed)).collect()).unwrap_or_default();
            Ok(serde_json::to_string_pretty(&json!({"id": t.id, "number": t.number, "title": t.title, "status": t.status, "branch": t.branch, "error": t.error, "plan": t.plan, "files_changed": changed, "items": recent}))?)
        }
        "message_worker" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            projects::send(st.clone(), sink, &t.id, s(args, "text")?, "Coordinator").await?;
            if t.cloud && t.status == "working" {
                return Ok(format!("Queued for thread {} ({}): its cloud task is mid-turn, and Council can't reach a running cloud turn, so it gets this when that turn ends.", t.number, t.title));
            }
            Ok(format!("Sent to thread {} ({}).", t.number, t.title))
        }
        "search_knowledge" => {
            let q = s(args, "query")?;
            let limit = args["limit"].as_i64().unwrap_or(15).clamp(1, 50);
            if let Ok(p) = st.store.project(&g.project_id) {
                let _ = crate::knowledge::index_repo(st, &p);
            }
            let hits: Vec<Value> = st.store.search(&g.project_id, q, limit)?.into_iter().take(limit as usize).map(|h| json!({"id": h.id, "source": h.source, "kind": h.kind, "title": h.title, "snippet": h.snippet, "in": h.parent_id})).collect();
            Ok(if hits.is_empty() { "No matches.".into() } else { serde_json::to_string_pretty(&hits)? })
        }
        "read_knowledge" => {
            let e = st.store.entry(s(args, "id")?)?;
            if e.project_id != g.project_id {
                bail!("No such entry in this project");
            }
            Ok(serde_json::to_string_pretty(&json!({"kind": e.kind, "title": e.title, "body": e.body, "tags": e.tags, "source": e.source_kind, "file": if e.source_kind.as_deref() == Some("file") { e.source_id.clone() } else { None }, "url": e.source_url, "by": e.by_label, "updated_at": e.updated_at}))?)
        }
        "record_knowledge" => {
            let kind = s(args, "kind")?;
            if !["decision", "design", "note"].contains(&kind) {
                bail!("kind must be decision, design or note");
            }
            let tags: Vec<String> = args["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
            let (_, by) = author(st, g);
            let e = st.store.upsert_entry(crate::store::NewEntry { project_id: &g.project_id, kind, title: s(args, "title")?, body: s(args, "body")?, tags, source_kind: Some("thread"), source_id: Some(&g.thread_id), by_label: &by, ..Default::default() })?;
            crate::chats::emit_raw(st, "knowledge-changed", json!({"project_id": g.project_id}));
            Ok(format!("Recorded ({}).", e.id))
        }
        "list_runners" => {
            let v = crate::runners::overview(st).await;
            Ok(serde_json::to_string_pretty(&v)?)
        }
        "move_runners" => {
            let to = s(args, "to")?;
            let to = if to == "this" || to == "here" { "" } else { to };
            if !ask_allow(st, g, &format!("Move runner services to {to:?}?")).await? { bail!("The user declined") }
            let r = crate::runners::move_to(st, to).await?;
            Ok(format!("Done: {r}."))
        }
        "list_devices" => {
            let s = st.settings();
            let here = crate::backup::device_name(&s);
            let mut v = vec![json!({"name": "this", "computer": here, "default": s.default_device.is_empty(), "graphical_default": s.visual_device.is_empty()})];
            for d in &s.devices {
                v.push(json!({"name": d.name, "host": d.host, "has_repo_for_this_project": d.repos.contains_key(&g.project_id), "default": s.default_device == d.name, "graphical_default": s.visual_device == d.name}));
            }
            Ok(serde_json::to_string_pretty(&v)?)
        }
        "park_idea" => {
            let (_, by) = author(st, g);
            let p = st.store.add_parked(crate::store::NewParked { project_id: &g.project_id, title: s(args, "title")?, detail: args["detail"].as_str().unwrap_or(""), source_kind: Some("thread"), source_id: Some(&g.thread_id), by_label: &by, ..Default::default() })?;
            crate::parking::changed(st, &g.project_id);
            Ok(match p {
                Some(p) => format!("Parked ({}).", p.id),
                None => "Already on the parking lot.".into(),
            })
        }
        "list_parked" => {
            let v: Vec<Value> = st.store.parked(&g.project_id)?.into_iter().filter(|p| p.status != "dropped").map(|p| json!({"id": p.id, "title": p.title, "detail": p.detail, "status": p.status, "by": p.by_label})).collect();
            Ok(serde_json::to_string_pretty(&v)?)
        }
        "update_parked" => {
            let cur = st.store.parked_one(s(args, "id")?)?;
            if cur.project_id != g.project_id {
                bail!("No such card in this project");
            }
            let p = st.store.update_parked(&cur.id, &cur.title, &cur.detail, s(args, "status")?)?;
            crate::parking::changed(st, &g.project_id);
            Ok(format!("Moved to {}.", p.status))
        }
        "schedule_followup" => {
            let minutes = args["minutes"].as_i64().filter(|m| (1..=10080).contains(m)).context("minutes must be 1 to 10080")?;
            let f = st.store.add_followup(&g.project_id, crate::store::now_ms() + minutes * 60_000, s(args, "note")?)?;
            let pending: Vec<Value> = st.store.pending_followups(Some(&g.project_id))?.into_iter().map(|f| json!({"id": f.id, "in_minutes": (f.due_at - crate::store::now_ms()) / 60_000, "note": f.note})).collect();
            Ok(serde_json::to_string_pretty(&json!({"scheduled": f.id, "pending": pending}))?)
        }
        "cancel_followup" => {
            if st.store.cancel_followup(&g.project_id, s(args, "id")?)? {
                Ok("Cancelled.".into())
            } else {
                bail!("No pending follow-up with that id")
            }
        }
        "stop_worker" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            if !ask_allow(st, g, &format!("Stop worker {}?", t.number)).await? { bail!("The user declined") }
            projects::stop(st, &t.id).await?;
            Ok(format!("Stopped thread {} ({}). It can be resumed.", t.number, t.title))
        }
        "ask_user" => ask_user(st, g, args).await,
        "council_setup" => Ok(super::setup::overview(st, &st.store.project(&g.project_id)?).to_string()),
        "change_settings" => {
            let (new, diff) = super::setup::settings_change(&st.settings(), args)?;
            if diff.is_empty() {
                bail!("Nothing would change");
            }
            if !ask_allow(st, g, &format!("Change Council's Settings?\n- {}", diff.join("\n- "))).await? {
                bail!("The user declined these changes");
            }
            routine::invalidate_settings(st,&new)?;
            new.save(&st.paths.settings_file())?;
            *st.settings.write().unwrap_or_else(|p| p.into_inner()) = new;
            sink("settings-changed", json!({}));
            Ok(format!("Saved: {}", diff.join("; ")))
        }
        "change_project" => {
            let p = st.store.project(&g.project_id)?;
            let (input, diff) = super::setup::project_change(st, &p, args)?;
            if diff.is_empty() {
                bail!("Nothing would change");
            }
            if !ask_allow(st, g, &format!("Change the project \"{}\"?\n- {}", p.name, diff.join("\n- "))).await? {
                bail!("The user declined these changes");
            }
            projects::update_project(st, &g.project_id, input)?;
            sink("projects-changed", json!({}));
            Ok(format!("Saved: {}", diff.join("; ").chars().take(2000).collect::<String>()))
        }
        "share_media" => {
            let worker = match (g.owner, args["id"].as_str().filter(|x| !x.trim().is_empty())) {
                (Owner::Coordinator, Some(id)) => Some(worker_of(st, g, id)?),
                (Owner::Worker, _) => Some(st.store.thread(&g.thread_id)?),
                _ => None,
            };
            let (backend, by) = author(st, g);
            let kind = s(args, "kind")?;
            let thread = worker.as_ref().map(|w| w.id.clone()).unwrap_or_else(|| g.thread_id.clone());
            let path = s(args, "path")?.to_string();
            // A worker on another computer: fetch the file from there first.
            let device = st.store.thread(&thread).ok().and_then(|t| t.worktree_path).and_then(|w| crate::devices::split(&w).map(|(d, _)| d.to_string()));
            let v = match device {
                Some(dev) => {
                    let p2 = path.clone();
                    let bytes = tokio::task::spawn_blocking(move || crate::devices::read_file(&dev, &p2)).await??;
                    let ext = std::path::Path::new(&path).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                    let tmp = st.paths.data.join(format!("incoming-{}.{ext}", uuid::Uuid::new_v4()));
                    std::fs::write(&tmp, &bytes)?;
                    let r = crate::visuals::share(st, &g.project_id, Some(&thread), &tmp, kind, args["caption"].as_str().unwrap_or(""), &by, &backend);
                    let _ = std::fs::remove_file(&tmp);
                    r?
                }
                None => crate::visuals::share(st, &g.project_id, Some(&thread), std::path::Path::new(&path), kind, args["caption"].as_str().unwrap_or(""), &by, &backend)?,
            };
            let it = st.store.add_item(&thread, "image", &by, &v.caption, Some(&json!({"visual": v.id, "kind": v.kind, "mime": v.mime})), None, None)?;
            emit(&sink, &thread, "item", json!({"item": it}));
            sink("visual", json!({"visual": v}));
            let what = match kind { "concept" => "New concept art", "final" => "Final visuals", _ => "Progress update" };
            projects::coordinator::notify_desktop(st, &format!("{what} from {by}"), &v.caption);
            if g.owner == Owner::Worker {
                let t = st.store.thread(&g.thread_id)?;
                projects::coordinator::note(st, &sink, &g.project_id, format!("[Council] Thread {} \"{}\" shared {} image {}: {}", t.number, t.title, v.kind, v.id, v.caption)).await;
            }
            Ok(json!({"visual": v.id, "kind": v.kind}).to_string())
        }
        "request_visual_signoff" => {
            let t = match (g.owner, args["id"].as_str().filter(|x| !x.trim().is_empty())) {
                (Owner::Worker, Some(id)) if worker_of(st, g, id).map(|w| w.id != g.thread_id).unwrap_or(true) => bail!("Workers may only ask about their own visuals"),
                (Owner::Worker, _) => st.store.thread(&g.thread_id)?,
                (_, Some(id)) => worker_of(st, g, id)?,
                (_, None) => bail!("`id` is required"),
            };
            let scratch = !t.cloud && t.branch.is_none();
            let images: Vec<String> = if let Some(ids) = args.get("images") {
                serde_json::from_value(ids.clone()).context("Expected an array of visual IDs")?
            } else {
                let mut images: Vec<String> = st.store.visuals(&g.project_id, Some(&t.id))?.into_iter().filter(|v| v.status == "new" && (!scratch || v.kind == "concept")).map(|v| v.id).collect();
                images.reverse();
                images
            };
            if images.is_empty() {
                bail!("No images to sign off: share them with share_media first");
            }
            let (_, label) = author(st, g);
            let question = review_question(s(args, "question")?)?;
            if scratch {
                let dir = projects::scratch_dir(st, &g.project_id, &t.id);
                let workspace = dir.to_str().context("Invalid scratch workspace")?;
                return wait_decision(st, g, question, || st.store.request_concept(
                    &g.project_id, &g.thread_id, &label, question, &images, &t.id, workspace
                )).await;
            }
            let head = projects::current_head(st, &t).await.context("Cannot request visual approval without a known commit")?;
            wait_decision(st, g, question, || st.store.request_signoff(&g.project_id, &g.thread_id, &label, question, &images, &t.id, &head)).await
        }
        "record_review" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            if t.id == g.thread_id {
                bail!("A worker can't review its own branch");
            }
            if g.owner == Owner::Worker {
                let me = st.store.thread(&g.thread_id)?;
                if me.profile != "read_only" {
                    bail!("Only read-only workers can record reviews");
                }
            }
            let passed = args["passed"].as_bool().context("`passed` is required")?;
            let summary = s(args, "summary")?;
            let expected = args["expected_sha"].as_str().context("expected_sha is required")?;
            let (it, commit) = record_after_lookup(st, g, &caller, &t, expected, passed, summary,
                projects::current_head(st, &t)).await?;
            let by = &it.label;
            emit(&sink, &t.id, "item", json!({"item": it}));
            crate::knowledge::review_recorded(st, &t, by, passed, summary, &commit);
            projects::coordinator::note(st, &sink, &g.project_id, format!("[Council] {by} {} thread {} \"{}\" at {}: {}", if passed { "passed" } else { "failed" }, t.number, t.title, &commit[..commit.len().min(8)], summary)).await;
            Ok(format!("Recorded: {} at {}.", if passed { "passed" } else { "failed" }, &commit[..commit.len().min(8)]))
        }
        "open_pr" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            let branch = t.branch.as_deref().context("No worker branch")?;
            if branch.is_empty() || branch.starts_with('-') || Some(branch) == t.base.as_deref()
                || matches!(branch, "main" | "master" | "production" | "prod") {
                bail!("Only worker branches can be published");
            }
            let repo = repo_of(st, g)?;
            let authorize = || -> Result<()> {
                let caller = st.store.thread(&g.thread_id)?;
                if repo_of(st, g)? != repo || !st.grants.active(g) || !routine::current(st, &g.thread_id, &g.policy) {
                    bail!("The publication grant or target changed");
                }
                if g.owner != Owner::Coordinator || caller.kind != "coordinator" || caller.project_id != g.project_id ||
                    !matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push") || !st.settings().github_enabled ||
                    !routine::permits(st, &caller, routine::Request::ReviewedPublish { repo: &repo }) {
                    bail!("Only a coordinator with an active publish grant may publish a reviewed worker branch");
                }
                Ok(())
            };
            authorize()?;
            // Already has a PR: push its newly reviewed commits to it (same review and sign-off rules); a
            // merged or closed one gets a new PR.
            if let Some(url) = t.pr_url.clone() {
                let prefix = format!("https://github.com/{repo}/pull/");
                if !url.strip_prefix(&prefix).is_some_and(|n| n.parse::<u64>().is_ok()) {
                    bail!("The PR is outside the granted repository");
                }
                let state = crate::github::pr_state(st, &url).await?.state;
                if state == "OPEN" {
                    let approved = projects::review_gate(st, &t).await?;
                    if st.settings().github_confirm_writes && !confirm(st, g, &format!("Push reviewed commit {approved} to {repo} on `{}` to its pull request {url}? A reviewer passed them.", t.branch.clone().unwrap_or_default())).await? {
                        bail!("The user declined");
                    }
                    projects::publish_reviewed(st, &sink, &t, &repo, &approved, "", false, Some(&url), authorize).await?;
                    return Ok(format!("Pushed the reviewed commits to {url}"));
                }
            }
            let approved = projects::review_gate(st, &t).await?;
            let title = args["title"].as_str().unwrap_or("");
            if st.settings().github_confirm_writes && !confirm(st, g, &format!("Push reviewed commit {approved} to {repo} branch `{}` and open a pull request \"{}\"? A reviewer passed it. If the repo auto-merges, it merges once CI passes.", t.branch.clone().unwrap_or_default(), if title.trim().is_empty() { &t.title } else { title })).await? {
                bail!("The user declined");
            }
            let url = projects::publish_reviewed(st, &sink, &t, &repo, &approved, title, args["closes"].as_bool().unwrap_or(false), None, authorize).await?;
            Ok(format!("Opened {url}"))
        }
        "approve_worker_request" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            if !st.store.project(&g.project_id)?.worker_tools.coordinator_approves {
                bail!("This project doesn't let the coordinator answer workers' requests; the user answers them");
            }
            let allow = args["allow"].as_bool().context("`allow` is required")?;
            let it = st.store.item(s(args, "request")?).ok().filter(|i| i.thread_id == t.id && i.kind == "approval").context("No such request for that worker")?;
            if it.status.as_deref() != Some("open") {
                bail!("That request was already answered");
            }
            let cmd = routine::delegated(st, &t, &it).context("Only the owner can answer this request")?;
            projects::command(st, &t.id, Cmd::Answer { item_id: it.id.clone(), allow, remember: false, route: routine::Route::Coordinator }).await?;
            let why = args["reason"].as_str().map(str::trim).filter(|r| !r.is_empty()).map(|r| format!(": {r}")).unwrap_or_default();
            projects::note(st, &sink, &t.id, &format!("The coordinator {} `{cmd}`{why}", if allow { "allowed" } else { "denied" }));
            Ok(format!("{} thread {}'s request.", if allow { "Allowed" } else { "Denied" }, t.number))
        }
        "github_pr_view" => crate::github::pr_view(st, read_repo()?, &args["pr"]).await,
        "github_pr_checks" => crate::github::pr_checks(st, read_repo()?, &args["pr"]).await,
        "github_actions_runs" => crate::github::actions_runs(st, read_repo()?, args).await,
        "github_actions_logs" => crate::github::actions_logs(st, read_repo()?, args).await,
        "github_releases_list" => crate::github::releases(st, read_repo()?, args["limit"].as_i64().unwrap_or(20)).await,
        "github_issue_list" => {
            let repo = read_repo()?;
            let l = crate::github::issues(st, repo, args["search"].as_str()).await?;
            let rows: Vec<Value> = l.iter().map(|i| json!({"number": i.number, "title": i.title, "labels": i.labels, "assignees": i.assignees})).collect();
            Ok(serde_json::to_string_pretty(&rows)?)
        }
        "github_issue_view" => {
            let repo = read_repo()?;
            let i = crate::github::issue(st, repo, args["number"].as_i64().context("`number` is required")?).await?;
            Ok(serde_json::to_string_pretty(&i)?)
        }
        "github_issue_update" => {
            let project = st.store.project(&g.project_id)?;
            let repo = project.github_repo.as_deref().context("No project repository")?;
            let n = args["number"].as_i64().context("`number` is required")?;
            let ch: crate::github::IssueChange = serde_json::from_value(args.clone())?;
            let ch = ch.normalized()?;
            if !ask_allow(st, g, &format!("Update {repo}? {}", ch.describe(n))).await? {
                return Ok("The user declined this change; nothing was changed on GitHub.".into());
            }
            crate::github::update_issue(st, repo, n, &ch, || {
                crate::github::check_issue_target(st, &project, Some(g))
            }).await?;
            Ok(format!("Done: {}", ch.describe(n)))
        }
        "github_issue_create" => {
            let project = st.store.project(&g.project_id)?;
            let repo = project.github_repo.as_deref().context("No project repository")?;
            let title = s(args, "title")?;
            let status = args["status"].as_str().filter(|x| !x.is_empty());
            let destination = project.board.as_ref().map(|b| format!(" and add to board {b} ({})", status.unwrap_or("default status"))).unwrap_or_default();
            let body = args["body"].as_str().unwrap_or("");
            let what = format!("Create issue {title:?} in {repo}{destination} with body {body:?}?");
            if !ask_allow(st, g, &what).await? {
                return Ok("The user declined; no issue was created.".into());
            }
            let url = crate::github::board::create_project_issue(st, &project, title, body, status, || {
                if !st.grants.active(g) || !routine::current(st, &g.thread_id, &g.policy) {
                    bail!("Session expired during issue creation");
                }
                Ok(())
            }).await?;
            Ok(format!("Created {url}"))
        }
        "board_list" => {
            let key = board_key.context("No board")?;
            let b = board_of(st, &key, false).await?;
            if !st.grants.active(g) || !routine::current(st, &g.thread_id, &g.policy)
                || !st.settings().github_enabled || !routine::permits(st, &st.store.thread(&g.thread_id)?,
                    routine::Request::Github { tool: name, repo: &key.board }) {
                bail!("Board authorization expired during read");
            }
            key.current(&st.store.conn())?;
            let only = args["status"].as_str();
            let cards: Vec<Value> = b.cards.iter().filter(|c| only.is_none_or(|o| c.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(o)))).map(|c| json!({"number": c.number, "title": c.title, "status": c.status, "assignees": c.assignees, "labels": c.labels, "repo": c.repo})).collect();
            Ok(serde_json::to_string_pretty(&json!({"board": b.title, "columns": b.columns.iter().map(|c| &c.name).collect::<Vec<_>>(), "cards": cards}))?)
        }
        "board_set_status" => {
            let n = args["number"].as_i64().context("`number` is required")?;
            let status = s(args, "status")?;
            let key = board_key.context("No board")?;
            let repo = repo_of(st, g)?;
            let b = initial_board(st, g, &key, board_of(st, &key, false)).await?;
            let card = b.issue_card(&repo, n)?;
            if !confirm(st, g, &format!("Move {repo}#{n} “{}” to {status} on board {}", card.title, key.board)).await? {
                return Ok("The user declined; the card wasn't moved.".into());
            }
            finish_board_move(st, g, &key, &repo, &b, n, status, board_of(st, &key, true)).await?;
            let _ = board_of(st, &key, true).await;
            Ok(format!("Moved #{n} to {status}."))
        }
        "create_artifact" => {
            let (backend, label) = author(st, g);
            let kind = s(args, "kind")?;
            let a = st.artifacts().create(
                NewArtifact {
                    project_id: Some(&g.project_id),
                    title: s(args, "title")?,
                    kind,
                    lang: args["lang"].as_str().filter(|l| !l.is_empty()),
                    source_kind: "thread",
                    source_id: Some(&g.thread_id),
                    chat_id: None,
                    author_backend: Some(&backend),
                    author_label: &label,
                },
                args["content"].as_str().context("`content` is required")?,
            )?;
            sink("artifact-changed", json!({"id": a.id, "project_id": g.project_id}));
            Ok(json!({"id": a.id, "version": 1}).to_string())
        }
        "update_artifact" => {
            let id = s(args, "id")?;
            let a = st.artifacts().get(id)?;
            if a.project_id.as_deref() != Some(&g.project_id) {
                bail!("No artifact {id:?} in this project");
            }
            let (_, label) = author(st, g);
            let n = st.artifacts().add_version(id, args["content"].as_str().context("`content` is required")?, args["note"].as_str(), Some(&label))?;
            sink("artifact-changed", json!({"id": id, "project_id": g.project_id}));
            Ok(json!({"id": id, "version": n}).to_string())
        }
        "list_artifacts" => {
            let l: Vec<Value> = st.artifacts().list(Some(&g.project_id))?.into_iter().map(|a| json!({"id": a.id, "title": a.title, "kind": a.kind, "latest": a.latest, "author": a.author_label})).collect();
            Ok(serde_json::to_string_pretty(&l)?)
        }
        "read_artifact" => {
            let id = s(args, "id")?;
            let a = st.artifacts().get(id)?;
            if a.project_id.as_deref() != Some(&g.project_id) {
                bail!("No artifact {id:?} in this project");
            }
            st.artifacts().read(id, args["version"].as_i64().unwrap_or(a.latest))
        }
        "list_files" => {
            let l = files::list(&files::dir(&st.paths.data, &g.project_id))?;
            Ok(serde_json::to_string_pretty(&l)?)
        }
        "read_file" => {
            let p = files::path_of(&files::dir(&st.paths.data, &g.project_id), s(args, "name")?)?;
            let bytes = std::fs::read(p)?;
            if bytes.len() > 400_000 {
                bail!("That file is too large to read here ({} bytes)", bytes.len());
            }
            match String::from_utf8(bytes) {
                Ok(t) => Ok(t),
                Err(_) => bail!("That file isn't text"),
            }
        }
        _ => bail!("unknown tool {name:?}"),
    }
}

fn repo_of(st: &AppState, g: &Grant) -> Result<String> {
    st.store.project(&g.project_id)?.github_repo.context("This project has no GitHub repo set (Project → Settings)")
}

async fn initial_board(st: &AppState, g: &Grant, key: &crate::store::BoardKey,
    refresh: impl std::future::Future<Output = Result<crate::github::board::Board>>,
) -> Result<crate::github::board::Board> {
    let board = refresh.await?;
    decision_write(st, g, || {
        if !st.settings().github_enabled || key.project != g.project_id {
            bail!("The board is no longer available");
        }
        key.current(&st.store.conn())?;
        Ok(board)
    })
}

/// Confirmation applies only to the original session, board and issue. The
/// refresh may outlive the worker or a grant, so check again after it resolves.
async fn finish_board_move(
    st: &AppState, g: &Grant, key: &crate::store::BoardKey, repo: &str,
    original: &crate::github::board::Board, number: i64, status: &str,
    refresh: impl std::future::Future<Output = Result<crate::github::board::Board>>,
) -> Result<()> {
    let fresh = refresh.await?;
    let card = fresh.issue_card(repo, number)?;
    if fresh.project_id != original.project_id || card.id != original.issue_card(repo, number)?.id || repo_of(st, g)? != repo {
        bail!("The board or issue changed during confirmation");
    }
    key.current(&st.store.conn())?;
    let caller = st.store.thread(&g.thread_id)?;
    if g.owner != Owner::Coordinator || caller.kind != "coordinator" || caller.project_id != g.project_id
        || key.project != g.project_id || !st.settings().github_enabled
        || !routine::current(st, &g.thread_id, &g.policy) || !st.grants.active(g) {
        bail!("Board authorization expired during refresh");
    }
    crate::github::board::set_status(st, &fresh, &card.id, status).await
}

async fn board_of(st: &AppState, key: &crate::store::BoardKey, refresh: bool) -> Result<crate::github::board::Board> {
    if !refresh {
        if let Some(b) = crate::github::board::cached(st, key)? {
            if crate::store::now_ms() - b.fetched_at < 120_000 {
                return Ok(b);
            }
        }
    }
    crate::github::board::fetch(st, key).await
}

/// Ask the user to allow a GitHub change the coordinator wants to make.
/// Always ask (setup changes), whatever the GitHub confirmation setting says.
async fn ask_allow(st: &Arc<AppState>, g: &Grant, question: &str) -> Result<bool> {
    let a = ask_user(st, g, &json!({"question": question, "options": ["Allow", "Deny"], "recommended": 0})).await?;
    Ok(a == "The user answered: Allow")
}

async fn confirm(st: &Arc<AppState>, g: &Grant, what: &str) -> Result<bool> {
    if !st.settings().github_confirm_writes && !routine::scoped(st, &g.project_id) {
        return Ok(true);
    }
    let (_, who) = author(st, g);
    let a = ask_user(st, g, &json!({"question": format!("{who} wants to change GitHub. {what}"), "options": ["Allow", "Deny"], "recommended": 0})).await?;
    Ok(a == "The user answered: Allow")
}

fn review_question(question: &str) -> Result<&str> {
    if question.chars().count() > 2000 {
        bail!("The complete request exceeds 2,000 characters. Shorten it or split it for owner review.");
    }
    Ok(question)
}

async fn ask_user(st: &Arc<AppState>, g: &Grant, args: &Value) -> Result<String> {
    let question = review_question(s(args, "question")?)?;
    let options: Vec<String> = args["options"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.chars().take(300).collect())).collect()).unwrap_or_default();
    if options.len() == 1 || options.len() > 4 {
        bail!("Give 2 to 4 options, or none for a free answer");
    }
    let recommended = args["recommended"].as_i64().filter(|r| (*r as usize) < options.len());
    let (_, label) = author(st, g);
    wait_decision(st, g, question, || st.store.add_decision(&g.project_id, &g.thread_id, &label, question, &options, recommended)).await
}

fn decision_write<T>(st: &AppState, g: &Grant, write: impl FnOnce() -> Result<T>) -> Result<T> {
    routine::with_current(st, &g.thread_id, &g.policy, || st.grants.with_active(g, write))
}

/// Do not hold session or policy locks over Git/gh. Only a successful guarded
/// insert may produce timeline, knowledge or coordinator notifications.
async fn record_after_lookup(
    st: &AppState, g: &Grant, reviewer: &Thread, target: &Thread,
    expected: &str, passed: bool, summary: &str,
    lookup: impl std::future::Future<Output = Result<String>>,
) -> Result<(crate::store::Item, String)> {
    let revision = st.store.project(&g.project_id)?.updated_at;
    let commit = lookup.await?;
    let item = decision_write(st, g, || {
        if reviewer.id != g.thread_id || reviewer.project_id != g.project_id || target.project_id != g.project_id
            || !matches!((g.owner, reviewer.kind.as_str()), (Owner::Reviewer, "reviewer") | (Owner::Worker, "worker")) {
            bail!("This session cannot review the worker");
        }
        council_permissions::publication::verify_review(Some(expected), &commit)?;
        let by = if g.owner == Owner::Reviewer { "Reviewer".to_string() }
            else { format!("Thread {}: {}", reviewer.number, reviewer.title) };
        let data = json!({"passed": passed, "commit": commit, "expected_sha": expected,
            "by_thread": reviewer.id, "by_backend": reviewer.backend, "branch": target.branch});
        st.store.insert_review(reviewer, target, revision, &by, summary, &data, passed)
    })?;
    Ok((item, commit))
}

/// Acquire the waiter map before creating the card. An outstanding read or lock
/// wait must never give a retired session a chance to update its replacement.
async fn wait_decision(st: &Arc<AppState>, g: &Grant, question: &str,
    create: impl FnOnce() -> Result<crate::store::Decision>) -> Result<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut waiters = st.decision_waiters.lock().await;
    let (d, before) = decision_write(st, g, || {
        let t = st.store.thread(&g.thread_id)?;
        if t.project_id != g.project_id || !matches!(t.status.as_str(), "starting" | "working" | "idle") {
            bail!("The requesting session is no longer available");
        }
        let d = create()?;
        st.store.set_thread_status(&g.thread_id, "waiting_for_you", None)?;
        Ok((d, t.status))
    })?;
    waiters.insert(d.id.clone(), tx);
    drop(waiters);
    let sink = st.sink();
    emit(&sink, &g.thread_id, "status", json!({"status": "waiting_for_you"}));
    projects::status_changed(st, &g.thread_id, &before, "waiting_for_you");
    sink("decision", json!({"decision": d}));
    projects::coordinator::notify_desktop(st, if d.signoff_for.is_some() { "Council needs your visual sign-off" } else { "Council needs a decision" }, question);
    let answer = tokio::time::timeout(ASK_WAIT, rx).await;
    st.decision_waiters.lock().await.remove(&d.id);
    decision_write(st, g, || {
        let n = st.store.conn().execute(
            "UPDATE threads SET status='working', updated_at=?1 WHERE id=?2 AND status='waiting_for_you'",
            rusqlite::params![crate::store::now_ms(), g.thread_id])?;
        if n != 1 { bail!("The requesting session is no longer waiting"); }
        Ok(())
    })?;
    emit(&sink, &g.thread_id, "status", json!({"status": "working"}));
    projects::status_changed(st, &g.thread_id, "waiting_for_you", "working");
    match answer {
        Ok(Ok(a)) => Ok(format!("The user answered: {a}")),
        _ => Ok("The user hasn't answered yet. Their answer will be sent to you as a message when they reply. Stop here and wait for it.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_schema_requires_the_snapshot_from_each_reviewer() {
        for owner in [Owner::Worker, Owner::Reviewer] {
            let tool = list(owner).into_iter().find(|t| t["name"] == "record_review").unwrap();
            let schema = &tool["inputSchema"];
            assert!(schema["required"].as_array().unwrap().iter().any(|key| key == "expected_sha"));
            assert_eq!(schema["properties"]["expected_sha"]["pattern"], "^[a-f0-9]{40}$");
        }
    }

    #[test]
    fn review_limit_counts_the_complete_question() {
        let full = "界".repeat(2000);
        assert_eq!(review_question(&full).unwrap(), full);
        assert!(review_question(&format!("{full}!")).is_err());
    }

    #[test]
    fn tool_sets_per_owner() {
        let names = |o| list(o).into_iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let c = names(Owner::Coordinator);
        for n in ["spawn_worker", "list_workers", "read_worker", "message_worker", "stop_worker", "ask_user", "create_artifact", "update_artifact", "list_artifacts", "read_artifact", "list_files", "read_file"] {
            assert!(c.contains(&n.to_string()), "coordinator lacks {n}");
        }
        let w = names(Owner::Worker);
        assert!(c.contains(&"open_pr".into()) && !w.contains(&"open_pr".into()));
        for n in ["spawn_worker", "message_worker", "stop_worker", "list_workers", "read_worker", "github_issue_update", "board_set_status"] {
            assert!(!w.contains(&n.to_string()), "worker must not have {n}");
        }
        assert!(w.contains(&"ask_user".to_string()) && w.contains(&"create_artifact".to_string()));
        let r = names(Owner::Reviewer);
        assert!(r.contains(&"read_worker".to_string()) && !r.contains(&"spawn_worker".to_string()) && !r.contains(&"message_worker".to_string()));
        for t in list(Owner::Coordinator) {
            assert_eq!(t["inputSchema"]["type"], "object");
        }
    }
}

#[cfg(test)]
mod github_tool_tests {
    use super::*;
    use crate::store::ProjectInput;

    async fn answer_next(st: Arc<AppState>, project_id: String, answer: &'static str) {
        for _ in 0..200 {
            if let Some(d) = st.store.decisions(&project_id).unwrap().into_iter().find(|d| d.answer.is_none()) {
                crate::projects::coordinator::answer_decision(st.clone(), st.sink(), &d.id, answer).await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no question asked");
    }

    #[tokio::test]
    async fn delayed_review_cannot_outlive_session_policy_or_target() {
        let _one = crate::github::fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let scoped = ["revoke", "replace", "expiry", "policy", "grant", "stopped", "stop", "branch", "sha", "pass", "fail"];
        let legacy = ["stop", "policy", "pass"];
        for (kind, grants, change) in scoped.map(|c| ("reviewer", true, c)).into_iter()
            .chain(legacy.map(|c| ("reviewer", false, c)))
            .chain(legacy.map(|c| ("worker", false, c)))
        {
            let start = crate::store::now_ms();
            routine::STAMP_TIME.scope(std::cell::Cell::new(start), async {
                let dir = tempfile::tempdir().unwrap();
                let (st, log) = crate::github::fake_gh_tests::state_with_fake_gh(dir.path());
                let p = st.store.create_project(&ProjectInput {
                    name: "Fixture".into(), short: "fx".into(), github_repo: Some("X/H".into()), ..Default::default()
                }).unwrap();
                let r = st.store.create_thread_kind(&p.id, "Reviewer", "-", "claude", "a", None, "read_only", "user", kind).unwrap();
                st.store.set_thread_worktree(&r.id, "/fixture", None, None).unwrap();
                let r = st.store.thread(&r.id).unwrap();
                let t = st.store.create_thread(&p.id, "Work", "-", "codex", "b", None, "edit_in_worktree", "user").unwrap();
                st.store.set_thread_cloud(&t.id, None, "topic", "main").unwrap();
                st.store.set_thread_status(&t.id, "stopped", None).unwrap();
                let t = st.store.thread(&t.id).unwrap();
                let expiry = start + 600_000;
                if grants {
                    routine::save(&st, vec![], vec![routine::Grant {
                        scope: routine::scope(&r).unwrap(), tool: "github_issue_list".into(),
                        operation: council_permissions::Operation::Github, target: "X/H".into(),
                        persistent: false, expires_ms: Some(expiry), revoked: false, argv: vec![],
                    }]).unwrap();
                }
                let owner = if kind == "worker" { Owner::Worker } else { Owner::Reviewer };
                let g = Grant { session: "first".into(), thread_id: r.id.clone(), owner,
                    policy: routine::stamp(&st, &r).unwrap(), project_id: p.id.clone() };
                let token = st.grants.issue(g.clone());
                // Keep cleanup pending until the review has returned. No terminal
                // status or process-exit callback can mask a delayed revocation.
                let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
                st.workers.lock().await.insert(r.id.clone(), tx);
                let (started, waiting) = tokio::sync::oneshot::channel();
                let (release, resume) = tokio::sync::oneshot::channel();
                let lookup = async {
                    let result = projects::current_head(&st, &t).await;
                    started.send(()).unwrap();
                    resume.await.unwrap();
                    result
                };
                let expected = if change == "sha" { "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
                    else { "0123456789012345678901234567890123456789" };
                let review = record_after_lookup(&st, &g, &r, &t, expected, change != "fail", "Checked", lookup);
                let retire = async {
                    waiting.await.unwrap();
                    assert!(st.grants.active(&g) && routine::current(&st, &r.id, &g.policy));
                    match change {
                        "revoke" => st.grants.revoke_thread(&r.id),
                        "replace" => {
                            let new = st.grants.issue(Grant { session: "second".into(), ..g.clone() });
                            assert!(st.grants.get(&token).is_none() && st.grants.get(&new).is_some());
                        }
                        "expiry" => routine::STAMP_TIME.with(|clock| clock.set(expiry)),
                        "policy" => {
                            st.settings.write().unwrap().reviewer_rules.push_str("changed");
                            assert!(st.grants.active(&g));
                            assert!(!routine::current(&st, &r.id, &g.policy), "{kind}, grants={grants}");
                        }
                        "grant" => routine::invalidate(&st, Some(&p.id)).unwrap(),
                        "stop" => {
                            projects::stop(&st, &r.id).await.unwrap();
                            assert!(matches!(commands.try_recv(), Ok(projects::worker::Cmd::Stop)));
                            assert!(!st.grants.active(&g));
                            assert!(routine::current(&st, &r.id, &g.policy));
                        }
                        "stopped" => st.store.set_thread_status(&r.id, "stopped", None).unwrap(),
                        "branch" => st.store.set_thread_cloud(&t.id, None, "other", "main").unwrap(),
                        _ => {}
                    }
                    release.send(()).unwrap();
                };
                let (result, _) = tokio::join!(review, retire);
                if change == "stop" {
                    assert!(st.workers.lock().await.contains_key(&r.id));
                    assert_eq!(st.store.thread(&r.id).unwrap().status, "starting");
                }
                assert!(std::fs::read_to_string(log).unwrap().contains("repos/X/H/branches/topic"));
                let rows = st.store.items(&t.id, None).unwrap();
                if matches!(change, "pass" | "fail") {
                    let (item, sha) = result.unwrap();
                    assert_eq!(rows, [item]);
                    assert_eq!(sha, expected);
                    assert_eq!(rows[0].status.as_deref(), Some(if change == "pass" { "passed" } else { "failed" }));
                    assert_eq!(rows[0].data.as_ref().unwrap()["expected_sha"], expected);
                } else {
                    assert!(result.is_err() && rows.is_empty(), "{change}: {rows:?}");
                }
            }).await;
        }
    }

    #[tokio::test]
    async fn denied_indirect_claim_never_launches_or_writes() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::settings::Settings::default();
        settings.github_enabled = true;
        settings.github_confirm_writes = false;
        settings.notifications = false;
        settings.gh_path = dir.path().join("no-gh").display().to_string();
        let st = Arc::new(AppState::new(crate::paths::Paths::under(dir.path()), crate::store::Store::in_memory().unwrap(), settings));
        st.store.add_account(crate::backends::BackendKind::Codex, "Fake", None).unwrap();
        let p = st.store.create_project(&ProjectInput { name: "Fixture".into(), short: "fx".into(), github_repo: Some("X/H".into()), ..Default::default() }).unwrap();
        let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        let g = Grant { policy: routine::stamp(&st, &c).unwrap(), session: "claim".into(), owner: Owner::Coordinator, project_id: p.id.clone(), thread_id: c.id.clone() };
        st.grants.issue(g.clone());
        for cloud in [false, true] {
            let h = tokio::spawn(answer_next(st.clone(), p.id.clone(), "Deny"));
            let error = call(&st, &g, "spawn_worker", &json!({"title":"Issue","task":"check","issue":123,"backend":"codex","cloud":cloud})).await.unwrap_err();
            assert!(error.to_string().contains("did not approve"), "{error}");
            h.await.unwrap();
            assert_eq!(st.store.threads(Some(&p.id)).unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn board_move_rechecks_session_and_policy_after_refresh() {
        let _one = crate::github::fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        for transition in ["session", "grant", "policy", "initial-stop", "initial-replace", "initial-policy"] {
            let dir = tempfile::tempdir().unwrap();
            let (st, log) = crate::github::fake_gh_tests::state_with_fake_gh(dir.path());
            let p = st.store.create_project(&ProjectInput {
                name: "Test".into(), short: "fx".into(), github_repo: Some("X/H".into()), board: Some("X/1".into()), ..Default::default()
            }).unwrap();
            let scope = routine::coordinator_scope(&st, &p).unwrap();
            let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
            st.store.set_thread_worktree(&c.id, &scope.workspace, None, None).unwrap();
            let grant = routine::Grant {
                scope, tool: "board_list".into(), operation: council_permissions::Operation::Github,
                target: "X/1".into(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
            };
            routine::save(&st, vec![], vec![grant]).unwrap();
            let g = Grant {
                policy: routine::stamp(&st, &st.store.thread(&c.id).unwrap()).unwrap(), session: "original".into(),
                owner: Owner::Coordinator, project_id: p.id.clone(), thread_id: c.id.clone(),
            };
            st.grants.issue(g.clone());
            let key = crate::github::board::key(&st, &p.id).unwrap();
            let board = board_of(&st, &key, true).await.unwrap();
            assert!(routine::current(&st, &c.id, &g.policy) && st.grants.active(&g));
            let (started, waiting) = tokio::sync::oneshot::channel();
            let (complete, resume) = tokio::sync::oneshot::channel();
            let refresh = async {
                started.send(()).unwrap();
                resume.await.unwrap();
                Ok(board.clone())
            };
            if transition.starts_with("initial-") {
                let st = Arc::new(st);
                let pending = async {
                    initial_board(&st, &g, &key, refresh).await?;
                    confirm(&st, &g, "Move issue").await
                };
                let change = async {
                    waiting.await.unwrap();
                    if transition == "initial-policy" {
                        routine::invalidate(&st, Some(&p.id)).unwrap();
                    } else {
                        st.grants.revoke_thread(&c.id);
                        if transition == "initial-replace" {
                            st.grants.issue(Grant { session: "replacement".into(), ..g.clone() });
                        }
                    }
                    let status = if transition == "initial-stop" { "stopped" } else { "working" };
                    st.store.set_thread_status(&c.id, status, None).unwrap();
                    complete.send(()).unwrap();
                    status
                };
                let (result, status) = tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(pending, change) }).await.unwrap();
                assert!(result.is_err());
                assert_eq!(st.store.thread(&c.id).unwrap().status, status);
                assert!(st.store.decisions(&p.id).unwrap().is_empty());
                assert!(st.decision_waiters.lock().await.is_empty());
                assert!(!std::fs::read_to_string(log).unwrap().contains("item-edit"));
                continue;
            }
            let pending = finish_board_move(&st, &g, &key, "X/H", &board, 5671, "In Progress", refresh);
            let change = async {
                waiting.await.unwrap();
                match transition {
                    "session" => {
                        st.grants.revoke_thread(&c.id);
                        st.grants.issue(Grant { session: "replacement".into(), ..g.clone() });
                    }
                    "grant" => routine::invalidate(&st, Some(&p.id)).unwrap(),
                    _ => st.settings.write().unwrap().worker_rules.push_str("changed"),
                }
                complete.send(()).unwrap();
            };
            let (result, _) = tokio::join!(pending, change);
            assert!(result.unwrap_err().to_string().contains("authorization expired"), "{transition}");
            assert!(!std::fs::read_to_string(log).unwrap().contains("item-edit"));
        }
    }

    #[tokio::test]
    async fn invalid_issue_writes_never_prompt_or_dispatch_and_long_comments_are_complete() {
        let _one = crate::github::fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (st, log) = crate::github::fake_gh_tests::state_with_fake_gh(dir.path());
        let st = Arc::new(st);
        {
            let mut settings = st.settings.write().unwrap();
            settings.github_confirm_writes = false;
            settings.notifications = false;
        }
        let p = st.store.create_project(&ProjectInput {
            name: "Fixture".into(), short: "fx".into(), github_repo: Some("X/H".into()), ..Default::default()
        }).unwrap();
        let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        let g = Grant { policy: routine::stamp(&st, &c).unwrap(), session: "review".into(),
            owner: Owner::Coordinator, project_id: p.id.clone(), thread_id: c.id.clone() };
        st.grants.issue(g.clone());
        for (tool, args) in [
            ("github_issue_update", json!({"number":1,"add_labels":["safe","bug, ClEaReD"],"close":true})),
            ("github_issue_update", json!({"number":1,"comment":"x".repeat(1999),"close":true})),
            ("github_issue_create", json!({"title":"Title","body":"x".repeat(2000)})),
        ] {
            let result = tokio::time::timeout(Duration::from_secs(2), call(&st, &g, tool, &args)).await.unwrap();
            assert!(result.is_err());
        }
        assert!(st.store.decisions(&p.id).unwrap().is_empty());
        assert!(!log.exists());

        let comment = format!("{} last words", "x".repeat(360));
        let args = json!({"number":1, "comment":comment, "close":true});
        let answer = async {
            let d = st.store.open_decisions().unwrap().pop().unwrap();
            assert!(d.question.contains(&comment) && d.question.ends_with("close it"));
            projects::coordinator::answer_decision(st.clone(), st.sink(), &d.id, "Deny").await.unwrap();
        };
        let (result, _) = tokio::join!(biased; call(&st, &g, "github_issue_update", &args), answer);
        assert!(result.unwrap().contains("declined"));
        assert!(!log.exists());
    }

    #[tokio::test]
    async fn coordinator_github_changes_need_the_users_ok() {
        let _one = crate::github::fake_gh_tests::FAKE_GH.lock().unwrap_or_else(|p| p.into_inner());
        let t = tempfile::tempdir().unwrap();
        let (st, log) = crate::github::fake_gh_tests::state_with_fake_gh(t.path());
        let st = Arc::new(st);
        let p = st.store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), instructions: String::new(), repo_path: None, base_branch: None, github_repo: Some("X/H".into()), coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: Some("X/1".into()) }).unwrap();
        let c = st.store.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        let mut g = Grant { policy: String::new(), session: "fixture".into(), owner: Owner::Coordinator, project_id: p.id.clone(), thread_id: c.id.clone() };

        let workspace = routine::coordinator_scope(&st, &p).unwrap().workspace;
        st.store.set_thread_worktree(&c.id, &workspace, None, None).unwrap();
        assert!(call(&st, &g, "github_issue_list", &json!({})).await.is_err());
        let scope = routine::scope(&st.store.thread(&c.id).unwrap()).unwrap();
        let grants = ["github_issue_list", "board_list"].into_iter().map(|tool| routine::Grant {
            scope: scope.clone(), tool: tool.into(), operation: council_permissions::Operation::Github,
            target: (if tool == "board_list" { "X/1" } else { "X/H" }).into(), argv: vec![], persistent: true, expires_ms: None, revoked: false,
        }).collect();
        let grants: Vec<routine::Grant> = grants;
        routine::save(&st, vec![], grants.clone()).unwrap();
        assert!(routine::save(&st, vec![], vec![]).is_err(), "reject stale tabs");
        g.policy = routine::stamp(&st, &st.store.thread(&c.id).unwrap()).unwrap();
        st.grants.issue(g.clone());
        let out = call(&st, &g, "github_issue_list", &json!({})).await.unwrap();
        assert!(out.contains("Weapon grip"));
        let out = call(&st, &g, "board_list", &json!({"status": "Todo"})).await.unwrap();
        assert!(out.contains("5671"));

        let mut revoked = grants.clone();
        revoked[0].revoked = true;
        routine::save(&st, grants.clone(), revoked.clone()).unwrap();
        assert!(call(&st, &g, "github_issue_list", &json!({})).await.is_err());
        assert!(routine::save(&st, revoked, grants).is_err(), "revocations cannot be undone");

        g.policy = routine::stamp(&st, &st.store.thread(&c.id).unwrap()).unwrap();
        st.grants.issue(g.clone());
        // Denied: nothing is sent to GitHub.
        let (st2, pid) = (st.clone(), p.id.clone());
        let h = tokio::spawn(async move { answer_next(st2, pid, "Deny").await });
        let out = call(&st, &g, "github_issue_update", &json!({"number": 5671, "add_labels": ["art"]})).await.unwrap();
        h.await.unwrap();
        assert!(out.contains("declined"));
        assert!(!std::fs::read_to_string(&log).unwrap().contains("--add-label|art"));

        // Allowed: it happens.
        let (st2, pid) = (st.clone(), p.id.clone());
        let h = tokio::spawn(async move { answer_next(st2, pid, "Allow").await });
        let out = call(&st, &g, "board_set_status", &json!({"number": 5671, "status": "In Progress"})).await.unwrap();
        h.await.unwrap();
        assert!(out.contains("Moved #5671"), "{out}");
        let moves = std::fs::read_to_string(&log).unwrap();
        assert!(moves.contains("--single-select-option-id|o2"));
        assert!(moves.contains("--id|PVTI_a|--project-id|PVT_1"));

        // Never `cleared`, whatever the user says.
        st.settings.write().unwrap().github_confirm_writes = false;
        let e = call(&st, &g, "github_issue_update", &json!({"number": 5671, "add_labels": ["cleared"]})).await.unwrap_err();
        assert!(e.to_string().contains("never adds"));
    }
}
