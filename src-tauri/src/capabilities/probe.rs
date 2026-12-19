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
struct HttpSession {
    id: Option<reqwest::header::HeaderValue>,
    version: String,
}

enum Transport {
    #[cfg(test)]
    Script(std::collections::VecDeque<(&'static str, Value)>),
    Pipe(
        tokio::process::Child,
        BufReader<tokio::process::ChildStdout>,
    ),
    Http(reqwest::Client, reqwest::Url, Option<HttpSession>),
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
            // The node/helper has no desktop initialization. Configure TLS here
            // so reqwest can also construct a plain HTTP client there.
            let mut roots = rustls::RootCertStore::empty();
            if url.scheme() == "https" {
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            }
            let tls = rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let client = reqwest::Client::builder()
                .tls_backend_preconfigured(tls)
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
                let initializing = method == "initialize";
                if initializing {
                    if id == 0 || session.is_some() {
                        bail!("Invalid MCP initialization");
                    }
                } else {
                    let negotiated = session
                        .as_ref()
                        .context("HTTP MCP session not initialized")?;
                    if let Some(s) = &negotiated.id {
                        req = req.header("mcp-session-id", s.clone());
                    }
                    req = req.header("mcp-protocol-version", &negotiated.version);
                }
                let res = req.send().await?.error_for_status()?;
                if id == 0 {
                    return Ok(Value::Null);
                }
                let session_id = res.headers().get("mcp-session-id").cloned();
                let reply = http_reply(res, id).await?;
                if initializing {
                    if reply["id"] != id
                        || reply.get("error").is_some()
                        || reply.get("method").is_some()
                    {
                        bail!("Invalid HTTP MCP initialization response");
                    }
                    let version = reply["result"]["protocolVersion"]
                        .as_str()
                        .context("Missing HTTP MCP protocol version")?;
                    if !matches!(version, "2025-03-26" | "2025-06-18" | "2025-11-25") {
                        bail!("Unsupported HTTP MCP protocol version");
                    }
                    *session = Some(HttpSession {
                        id: session_id,
                        version: version.into(),
                    });
                }
                reply
            }
        };
        Ok(reply)
    }
}

// EventSource lines can end in CR, LF or CRLF, including across HTTP chunks.
// Dispatch only on a blank line and ignore notifications and unrelated calls.
#[derive(Default)]
struct Events {
    line: Vec<u8>,
    data: String,
    cr: bool,
}

impl Events {
    fn feed(&mut self, chunk: &[u8], id: u32) -> Result<Option<Value>> {
        for &byte in chunk {
            let after_cr = std::mem::replace(&mut self.cr, byte == b'\r');
            if after_cr && byte == b'\n' {
                continue;
            }
            if !matches!(byte, b'\r' | b'\n') {
                self.line.push(byte);
                continue;
            }
            let line = std::str::from_utf8(&self.line)?.trim_start_matches('\u{feff}');
            if line.is_empty() && !self.data.is_empty() {
                let data = std::mem::take(&mut self.data);
                if !data.trim().is_empty() {
                    let v: Value = serde_json::from_str(&data)?;
                    if v["id"] == id
                        && v.get("method").is_none()
                        && (v.get("result").is_some() || v.get("error").is_some())
                    {
                        return Ok(Some(v));
                    }
                }
            } else if let Some(field) = line.strip_prefix("data:") {
                self.data.push_str(field.strip_prefix(' ').unwrap_or(field));
                self.data.push('\n');
            }
            self.line.clear();
        }
        Ok(None)
    }
}

