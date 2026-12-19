//! Resolve native Codex tools for this launch only. Never persist CLI inventory,
//! return raw CLI output in errors, or look inside an account's config folder.
use crate::backends::{codex, CommandPlan, LaunchSpec};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
struct Native {
    name: String,
    enabled: bool,
}

fn probe_plan(spec: &LaunchSpec, args: &[&str], verify: bool) -> CommandPlan {
    // Preserve the launcher's CODEX_HOME set/remove semantics, cwd and env_extra.
    // Replace argv entirely: helper tokens and shared server configs stay out.
    let mut plan = codex::plan(spec);
    plan.args = args.iter().map(Into::into).collect();
    if verify {
        plan.args
            .extend(codex::isolation_args(spec).into_iter().map(Into::into));
    }
    if let Some(target) = &spec.remote {
        let mut target = target.clone();
        target.forwards.clear();
        return crate::backends::remote_plan(spec, plan, &target);
    }
    plan
}

// CommandPlan creates a private process group. Keep the unreaped leader
// until after signalling so its process group number cannot be recycled.
struct Probe(tokio::process::Child);

impl Probe {
    fn kill_group(&self) {
        if let Some(pid) = self.0.id() {
            // SAFETY: this is the positive PID of our own group leader.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // Backstop for task abort. Tokio reaps the child on drop in that case.
        self.kill_group();
    }
}

async fn probe(plan: CommandPlan, cancel: &CancellationToken) -> Result<Vec<u8>> {
    const LIMIT: u64 = 2 << 20;
    ensure!(!cancel.is_cancelled(), "Discovery cancelled");
    let mut group = Probe(
        plan.to_command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Cannot run Codex discovery")?,
    );
    let child = &mut group.0;
    let read = async {
        if let Some(request) = plan.preamble {
            child
                .stdin
                .take()
                .context("Missing node input")?
                .write_all(request.as_bytes())
                .await?;
        }
        drop(child.stdin.take());
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .context("Missing discovery output")?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() <= LIMIT as usize,
            "Codex discovery output too large"
        );
        ensure!(
            child.wait().await?.success(),
            "Codex discovery or isolation override failed"
        );
        Ok(bytes)
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Discovery cancelled")),
        _ = tokio::time::sleep(Duration::from_secs(10)) => Err(anyhow::anyhow!("Codex discovery timed out")),
        result = read => result,
    };
    if group.0.id().is_some() {
        group.kill_group();
        group.0.wait().await.context("Reaping Codex discovery")?;
    }
    result
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

async fn native(
    spec: &LaunchSpec,
    verify: bool,
    cancel: &CancellationToken,
) -> Result<Vec<String>> {
    let bytes = probe(probe_plan(spec, &["mcp", "list", "--json"], verify), cancel).await?;
    let rows: Vec<Native> = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Invalid Codex MCP inventory"))?;
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for row in rows {
        ensure!(
            valid_name(&row.name) && row.name != "council" && seen.insert(row.name.clone()),
            "Conflicting or unsupported Codex MCP server name"
        );
        if row.enabled {
            names.push(row.name);
        }
    }
    Ok(names)
}

// Codex prints NAME STAGE BOOL. Never guess the state from the last
// column of a malformed row, even if the trailing word is "false".
fn feature_row(line: &str) -> Result<(&str, bool)> {
    let fields: Vec<_> = line.split_whitespace().collect();
    let (name, value) = match fields.as_slice() {
        [name, "stable" | "experimental" | "deprecated" | "removed", value]
        | [name, "under", "development", value] => (*name, *value),
        _ => anyhow::bail!("Malformed Codex feature row"),
    };
    ensure!(valid_name(name), "Malformed Codex feature name");
    Ok((name, value.parse().context("Invalid Codex feature state")?))
}

async fn features(
    spec: &LaunchSpec,
    verify: bool,
    cancel: &CancellationToken,
) -> Result<HashMap<String, bool>> {
    let bytes = probe(probe_plan(spec, &["features", "list"], verify), cancel).await?;
    let text = std::str::from_utf8(&bytes).context("Invalid Codex feature list")?;
    let mut features = HashMap::new();
    for line in text.lines().filter(|s| !s.trim().is_empty()) {
        let (name, enabled) = feature_row(line)?;
        ensure!(
            features.insert(name.to_owned(), enabled).is_none(),
            "Duplicate Codex feature"
        );
    }
    ensure!(!features.is_empty(), "Empty Codex feature list");
    Ok(features)
}

pub(super) async fn inventory(
    spec: &LaunchSpec,
    cancel: &CancellationToken,
) -> Result<(Vec<String>, Vec<String>)> {
    let known = features(spec, false, cancel).await?.into_keys().collect();
    Ok((known, native(spec, false, cancel).await?))
}

/// A successful exit alone does not show that Codex honored the overrides.
/// Reject newly appeared servers too, even if there was nothing to disable.
pub(super) async fn verify(
    spec: &LaunchSpec,
    known: &[String],
    discovered: &[String],
    cancel: &CancellationToken,
) -> Result<Vec<String>> {
    let states = features(spec, true, cancel).await?;
    ensure!(
        states.len() == known.len() && known.iter().all(|name| states.contains_key(name)),
        "Codex feature inventory changed during isolation checks"
    );
    ensure!(
        spec.disable_features
            .iter()
            .all(|name| states.get(name) == Some(&false)),
        "Codex could not verify disabled worker features"
    );
    let effective = native(spec, true, cancel).await?;
    ensure!(
        effective.iter().all(|name| discovered.contains(name)
            && !spec.disable_mcp.contains(name)
            && !crate::mcp::managed::reserved(name)),
        "Codex could not verify MCP isolation for this worker"
    );
    Ok(effective)
}

/// Check the actual thread before draining any queued prompts. Consume status
/// replies outside the event log because they can contain connector metadata.
pub(super) async fn verify_session(
    spec: &LaunchSpec,
    thread: &str,
    id: u64,
    stdin: &mut (impl tokio::io::AsyncWrite + Unpin),
    lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>,
) -> Result<()> {
    use serde_json::{json, Value};
    let params = json!({"threadId":thread,"limit":100,"detail":"full"});
    let request = codex::rpc_request(id, "mcpServerStatus/list", params);
    let verify = async {
        stdin.write_all(request.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        loop {
            let line = lines
                .next_line()
                .await?
                .context("Codex closed during isolation check")?;
            let v: Value = serde_json::from_str(&line)
                .map_err(|_| anyhow::anyhow!("Invalid Codex startup response"))?;
            if v.get("id").is_none() && v["method"].is_string() {
                continue;
            }
            ensure!(
                v["id"] == id
                    && v.get("method").is_none()
                    && v.get("error").is_none()
                    && v["result"]["nextCursor"].is_null(),
                "Incomplete Codex session inventory"
            );
            let rows = v["result"]["data"]
                .as_array()
                .context("Missing Codex session inventory")?;
            let mut seen = HashSet::new();
            for row in rows {
                let name = row["name"]
                    .as_str()
                    .context("Unnamed Codex session server")?;
                let expected = (name == "council" && spec.mcp.is_some())
                    || spec.verified_native_mcp.iter().any(|n| n == name)
                    || spec.mcp_servers.iter().any(|m| m.name == name);
                ensure!(
                    expected
                        && seen.insert(name)
                        && !crate::mcp::managed::reserved(name)
                        && !spec.disable_mcp.iter().any(|n| n == name),
                    "Unexpected MCP server in Codex session"
                );
            }
            ensure!(
                spec.mcp.is_none() || seen.contains("council"),
                "Council MCP missing from Codex session"
            );
            return Ok(());
        }
    };
    tokio::time::timeout(Duration::from_secs(10), verify)
        .await
        .context("Codex session isolation check timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::{Account, BackendKind, RemoteTarget};

    #[test]
    fn t74_feature_rows_have_exactly_one_unambiguous_state() {
        for stage in [
            "stable",
            "experimental",
            "deprecated",
            "removed",
            "under development",
        ] {
            for state in [true, false] {
                let line = format!("apps  {stage}\t{state}");
                assert_eq!(feature_row(&line).unwrap(), ("apps", state));
            }
        }
        for line in [
            "apps stable true false",
            "apps stable false true",
            "apps stable false false",
            "apps under development true false",
            "apps stable true extra",
            "apps stable ? false",
            "apps unknown false",
            "apps true false",
            "apps stable",
            "apps false",
            "apps stable FALSE",
            "bad.name stable true",
            "",
        ] {
            assert!(feature_row(line).is_err(), "{line}");
        }
    }

    #[tokio::test]
    async fn t74_verified_session_accepts_known_servers_and_rejects_disabled_or_reserved() {
        use tokio::io::AsyncBufReadExt;
        let mut spec = LaunchSpec::chat_seat(
            "test-cli".into(),
            Account {
                id: "a".into(),
                kind: BackendKind::Codex,
                name: "fake".into(),
                folder: None,
            },
            "/work".into(),
        );
        spec.mcp = Some(crate::backends::McpLaunch {
            command: "/fake/council".into(),
            args: vec![],
            env: vec![],
        });
        spec.verified_native_mcp = vec!["known".into(), "blocked".into(), "firefox".into()];
        spec.disable_mcp = vec!["blocked".into()];
        for name in ["known", "blocked", "firefox", "unexpected"] {
            let reply =
                serde_json::json!({"id":3,"result":{"data":[{"name":"council"},{"name":name}]}});
            let input = format!("{reply}\n");
            let mut lines = tokio::io::BufReader::new(input.as_bytes()).lines();
            let mut out = vec![];
            let result = verify_session(&spec, "fixture", 3, &mut out, &mut lines).await;
            assert_eq!(result.is_ok(), name == "known", "{name}");
            let request: serde_json::Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(request["params"]["threadId"], "fixture");
        }
    }

    #[test]
    fn t74_probe_uses_launch_account_and_remote_default_without_forwarding() {
        let mut spec = LaunchSpec::chat_seat(
            "test-cli".into(),
            Account {
                id: "a".into(),
                kind: BackendKind::Codex,
                name: "fake".into(),
                folder: None,
            },
            "/local/work".into(),
        );
        let args = ["mcp", "list", "--json"];
        let default = probe_plan(&spec, &args, false);
        assert!(default.env_remove.contains(&"CODEX_HOME".into()));
        spec.account.folder = Some("/local/account".into());
        let local = probe_plan(&spec, &args, false);
        assert_eq!(local.cwd, spec.cwd);
        assert!(local
            .env_set
            .contains(&("CODEX_HOME".into(), "/local/account".into())));
        spec.remote = Some(RemoteTarget {
            device: crate::devices::DeviceConfig {
                host: "offline".into(),
                ..Default::default()
            },
            cwd: "~/work".into(),
            forwards: vec![("unused".into(), "/unused".into())],
        });
        let remote = probe_plan(&spec, &args, false);
        let req: serde_json::Value =
            serde_json::from_str(remote.preamble.as_ref().unwrap()).unwrap();
        assert_eq!(req["cwd"], "~/work");
        assert_eq!(req["program"], "codex");
        assert_eq!(req["env_remove"], serde_json::json!(["CODEX_HOME"]));
        assert_eq!(req["env_set"], serde_json::json!([]));
        assert!(!remote.args_str().iter().any(|a| a.contains("unused")));
    }
}
