//! Resolve native Codex tools for this launch only. Never persist CLI inventory,
//! return raw CLI output in errors, or look inside an account's config folder.
use crate::backends::{codex, CommandPlan, LaunchSpec};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{collections::HashSet, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

async fn probe(plan: CommandPlan) -> Result<Vec<u8>> {
    const LIMIT: u64 = 2 << 20;
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut child = plan
            .to_command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Cannot run Codex discovery")?;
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
    })
    .await
    .context("Codex discovery timed out")?
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

async fn native(spec: &LaunchSpec, verify: bool) -> Result<Vec<String>> {
    let bytes = probe(probe_plan(spec, &["mcp", "list", "--json"], verify)).await?;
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

pub(super) async fn inventory(spec: &LaunchSpec) -> Result<(Vec<String>, Vec<String>)> {
    let bytes = probe(probe_plan(spec, &["features", "list"], false)).await?;
    let text = std::str::from_utf8(&bytes).context("Invalid Codex feature list")?;
    let mut features = Vec::new();
    for line in text.lines().filter(|s| !s.trim().is_empty()) {
        let mut words = line.split_whitespace();
        let name = words.next().context("Missing Codex feature")?;
        ensure!(
            valid_name(name)
                && words.next().is_some()
                && matches!(words.last(), Some("true" | "false")),
            "Malformed Codex feature list"
        );
        features.push(name.to_owned());
    }
    ensure!(!features.is_empty(), "Empty Codex feature list");
    Ok((features, native(spec, false).await?))
}

/// A successful exit alone does not show that Codex honored the overrides.
/// Reject newly appeared servers too, even if there was nothing to disable.
pub(super) async fn verify(spec: &LaunchSpec, discovered: &[String]) -> Result<()> {
    let effective = native(spec, true).await?;
    ensure!(
        effective.iter().all(|name| discovered.contains(name)
            && !spec.disable_mcp.contains(name)
            && !crate::mcp::managed::reserved(name)),
        "Codex could not verify MCP isolation for this worker"
    );
    Ok(())
}
