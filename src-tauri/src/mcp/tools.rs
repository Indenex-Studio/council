//! The tools themselves. Every argument is checked; every id must belong to the caller's project.

use super::{Grant, Owner};
use crate::artifacts::NewArtifact;
use crate::projects::{self, files, worker::emit};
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
                "permission_profile": {"type": "string", "enum": ["read_only", "edit_in_worktree", "edit_and_push"]}
            }),
            &["title", "task"],
        ));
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
    let sink = st.sink();
    match name {
        "spawn_worker" => {
            let backend = args["backend"].as_str().unwrap_or("claude");
            if !["claude", "codex"].contains(&backend) {
                bail!("backend must be claude or codex");
            }
            let project = st.store.project(&g.project_id)?;
            let account = projects::coordinator::pick_account(st, &project, backend, args["account"].as_str())?;
            let profile = args["permission_profile"].as_str().unwrap_or("edit_in_worktree").to_string();
            let issue = args["issue"].as_i64();
            let t = projects::start_thread(
                st.clone(),
                sink,
                projects::NewThread { project_id: g.project_id.clone(), title: s(args, "title")?.into(), task: s(args, "task")?.into(), account_id: account.id.clone(), profile, model: None, created_by: "coordinator".into(), issue },
            )
            .await?;
            Ok(json!({"id": t.id, "number": t.number, "status": t.status, "branch": t.branch, "account": account.name}).to_string())
        }
        "list_workers" => {
            let rows: Vec<Value> = st
                .store
                .threads(Some(&g.project_id))?
                .into_iter()
                .filter(|t| t.kind == "worker")
                .map(|t| json!({"id": t.id, "number": t.number, "title": t.title, "status": t.status, "backend": t.backend, "last_activity": t.last_activity, "branch": t.branch, "issue": t.issue}))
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
            Ok(format!("Sent to thread {} ({}).", t.number, t.title))
        }
        "stop_worker" => {
            let t = worker_of(st, g, s(args, "id")?)?;
            projects::stop(st, &t.id).await?;
            Ok(format!("Stopped thread {} ({}). It can be resumed.", t.number, t.title))
        }
        "ask_user" => ask_user(st, g, args).await,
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

async fn ask_user(st: &Arc<AppState>, g: &Grant, args: &Value) -> Result<String> {
    let question = s(args, "question")?.chars().take(2000).collect::<String>();
    let options: Vec<String> = args["options"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.chars().take(300).collect())).collect()).unwrap_or_default();
    if options.len() == 1 || options.len() > 4 {
        bail!("Give 2 to 4 options, or none for a free answer");
    }
    let recommended = args["recommended"].as_i64().filter(|r| (*r as usize) < options.len());
    let (_, label) = author(st, g);
    let d = st.store.add_decision(&g.project_id, &g.thread_id, &label, &question, &options, recommended)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    st.decision_waiters.lock().await.insert(d.id.clone(), tx);
    let sink = st.sink();
    let before = st.store.thread(&g.thread_id).map(|t| t.status).unwrap_or_default();
    let _ = st.store.set_thread_status(&g.thread_id, "waiting_for_you", None);
    emit(&sink, &g.thread_id, "status", json!({"status": "waiting_for_you"}));
    projects::status_changed(st, &g.thread_id, &before, "waiting_for_you");
    sink("decision", json!({"decision": d}));
    projects::coordinator::notify_desktop(st, "Council needs a decision", &question);
    let answer = tokio::time::timeout(ASK_WAIT, rx).await;
    st.decision_waiters.lock().await.remove(&d.id);
    let _ = st.store.set_thread_status(&g.thread_id, "working", None);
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
    fn tool_sets_per_owner() {
        let names = |o| list(o).into_iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let c = names(Owner::Coordinator);
        for n in ["spawn_worker", "list_workers", "read_worker", "message_worker", "stop_worker", "ask_user", "create_artifact", "update_artifact", "list_artifacts", "read_artifact", "list_files", "read_file"] {
            assert!(c.contains(&n.to_string()), "coordinator lacks {n}");
        }
        let w = names(Owner::Worker);
        for n in ["spawn_worker", "message_worker", "stop_worker", "list_workers", "read_worker"] {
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
