//! Hold the first turn until this particular CLI process sees its required tools.
//! Status messages can contain connector config. Consume them here, outside the raw event log.
use crate::backends::{BackendKind, LaunchSpec};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, Lines};

pub async fn verify(
    spec: &LaunchSpec,
    thread: Option<&str>,
    stdin: &mut (impl AsyncWrite + Unpin),
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
) -> Result<()> {
    if spec.required_probes.is_empty() && spec.disable_mcp.is_empty() {
        return Ok(());
    }
    let mut last = "CLI did not return its MCP inventory".to_string();
    let attempt = async {
        for n in 1..=30 {
            let id = 1000000 + n;
            let request = match spec.account.kind {
                BackendKind::Claude => {
                    json!({"type":"control_request","request_id":id.to_string(),"request":{"subtype":"mcp_status"}})
                }
                BackendKind::Codex => {
                    json!({"id":id,"method":"mcpServerStatus/list","params":{"threadId":thread,"limit":100,"detail":"full"}})
                }
            };
            stdin.write_all(format!("{request}\n").as_bytes()).await?;
            stdin.flush().await?;
            loop {
                let line = lines
                    .next_line()
                    .await?
                    .context("Worker exited before reporting MCP capabilities")?;
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let rows = match spec.account.kind {
                    BackendKind::Claude if v["response"]["request_id"] == id.to_string() => {
                        &v["response"]["response"]["mcpServers"]
                    }
                    BackendKind::Codex if v["id"] == id && v.get("method").is_none() => {
                        &v["result"]["data"]
                    }
                    _ if v["type"] == "control_request"
                        || (v.get("method").is_some() && v.get("id").is_some()) =>
                    {
                        bail!("Worker needs approval during MCP startup. Check device settings.")
                    }
                    _ => continue,
                };
                if !rows.is_array() {
                    bail!("CLI cannot report effective MCP tools. Check the CLI version on this device.");
                }
                if spec.account.kind == BackendKind::Codex && !spec.disable_mcp.is_empty() {
                    if !v["result"]["nextCursor"].is_null() {
                        bail!("Incomplete Codex inventory. Cannot verify worker restrictions.");
                    }
                    for row in rows.as_array().unwrap() {
                        let name = row["name"]
                            .as_str()
                            .context("Unnamed server in Codex inventory")?;
                        if spec.disable_mcp.iter().any(|s| s == name)
                            && !row["tools"].as_object().is_some_and(|t| t.is_empty())
                            && !row["tools"].as_array().is_some_and(|t| t.is_empty())
                        {
                            bail!("Codex did not enforce MCP restrictions for {name}");
                        }
                    }
                }
                match super::verify_session(rows, &spec.required_probes) {
                    Ok(()) => return Ok(()),
                    Err(e) => last = e.to_string(),
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        bail!("{last}")
    };
    match tokio::time::timeout(Duration::from_secs(20), attempt).await {
        Ok(r) => r,
        Err(_) => bail!("MCP startup timed out: {last}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::Account;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn ignored_disable_or_incomplete_inventory_stops_before_work() {
        let account = Account {
            id: "test".into(),
            kind: BackendKind::Codex,
            name: "Test".into(),
            folder: None,
        };
        let mut spec = LaunchSpec::chat_seat("unused".into(), account, "/fixture".into());
        spec.disable_mcp = vec!["blocked".into()];
        for (result, ok) in [
            (
                json!({"data":[{"name":"blocked","tools":{"read":{}}}]}),
                false,
            ),
            (json!({"data":[],"nextCursor":"page2"}), false),
            (json!({"data":[{"name":"blocked"}]}), false),
            (json!({"data":[{"name":"blocked","tools":{}}]}), true),
            (json!({"data":[]}), true),
        ] {
            let input = format!("{}\n", json!({"id":1000001,"result":result}));
            let mut lines = BufReader::new(input.as_bytes()).lines();
            let mut out = Vec::new();
            assert_eq!(
                verify(&spec, Some("thread"), &mut out, &mut lines)
                    .await
                    .is_ok(),
                ok
            );
            assert_eq!(spec.disable_mcp, ["blocked"]);
            assert_eq!(
                serde_json::from_slice::<Value>(&out).unwrap()["method"],
                "mcpServerStatus/list"
            );
        }
    }

    #[tokio::test]
    async fn both_cli_sessions_must_confirm_tools_before_work() {
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            let account = Account {
                id: "test".into(),
                kind,
                name: "Test".into(),
                folder: None,
            };
            let mut spec = LaunchSpec::chat_seat("unused".into(), account, "/device".into());
            spec.required_probes = vec![("council".into(), "share_media".into())];
            let reply = match kind {
                BackendKind::Claude => {
                    json!({"type":"control_response","response":{"request_id":"1000001","response":{"mcpServers":[{"name":"council","status":"connected","tools":[{"name":"share_media"}]}]}}})
                }
                BackendKind::Codex => {
                    json!({"id":1000001,"result":{"data":[{"name":"council","tools":{"share_media":{}}}]}})
                }
            };
            let input = format!("{reply}\n");
            let mut lines = BufReader::new(input.as_bytes()).lines();
            let mut out = Vec::new();
            verify(&spec, Some("session"), &mut out, &mut lines)
                .await
                .unwrap();
            let request: Value = serde_json::from_slice(&out).unwrap();
            match kind {
                BackendKind::Claude => assert_eq!(request["request"]["subtype"], "mcp_status"),
                BackendKind::Codex => assert_eq!(request["method"], "mcpServerStatus/list"),
            }
            let mut restarted = BufReader::new(&b""[..]).lines();
            assert!(verify(&spec, Some("session"), &mut out, &mut restarted)
                .await
                .is_err());
        }
    }
}