async fn http_reply(mut res: reqwest::Response, id: u32) -> Result<Value> {
    let sse = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"));
    let mut remaining = LIMIT;
    let mut buf = Vec::new();
    let mut events = Events::default();
    while let Some(bytes) = res.chunk().await? {
        remaining = remaining
            .checked_sub(bytes.len())
            .context("oversized reply")?;
        if sse {
            if let Some(v) = events.feed(&bytes, id)? {
                return Ok(v);
            }
        } else {
            buf.extend_from_slice(&bytes);
        }
    }
    if sse {
        bail!("MCP event stream ended without the requested reply");
    }
    Ok(serde_json::from_slice(&buf)?)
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

// Unknown responses fail closed. Both representations, when supplied, must
// independently establish success for the particular operation we called.
#[derive(Clone, Copy)]
enum Scope {
    BrowserReply,
    TabList,
    Health,
}

fn consistent(v: &Value, scope: Scope) -> bool {
    use Scope::*;
    let positive_status = |s: &str| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "ok" | "ready"
                | "success"
                | "connected"
                | "available"
                | "running"
                | "online"
                | "healthy"
        )
    };
    match v {
        Value::Object(map) => map.iter().all(|(k, x)| match k.as_str() {
            "structuredContent" if matches!(scope, BrowserReply) => consistent(x, TabList),
            "tabs" if matches!(scope, TabList) && x.is_array() => consistent(x, TabList),
            "status" | "state" => x.as_str().is_some_and(positive_status),
            "enabled" | "connected" | "available" | "paired" | "success" | "ok" | "running" => {
                x == true
            }
            "isError" | "failed" | "timedOut" | "timed_out" | "timeout" => x == false,
            "error" | "failure" | "errors" => {
                x.is_null() || x.as_array().is_some_and(Vec::is_empty)
            }
            "message" | "reason" | "detail" | "details" => {
                x.is_null() || x.as_str().is_some_and(positive_status)
            }
            _ => consistent(x, Health),
        }),
        // Browser tab records are application data, including status and
        // mutedInfo.reason. evidence() checks their shape separately. Only
        // the actual tab array is opaque, never its enclosing status fields.
        Value::Array(_) if matches!(scope, TabList) => true,
        Value::Array(items) => items.iter().all(|item| consistent(item, Health)),
        _ => true,
    }
}

fn evidence(tool: &str, v: &Value) -> bool {
    let named = |key: &str| v[key].as_str().is_some_and(|s| !s.trim().is_empty());
    match tool {
        "tabs_context_mcp" | "list_tabs" | "browser_tabs_list" => v
            .as_array()
            .or_else(|| v["tabs"].as_array())
            .is_some_and(|tabs| {
                tabs.iter().all(|tab| {
                    tab.is_object()
                        && ["id", "tabId", "url"].iter().any(|key| {
                            tab[*key].is_u64()
                                || tab[*key].as_str().is_some_and(|s| !s.trim().is_empty())
                        })
                })
            }),
        "get_scene_info" => {
            (named("name") || named("scene_name"))
                && (v["objects"].is_array() || v["object_count"].is_u64())
        }
        "get_project_info" => named("project_name") || (named("name") && named("path")),
        "get_status" => {
            v["connected"] == true
                || v["available"] == true
                || v["status"].as_str().is_some_and(|s| {
                    matches!(
                        s,
                        "ready" | "connected" | "running" | "online" | "healthy" | "available"
                    )
                })
        }
        "ping" => v == "pong" || v["pong"] == true,
        _ => false,
    }
}

