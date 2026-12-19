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
    #[cfg(test)]
    Script(std::collections::VecDeque<(&'static str, Value)>),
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
}

trait Rpc {
    async fn rpc(&mut self, id: u32, method: &str, params: Value) -> Result<Value>;
}

impl Rpc for Transport {
    async fn rpc(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        let reply = self.exchange(id, method, params).await?;
        if id == 0 {
            return Ok(Value::Null);
        }
        let reply = relay_reply(reply, id, &json!(id))?;
        reply
            .get("result")
            .filter(|v| v.is_object())
            .cloned()
            .context("probe request failed")
    }
}

// A JSON-RPC application error is a valid reply. Only the startup probes
// require a successful result. Worker calls receive the original error.
fn relay_reply(mut reply: Value, expected: u32, caller: &Value) -> Result<Value> {
    if reply["id"] != expected
        || reply.get("result").is_some() == reply.get("error").is_some()
        || reply.get("error").is_some_and(|e| !e.is_object())
    {
        bail!("invalid reply");
    }
    reply["id"] = caller.clone();
    Ok(reply)
}

impl Transport {
    async fn exchange(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        if id != 0 {
            msg["id"] = json!(id);
        }
        let reply: Value = match self {
            #[cfg(test)]
            Self::Script(queue) => {
                let (expected, mut response) = queue.pop_front().context("unexpected request")?;
                assert_eq!(method, expected);
                response["id"] = json!(id);
                response
            }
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
        Ok(reply)
    }
}

// Never accept a probe command or arguments from the model.
fn harmless(server: &str, tools: &[Value]) -> Option<&'static str> {
    let server = server.to_ascii_lowercase();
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
        // A generic adapter ping doesn't prove the browser or Blender answered.
        if server.contains("firefox")
            && !matches!(
                *name,
                "tabs_context_mcp" | "list_tabs" | "browser_tabs_list"
            )
        {
            return false;
        }
        if server.contains("blender") && *name != "get_scene_info" {
            return false;
        }
        tools.iter().any(|t| {
            t["name"].as_str() == Some(*name)
                && t["inputSchema"]["required"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
        })
    })
}

pub(super) fn unavailable(v: &Value) -> bool {
    [
        "enabled",
        "connected",
        "available",
        "paired",
        "success",
        "ok",
    ]
    .iter()
    .any(|key| v[*key] == false)
        || !v["error"].is_null()
        || matches!(
            v["status"].as_str(),
            Some("failed" | "error" | "unavailable" | "disconnected")
        )
}

fn successful(reply: &Value) -> bool {
    if reply["isError"] == true || unavailable(reply) || unavailable(&reply["structuredContent"]) {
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
                    "not available",
                    "unavailable",
                    "not reachable",
                    "not responding",
                    "not open",
                    "no browser",
                    "no firefox",
                    "no active connection",
                    "not installed",
                    "unable to connect",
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
                && serde_json::from_str::<Value>(text)
                    .map_or(true, |v| !unavailable(&v) && !v.is_null() && v != false)
        })
}

/// Only expose the real tools/list response if a call on this very connection
/// succeeds. The expected name is matched against the same static allowlist as
/// preflight, never treated as an arbitrary instruction to the connector.
async fn checked_list(
    io: &mut impl Rpc,
    server: &str,
    expected: &str,
    params: Value,
    id: u32,
) -> Result<Value> {
    let list = io.rpc(id, "tools/list", params).await?;
    let tools = list["tools"].as_array().context("missing tools")?;
    let tool = harmless(server, tools)
        .filter(|name| *name == expected)
        .context("required harmless tool absent")?;
    let result = io
        .rpc(id + 1, "tools/call", json!({"name":tool,"arguments":{}}))
        .await?;
    if !successful(&result) {
        bail!("required probe failed");
    }
    Ok(list)
}

