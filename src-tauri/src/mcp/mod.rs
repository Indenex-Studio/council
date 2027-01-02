//! Council's MCP tools for coordinators and workers.
//!
//! ```text
//! CLI ──stdio MCP──▶ council mcp ──Unix socket (0600)──▶ this server ──▶ tools.rs
//! ```
//! Each coordinator/worker session gets a random token bound to its thread; the token decides which
//! tools exist for it and which project it can touch. Unknown tokens get nothing.

pub mod helper;
pub mod tools;
pub(crate) mod worker_list;
pub mod setup;

use crate::backends::McpLaunch;
use crate::state::AppState;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Coordinator,
    Reviewer,
    Worker,
    /// A local worker that runs one deliverable through cloud workers (`projects::leads`).
    Lead,
    /// The Council assistant, which reads every project (`assistant`).
    Assistant,
    /// The coordinator's regular check, a short session of its own (`projects::rounds`).
    Check,
}

#[derive(Debug, Clone)]
pub struct Grant {
    pub owner: Owner,
    pub project_id: String,
    pub thread_id: String,
}

#[derive(Default)]
pub struct Grants(Mutex<HashMap<String, Grant>>);

impl Grants {
    pub fn issue(&self, g: Grant) -> String {
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        self.0.lock().unwrap_or_else(|p| p.into_inner()).insert(token.clone(), g);
        token
    }
    pub fn get(&self, token: &str) -> Option<Grant> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).get(token).cloned()
    }
    /// Revoke one session's token.
    pub fn revoke(&self, token: &str) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).remove(token);
    }
    #[cfg(test)]
    pub fn has_thread(&self, id: &str) -> bool {
        self.0.lock().unwrap().values().any(|g| g.thread_id == id)
    }
    /// Revoke every token of a session that ended.
    /// A regular check acts in the coordinator's name, but doesn't end with its process.
    pub fn revoke_thread(&self, thread_id: &str) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).retain(|_, g| g.thread_id != thread_id || g.owner == Owner::Check);
    }
}

pub fn socket_path(st: &AppState) -> std::path::PathBuf {
    st.paths.runtime.join("mcp.sock")
}

/// How a CLI should start the helper for this thread, or None when the helper isn't available (tests
/// without the binary).
pub fn launch_for(st: &AppState, owner: Owner, project_id: &str, thread_id: &str) -> Option<McpLaunch> {
    let exe = st.mcp_helper.clone()?;
    let token = st.grants.issue(Grant { owner, project_id: project_id.into(), thread_id: thread_id.into() });
    Some(McpLaunch {
        command: exe,
        args: vec!["mcp".into()],
        env: vec![("COUNCIL_SOCKET".into(), socket_path(st).to_string_lossy().into_owned()), ("COUNCIL_TOKEN".into(), token)],
    })
}

/// Listen on the private socket. Called once at start-up.
pub fn serve(st: Arc<AppState>) -> Result<()> {
    let path = socket_path(&st);
    let _ = std::fs::remove_file(&path);
    crate::paths::private_dir(path.parent().expect("socket has a parent"))?;
    let listener = tokio::net::UnixListener::bind(&path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    tokio::spawn(async move {
        loop {
            let Ok((conn, _)) = listener.accept().await else { continue };
            let st = st.clone();
            tokio::spawn(async move {
                let (r, mut w) = conn.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply = handle_line(&st, &line).await;
                    if w.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok(())
}

pub async fn handle_line(st: &Arc<AppState>, line: &str) -> Value {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}});
    };
    let msg = &v["msg"];
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let Some(grant) = v["token"].as_str().and_then(|t| st.grants.get(t)) else {
        return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32001, "message": "Unauthorized: unknown or expired session token"}});
    };
    let params = &msg["params"];
    let result = match msg["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "council", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Council's tools: run and check workers, ask the user, save artifacts, read project files.",
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools::list(grant.owner)}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (mut text, failed) = match tools::call(st, &grant, name, &args).await {
                Ok(text) => (text, false),
                Err(e) => (format!("{e:#}"), true),
            };
            // A coordinator in a long turn gets its due follow-ups and notes now, not at its end.
            // First, so a CLI that shortens long tool output never cuts them off.
            if matches!(grant.owner, Owner::Coordinator | Owner::Assistant) {
                if let Some(notes) = crate::projects::coordinator::take_for_tool(st, &st.sink(), &grant.thread_id) {
                    text = format!("[Council] Updates that arrived while you were working:\n{notes}\n\n[Tool result]\n{text}");
                }
            }
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        m => return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {m}")}}),
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}