fn successful(tool: &str, reply: &Value) -> bool {
    let browser = matches!(tool, "tabs_context_mcp" | "list_tabs" | "browser_tabs_list");
    if !consistent(
        reply,
        if browser {
            Scope::BrowserReply
        } else {
            Scope::Health
        },
    ) {
        return false;
    }
    let mut proved = false;
    if let Some(data) = reply.get("structuredContent") {
        if !evidence(tool, data) {
            return false;
        }
        proved = true;
    }
    if let Some(content) = reply.get("content") {
        let Some(items) = content.as_array() else {
            return false;
        };
        for item in items {
            let Some(text) = item["text"].as_str() else {
                return false;
            };
            let data = serde_json::from_str::<Value>(text)
                .unwrap_or_else(|_| Value::String(text.trim().to_owned()));
            if !consistent(
                &data,
                if browser {
                    Scope::TabList
                } else {
                    Scope::Health
                },
            ) || !evidence(tool, &data)
            {
                return false;
            }
            proved = true;
        }
    }
    proved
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
    if !successful(tool, &result) {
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
    if successful(name, &result) {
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
                        json!({"structuredContent":{"tabs":[{"id":1,"title":"private tab title"}]},"isError":self.fail})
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
            json!({"content":[{"text":"Connection timed out"}]}),
            json!({"content":[{"text":"unknown response"}]}),
            json!({"structuredContent":{"status":"stalled","tabs":[]}}),
            json!({"structuredContent":{"tabs":[]},"content":[{"text":"Connection timed out"}]}),
            json!({"structuredContent":{"tabs":[],"connected":true,"success":false}}),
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
            reply: json!({"structuredContent":{"tabs":[{"id":2,"title":"private tabs"}]}}),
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
    async fn http_negotiation_is_per_session_and_required_before_followups() -> Result<()> {
        async fn session(version: Option<&'static str>, supported: bool) -> Result<()> {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
            let url = format!("http://{}/mcp", listener.local_addr()?);
            let server: McpServer = serde_json::from_value(json!({"name":"fixture","url":url}))?;
            let mut io = Transport::open(&server)?;
            let fixture = async {
                for (i, method) in [
                    "initialize",
                    "notifications/initialized",
                    "tools/list",
                    "tools/call",
                ]
                .iter()
                .enumerate()
                {
                    let (socket, _) = listener.accept().await?;
                    let mut socket = BufReader::new(socket);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        if socket.read_line(&mut line).await? == 0 {
                            bail!("missing request");
                        }
                        if line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line.to_ascii_lowercase());
                    }
                    let len = headers
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .unwrap()
                        .parse::<usize>()?;
                    let mut body = vec![0; len];
                    socket.read_exact(&mut body).await?;
                    let msg: Value = serde_json::from_slice(&body)?;
                    assert_eq!(msg["method"], *method);
                    if i == 0 {
                        assert!(!headers.contains("mcp-protocol-version:"));
                        assert!(!headers.contains("mcp-session-id:"));
                    } else {
                        assert!(headers
                            .contains(&format!("mcp-protocol-version: {}\r\n", version.unwrap())));
                        assert!(headers.contains("mcp-session-id: fixture\r\n"));
                    }
                    let result = if i == 0 {
                        json!({"protocolVersion":version})
                    } else {
                        json!({})
                    };
                    let body = json!({"jsonrpc":"2.0","id":msg["id"],"result":result}).to_string();
                    let sid = if i == 0 {
                        "Mcp-Session-Id: fixture\r\n"
                    } else {
                        ""
                    };
                    socket.write_all(format!("HTTP/1.1 200 OK\r\n{sid}Connection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
                    if !supported {
                        break;
                    }
                }
                Ok::<_, anyhow::Error>(())
            };
            let client = async {
                let result = io
                    .rpc(1, "initialize", json!({"protocolVersion":"2025-06-18"}))
                    .await;
                assert_eq!(result.is_ok(), supported);
                if !supported {
                    let err = io.rpc(2, "tools/list", json!({})).await.unwrap_err();
                    assert!(err.to_string().contains("not initialized"));
                } else {
                    io.rpc(0, "notifications/initialized", json!({})).await?;
                    io.rpc(2, "tools/list", json!({})).await?;
                    io.rpc(3, "tools/call", json!({})).await?;
                }
                Ok::<_, anyhow::Error>(())
            };
            tokio::try_join!(fixture, client)?;
            Ok(())
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(
                session(Some("2025-03-26"), true),
                session(Some("2025-06-18"), true),
                session(Some("2025-11-25"), true),
                session(Some("2099-01-01"), false),
                session(None, false)
            )
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn http_stream_matches_id_after_notifications_without_waiting_for_eof() -> Result<()> {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let (done, wait) = tokio::sync::oneshot::channel();
        let fixture = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut socket = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await? == 0 {
                    bail!("unexpected EOF");
                }
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>()?;
                }
            }
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await?;
            assert_eq!(serde_json::from_slice::<Value>(&body)?["id"], 7);
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n").await?;
            for part in [
                ": keepalive\r\n\r\nevent: message\r\nid: 1\r\ndata: {\"method\":\"notifications/progress\"}\r\n\r",
                "\ndata: {\"id\":8,\"result\":{}}\n\ndata: {\"id\":7,\"method\":\"ping\"}\n\nevent: message\nid: 2\nda",
                "ta: {\"id\":7,\r\ndata: \"result\":{\"protocolVersion\":\"2025-03-26\"}}\r", "\n\r\n: still open\r\n",
            ] {
                socket.write_all(format!("{:x}\r\n{part}\r\n",part.len()).as_bytes()).await?;
            }
            wait.await?;
            Ok::<_, anyhow::Error>(())
        });
        let server: McpServer = serde_json::from_value(json!({"name":"fixture","url":url}))?;
        let mut io = Transport::open(&server)?;
        let reply = tokio::time::timeout(
            Duration::from_secs(3),
            io.rpc(7, "initialize", json!({"protocolVersion":"2025-06-18"})),
        )
        .await??;
        assert_eq!(reply, json!({"protocolVersion":"2025-03-26"}));
        done.send(()).unwrap();
        fixture.await??;
        Ok(())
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
                    json!({"result":{"structuredContent":{"name":"private probe","objects":[]}}}),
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
            assert!(!successful(
                "list_tabs",
                &json!({"content":[{"text":text}]})
            ));
        }
        assert!(!successful(
            "list_tabs",
            &json!({"isError":true,"content":[{"text":"ok"}]})
        ));
        assert!(!successful(
            "get_scene_info",
            &json!({"content":[{"text":"scene loaded"}]})
        ));
    }

    #[test]
    fn firefox_page_load_status_is_not_connector_health() {
        let tabs = json!([
            {"id":37,"windowId":1,"active":true,"status":"complete","title":"Docs","mutedInfo":{"muted":true,"reason":"user"},"url":"https://example.invalid/"},
            {"id":38,"windowId":1,"active":false,"status":"loading","mutedInfo":{"muted":true,"reason":"extension","extensionId":"fixture@example.invalid"},"url":"about:blank"}
        ]);
        for tool in ["tabs_context_mcp", "list_tabs", "browser_tabs_list"] {
            for data in [tabs.clone(), json!({"status":"connected","tabs":tabs})] {
                let reply = json!({"structuredContent":data,"content":[{"type":"text","text":data.to_string()}]});
                assert!(successful(tool, &reply));
                let mut disconnected = reply.clone();
                disconnected["status"] = json!("disconnected");
                assert!(!successful(tool, &disconnected));
            }
            for bad in [
                json!({"tabs":tabs,"status":"loading"}),
                json!({"tabs":tabs,"connected":false}),
                json!({"tabs":tabs,"connector":{"status":"expired"}}),
                json!({"tabs":tabs,"connector":{"reason":"timed out"}}),
                json!({"tabs":[{"status":"complete"}]}),
            ] {
                assert!(!successful(tool, &json!({"structuredContent":bad})));
                assert!(!successful(
                    tool,
                    &json!({"content":[{"text":bad.to_string()}]})
                ));
            }
        }
    }

    #[test]
    fn require_positive_evidence_for_the_actual_tool() {
        for (name, data) in [
            ("get_status", json!({"status":"ready"})),
            ("ping", json!("pong")),
            ("get_project_info", json!({"project_name":"demo"})),
            ("get_scene_info", json!({"name":"Scene","object_count":0})),
            ("list_tabs", json!({"tabs":[{"tabId":5}]})),
        ] {
            let reply = json!({"content":[{"text":data.to_string()}]});
            assert!(successful(name, &reply));
            for bad in [
                json!({"status":"expired"}),
                json!({"error":"timeout"}),
                json!({"ok":false}),
                json!({"message":"Connection timed out"}),
                json!({"details":{"success":false}}),
            ] {
                let mut mixed = reply.clone();
                mixed
                    .as_object_mut()
                    .unwrap()
                    .extend(bad.as_object().unwrap().clone());
                assert!(!successful(name, &mixed));
            }
            assert!(!successful(
                name,
                &json!({"structuredContent":{"success":true}})
            ));
        }
        assert!(!successful(
            "get_scene_info",
            &json!({"structuredContent":{"tabs":[]}})
        ));
        assert!(!successful(
            "list_tabs",
            &json!({"structuredContent":{"tabs":[{}]}})
        ));
    }
}
