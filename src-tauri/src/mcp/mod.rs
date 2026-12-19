//! Council's MCP tools for coordinators and workers.
//!
//! ```text
//! CLI ──stdio MCP──▶ council mcp ──Unix socket (0600)──▶ this server ──▶ tools.rs
//! ```
//! Each coordinator/worker session gets a random token bound to its thread; the token decides which
//! tools exist for it and which project it can touch. Unknown tokens get nothing.

pub mod helper;
pub mod tools;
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
}

#[derive(Debug, Clone)]
pub struct Grant {
    pub session: String,
    pub policy: String,
    pub owner: Owner,
    pub project_id: String,
    pub thread_id: String,
}

#[derive(Default)]
pub struct Grants(Mutex<HashMap<String, Grant>>);

impl Grants {
    pub fn issue(&self, g: Grant) -> String {
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        // Rotation and guarded writes share this lock. A new session for the
        // same thread must not leave an earlier in-flight token authoritative.
        let mut tokens = self.0.lock().unwrap_or_else(|p| p.into_inner());
        tokens.retain(|_, old| old.thread_id != g.thread_id);
        tokens.insert(token.clone(), g);
        token
    }
    pub fn active(&self, session: &Grant) -> bool {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).values().any(|g| g.session == session.session && g.thread_id == session.thread_id)
    }
    /// Serialize short decision writes with token revocation and seat replacement.
    pub(super) fn with_active<T>(&self, g: &Grant, write: impl FnOnce() -> Result<T>) -> Result<T> {
        let tokens = self.0.lock().unwrap_or_else(|p| p.into_inner());
        anyhow::ensure!(tokens.values().any(|v| v.session == g.session && v.thread_id == g.thread_id
            && v.project_id == g.project_id && v.owner == g.owner && v.policy == g.policy),
            "The session expired while waiting for confirmation");
        write()
    }
    pub fn get(&self, token: &str) -> Option<Grant> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).get(token).cloned()
    }
    /// Revoke every token of a session that ended.
    pub fn revoke_thread(&self, thread_id: &str) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).retain(|_, g| g.thread_id != thread_id);
    }
}

pub fn socket_path(st: &AppState) -> std::path::PathBuf {
    st.paths.runtime.join("mcp.sock")
}

/// How a CLI should start the helper for this thread, or None when the helper isn't available (tests
/// without the binary).
pub fn launch_for(st: &AppState, owner: Owner, project_id: &str, thread_id: &str) -> Option<McpLaunch> {
    let policy = crate::projects::routine::stamp(st, &st.store.thread(thread_id).ok()?).ok()?;
    let exe = st.mcp_helper.clone()?;
    let token = st.grants.issue(Grant { policy, session: uuid::Uuid::new_v4().to_string(), owner, project_id: project_id.into(), thread_id: thread_id.into() });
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
    if !crate::projects::routine::current(st,&grant.thread_id,&grant.policy) {
        return json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":"Permissions changed. Restart this session."}});
    }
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
            match tools::call(st, &grant, name, &args).await {
                Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
                Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}),
            }
        }
        m => return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {m}")}}),
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}
