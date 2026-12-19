//! Bounded, read-only MCP handshake. Never return tool payloads, stderr, or connection parameters.
use crate::settings::McpServer;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Status {
    pub name: String,
    pub tools: usize,
    pub probe: Option<String>,
    pub error: Option<String>,
}

const LIMIT: usize = 2 << 20;
enum Transport {
    Pipe(
        tokio::process::Child,
        BufReader<tokio::process::ChildStdout>,
    ),
    Http(
        reqwest::Client,
        reqwest::Url,
        Option<reqwest::header::HeaderValue>,
    ),
}

impl Transport {
    fn open(m: &McpServer) -> Result<Self> {
        if let Some(cmd) = &m.command {
            let mut child = tokio::process::Command::new(cmd)
                .args(&m.args)
                .envs(&m.env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let reader = BufReader::new(child.stdout.take().context("missing stdout")?);
            Ok(Self::Pipe(child, reader))
        } else {
            let url = reqwest::Url::parse(m.url.as_deref().context("missing endpoint")?)?;
            if !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
                bail!("only device-local probes");
            }
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            Ok(Self::Http(client, url, None))
        }
    }

    async fn rpc(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if id != 0 {
            msg["id"] = json!(id);
        }
        let reply: Value = match self {
            Self::Pipe(child, reader) => {
                child
                    .stdin
                    .as_mut()
                    .context("missing stdin")?
                    .write_all(format!("{msg}\n").as_bytes())
                    .await?;
                if id == 0 {
                    return Ok(Value::Null);
                }
                let mut stream = reader.take(LIMIT as u64);
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await? == 0 {
                        bail!("no reply");
                    }
                    let v: Value = serde_json::from_str(&line)?;
                    if v["id"] == id && v.get("method").is_none() {
                        break v;
                    }
                }
            }
            Self::Http(client, url, session) => {
                let mut req = client
                    .post(url.clone())
                    .header("accept", "application/json, text/event-stream")
                    .json(&msg);
                if let Some(s) = session {
                    req = req.header("mcp-session-id", s.clone());
                }
                if id != 1 {
                    req = req.header("mcp-protocol-version", "2025-06-18");
                }
                let mut res = req.send().await?.error_for_status()?;
                if id == 1 {
                    *session = res.headers().get("mcp-session-id").cloned();
                }
                if id == 0 {
                    return Ok(Value::Null);
                }
                let mut buf = Vec::new();
                while let Some(bytes) = res.chunk().await? {
                    if buf.len() + bytes.len() > LIMIT {
                        bail!("oversized reply");
                    }
                    buf.extend_from_slice(&bytes);
                    if buf.starts_with(b"data:") && buf.ends_with(b"\n\n") {
                        break;
                    }
                }
                let body = std::str::from_utf8(&buf)?;
                serde_json::from_str(
                    body.lines()
                        .find_map(|l| l.strip_prefix("data:"))
                        .unwrap_or(body),
                )?
            }
        };
        if reply["id"] != id || !reply["result"].is_object() || reply.get("error").is_some() {
            bail!("invalid reply");
        }
        Ok(reply["result"].clone())
    }
}

// Never accept a probe command or arguments from the model.
fn harmless(tools: &[Value]) -> Option<&str> {
    [
        "tabs_context_mcp",
        "list_tabs",
        "browser_tabs_list",
        "get_scene_info",
        "get_project_info",
        "get_status",
        "ping",
    ]
    .into_iter()
    .find(|name| {
        tools.iter().any(|t| {
            t["name"].as_str() == Some(*name)
                && t["inputSchema"]["required"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
        })
    })
}

fn successful(reply: &Value) -> bool {
    if reply["isError"] == true
        || reply["structuredContent"]["success"] == false
        || !reply["structuredContent"]["error"].is_null()
    {
        return false;
    }
    let Some(items) = reply["content"].as_array() else {
        return false;
    };
    !items.is_empty()
        && items.iter().all(|item| {
            let Some(text) = item["text"].as_str() else {
                return false;
            };
            let lower = text.trim().to_lowercase();
            !lower.is_empty()
                && ![
                    "error:",
                    "failed to",
                    "not connected",
                    "no connection",
                    "disconnected",
                    "not paired",
                    "not running",
                    "connection refused",
                    "could not connect",
                ]
                .iter()
                .any(|s| lower.contains(s))
                && serde_json::from_str::<Value>(text).map_or(true, |v| {
                    v["error"].is_null() && v["success"] != false && v["connected"] != false
                })
        })
}

async fn check(m: &McpServer, status: &mut Status) -> Result<()> {
    let mut io = Transport::open(m)?;
    io.rpc(1,"initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Council","version":env!("CARGO_PKG_VERSION")}})).await?;
    io.rpc(0, "notifications/initialized", json!({})).await?;
    let list = io.rpc(2, "tools/list", json!({})).await?;
    let tools = list["tools"].as_array().context("missing tools")?;
    status.tools = tools.len();
    status.error = Some(
        if tools.is_empty() {
            "zero tools"
        } else {
            "no supported harmless probe"
        }
        .into(),
    );
    let Some(name) = harmless(tools) else {
        return Ok(());
    };
    status.probe = Some(name.into());
    status.error = Some("probe call failed".into());
    let result = io
        .rpc(3, "tools/call", json!({"name":name,"arguments":{}}))
        .await?;
    if successful(&result) {
        status.error = None;
    }
    Ok(())
}

pub async fn inspect(m: McpServer) -> Status {
    let mut s = Status {
        name: m.name.clone(),
        tools: 0,
        probe: None,
        error: Some("MCP handshake failed".into()),
    };
    if tokio::time::timeout(Duration::from_secs(10), check(&m, &mut s))
        .await
        .is_err()
    {
        s.error = Some("probe timed out".into());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_read_only_zero_argument_probes() {
        assert_eq!(harmless(&[]), None);
        assert_eq!(
            harmless(&[
                json!({"name":"execute_blender_code"}),
                json!({"name":"ping","inputSchema":{"required":["url"]}})
            ]),
            None
        );
        assert_eq!(
            harmless(&[json!({"name":"get_scene_info"})]),
            Some("get_scene_info")
        );
    }

    #[test]
    fn errors_are_not_connectivity() {
        for text in [
            "",
            "Not connected to Firefox",
            "Error: Blender",
            r#"{"connected":false}"#,
        ] {
            assert!(!successful(&json!({"content":[{"text":text}]})));
        }
        assert!(!successful(
            &json!({"isError":true,"content":[{"text":"ok"}]})
        ));
        assert!(successful(&json!({"content":[{"text":"scene loaded"}]})));
    }
}