/// Serve the CLI's initialization and first inventory request in order. For
/// stdio, hand both buffered streams through unchanged after that point.
/// Loopback HTTP retains the negotiated session for subsequent requests.
pub(super) async fn relay(m: McpServer, expected: String) -> Result<()> {
    relay_io(
        Transport::open(&m)?,
        &m.name,
        &expected,
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await
}

async fn relay_io(
    mut io: Transport,
    server: &str,
    expected: &str,
    mut input: impl tokio::io::AsyncBufRead + Unpin,
    mut output: impl tokio::io::AsyncWrite + Unpin,
) -> Result<()> {
    let mut ready = false;
    let mut next = 2u32;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let msg: Value = serde_json::from_str(&line)?;
        let method = msg["method"].as_str().context("invalid request")?;
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        let Some(id) = msg.get("id") else {
            if method.starts_with("notifications/") {
                io.rpc(0, method, params).await?;
            }
            continue;
        };
        let rpc_id = if method == "initialize" { 1 } else { next };
        next = next.checked_add(2).context("request limit")?;
        let response = match method {
            "tools/list" if !ready => {
                let list = tokio::time::timeout(
                    Duration::from_secs(10),
                    checked_list(&mut io, server, expected, params, rpc_id),
                )
                .await??;
                ready = true;
                json!({"jsonrpc":"2.0","id":id,"result":list})
            }
            "tools/call" if !ready => bail!("MCP not ready"),
            _ => relay_reply(io.exchange(rpc_id, method, params).await?, rpc_id, id)?,
        };
        output.write_all(format!("{response}\n").as_bytes()).await?;
        output.flush().await?;
        if ready {
            if let Transport::Pipe(child, reader) = &mut io {
                let writer = child.stdin.as_mut().context("missing stdin")?;
                tokio::select! {
                    r = tokio::io::copy(&mut input,writer) => { r?; }
                    r = tokio::io::copy(reader,&mut output) => { r?; }
                }
                return Ok(());
            }
        }
    }
}

async fn check(io: &mut impl Rpc, status: &mut Status) -> Result<()> {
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
    let Some(name) = harmless(&status.name, tools) else {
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
    let Ok(mut io) = Transport::open(&m) else {
        return s;
    };
    if tokio::time::timeout(Duration::from_secs(10), check(&mut io, &mut s))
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
        assert_eq!(harmless("blender", &[]), None);
        assert_eq!(
            harmless("claude-in-firefox", &[json!({"name":"ping"})]),
            None
        );
        assert_eq!(harmless("blender", &[json!({"name":"ping"})]), None);
        assert_eq!(
            harmless(
                "blender",
                &[
                    json!({"name":"execute_blender_code"}),
                    json!({"name":"ping","inputSchema":{"required":["url"]}})
                ]
            ),
            None
        );
        assert_eq!(
            harmless("blender", &[json!({"name":"get_scene_info"})]),
            Some("get_scene_info")
        );
    }

    #[tokio::test]
    async fn enabled_requires_a_successful_call_not_just_tool_discovery() {
        struct Fake {
            empty: bool,
            fail: bool,
            calls: usize,
        }
        impl Rpc for Fake {
            async fn rpc(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
                Ok(match (id, method) {
                    (1, "initialize") | (0, "notifications/initialized") => json!({}),
                    (2, "tools/list") if self.empty => json!({"tools":[]}),
                    (2, "tools/list") => json!({"tools":[{"name":"tabs_context_mcp"}]}),
                    (3, "tools/call") => {
                        self.calls += 1;
                        assert_eq!(params, json!({"name":"tabs_context_mcp","arguments":{}}));
                        json!({"content":[{"text":"private tab title"}],"isError":self.fail})
                    }
                    _ => panic!("unexpected probe"),
                })
            }
        }
        for (empty, fail) in [(true, false), (false, true), (false, false)] {
            let mut fake = Fake {
                empty,
                fail,
                calls: 0,
            };
            let mut s = Status {
                name: "firefox".into(),
                tools: 0,
                probe: None,
                error: None,
            };
            check(&mut fake, &mut s).await.unwrap();
            assert_eq!(fake.calls, usize::from(!empty));
            assert_eq!(s.error.is_some(), empty || fail);
            assert!(!serde_json::to_string(&s).unwrap().contains("private"));
        }
    }

    #[tokio::test]
    async fn injected_firefox_does_not_publish_a_nonempty_list_when_the_call_fails() {
        struct Firefox {
            reply: Value,
            calls: usize,
        }
        impl Rpc for Firefox {
            async fn rpc(&mut self, _: u32, method: &str, params: Value) -> Result<Value> {
                match method {
                    "tools/list" => {
                        Ok(json!({"tools":[{"name":"tabs_context_mcp"},{"name":"navigate"}]}))
                    }
                    "tools/call" => {
                        self.calls += 1;
                        assert_eq!(params, json!({"name":"tabs_context_mcp","arguments":{}}));
                        if self.reply.is_null() {
                            bail!("lost connection");
                        }
                        Ok(self.reply.clone())
                    }
                    _ => panic!("unexpected method"),
                }
            }
        }
        for reply in [
            Value::Null,
            json!({"isError":true,"content":[{"text":"paired"}]}),
            json!({"content":[{"text":"Firefox is paired but unavailable"}]}),
            json!({"content":[{"text":"{\"paired\":true,\"available\":false}"}]}),
            json!({"structuredContent":{"available":false},"content":[{"text":"paired"}]}),
        ] {
            let mut firefox = Firefox { reply, calls: 0 };
            assert!(checked_list(
                &mut firefox,
                "claude-in-firefox",
                "tabs_context_mcp",
                json!({}),
                7
            )
            .await
            .is_err());
            assert_eq!(firefox.calls, 1);
        }
        let mut firefox = Firefox {
            reply: json!({"content":[{"text":"private tabs"}]}),
            calls: 0,
        };
        assert!(
            checked_list(&mut firefox, "firefox", "navigate", json!({}), 7)
                .await
                .is_err()
        );
        assert_eq!(firefox.calls, 0);
        let list = checked_list(&mut firefox, "firefox", "tabs_context_mcp", json!({}), 7)
            .await
            .unwrap();
        assert_eq!(firefox.calls, 1);
        assert_eq!(list["tools"].as_array().unwrap().len(), 2);
        assert!(!list.to_string().contains("private tabs"));
    }

    #[tokio::test]
    async fn relay_continues_on_the_same_session_after_a_tool_error() -> Result<()> {
        let error = json!({"code":-32602,"message":"missing scene","data":{"index":2}});
        let io = Transport::Script(
            [
                ("initialize", json!({"jsonrpc":"2.0","result":{}})),
                (
                    "tools/list",
                    json!({"result":{"tools":[{"name":"get_scene_info"}]}}),
                ),
                (
                    "tools/call",
                    json!({"result":{"content":[{"text":"private probe"}]}}),
                ),
                ("tools/call", json!({"jsonrpc":"2.0","error":error})),
                (
                    "tools/call",
                    json!({"jsonrpc":"2.0","result":{"content":[]}}),
                ),
            ]
            .into(),
        );
        let input = [
            json!({"id":0,"method":"initialize"}),
            json!({"id":1,"method":"tools/list"}),
            json!({"id":"a","method":"tools/call"}),
            json!({"id":"b","method":"tools/call"}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        let mut output = vec![];
        relay_io(
            io,
            "blender",
            "get_scene_info",
            input.as_bytes(),
            &mut output,
        )
        .await?;
        let replies: Vec<Value> = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<serde_json::Result<_>>()?;
        assert_eq!(replies.len(), 4);
        assert_eq!(replies[2], json!({"jsonrpc":"2.0","id":"a","error":error}));
        assert_eq!(
            replies[3],
            json!({"jsonrpc":"2.0","id":"b","result":{"content":[]}})
        );
        Ok(())
    }

    #[test]
    fn relay_preserves_rpc_error_and_next_success_with_original_ids() -> Result<()> {
        let error = json!({"code":-32602,"message":"invalid parameters","data":{"field":"scene"}});
        let replies = [
            (8, json!("a"), json!({"jsonrpc":"2.0","id":8,"error":error})),
            (
                10,
                json!(0),
                json!({"jsonrpc":"2.0","id":10,"result":{"content":[]}}),
            ),
        ];
        let forwarded = replies
            .into_iter()
            .map(|(id, caller, reply)| relay_reply(reply, id, &caller))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            forwarded[0],
            json!({"jsonrpc":"2.0","id":"a","error":error})
        );
        assert_eq!(
            forwarded[1],
            json!({"jsonrpc":"2.0","id":0,"result":{"content":[]}})
        );
        assert!(relay_reply(json!({"id":9,"error":error}), 8, &json!(1)).is_err());
        assert!(relay_reply(json!({"id":8,"error":error,"result":{}}), 8, &json!(1)).is_err());
        Ok(())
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
