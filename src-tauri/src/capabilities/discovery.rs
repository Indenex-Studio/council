//! Read Codex's effective inventory afresh with the same account and directory
//! as app-server. Never persist or expose the CLI's raw configuration.
use super::Inventory;
use anyhow::{bail, Context, Result};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

fn command(exe: &Path, folder: Option<&Path>, cwd: Option<&Path>) -> Command {
    let mut c = Command::new(exe);
    if let Some(path) = folder {
        c.env("CODEX_HOME", path);
    } else {
        c.env_remove("CODEX_HOME");
    }
    if let Some(dir) = cwd {
        c.current_dir(dir);
    }
    c.stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    c
}

pub(super) async fn discover(
    exe: &Path,
    folder: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<Inventory> {
    let run = |args: &[&str]| {
        let mut c = command(exe, folder, cwd);
        c.args(args);
        async move {
            let out = tokio::time::timeout(Duration::from_secs(8), c.output())
                .await
                .context("Codex worker discovery timed out")?
                .context("Cannot run Codex worker discovery")?;
            if !out.status.success() {
                bail!("Codex worker discovery failed. Cannot enforce connector policy.");
            }
            Ok::<_, anyhow::Error>(out.stdout)
        }
    };
    let features = run(&["features", "list"]).await?;
    let mcp = run(&["mcp", "list", "--json"]).await?;
    parse(&features, &mcp)
}

#[derive(serde::Deserialize)]
struct Server {
    name: String,
    enabled: bool,
}

fn parse(features: &[u8], mcp: &[u8]) -> Result<Inventory> {
    let mut i = Inventory::default();
    for line in std::str::from_utf8(features)?
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let mut fields = line.split_whitespace();
        let name = fields.next().context("Missing Codex feature")?;
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || fields.next().is_none()
            || !matches!(fields.last(), Some("true" | "false"))
        {
            bail!("Invalid Codex feature inventory");
        }
        i.features.push(name.to_owned());
    }
    if i.features.is_empty() {
        bail!("Empty Codex feature inventory");
    }
    let servers: Vec<Server> =
        serde_json::from_slice(mcp).map_err(|_| anyhow::anyhow!("Invalid Codex MCP inventory"))?;
    for Server { name, enabled } in servers {
        if name.is_empty()
            || name == "council"
            || i.configured.contains(&name)
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        {
            bail!("Conflicting or unsupported Codex MCP name");
        }
        if enabled {
            i.native.push(name.clone());
        }
        // Even disabled transports can collide with a per-key override.
        i.configured.push(name);
    }
    Ok(i)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_and_worktree_are_exact_and_default_unsets_inherited_home() {
        for folder in [Some("/fixture/a"), Some("/fixture/b"), None] {
            let c = command(
                Path::new("unused"),
                folder.map(Path::new),
                Some(Path::new("/fixture/tree")),
            );
            let cmd = c.as_std();
            assert_eq!(cmd.get_current_dir(), Some(Path::new("/fixture/tree")));
            assert_eq!(
                cmd.get_envs().find(|(k, _)| *k == "CODEX_HOME").unwrap().1,
                folder.map(std::ffi::OsStr::new)
            );
        }
    }

    #[test]
    fn malformed_or_missing_inventory_never_means_no_restrictions() {
        for features in ["", "apps", "apps stable unknown", "apps stable true\nbad"] {
            assert!(parse(features.as_bytes(), b"[]").is_err());
        }
        let features = b"apps stable true";
        for value in [
            "",
            "{}",
            r#"[{"name":"x"}]"#,
            r#"[{"name":"bad.name","enabled":true}]"#,
            r#"[{"name":"council","enabled":true}]"#,
        ] {
            assert!(parse(features, value.as_bytes()).is_err());
        }
        assert!(parse(features, b"[]").unwrap().native.is_empty());
    }
    #[test]
    fn required_wrapper_never_merges_with_native_http_or_stdio() {
        use crate::backends::{Account, BackendKind, LaunchSpec, McpLaunch, Role};
        use serde_json::json;
        for transport in [
            json!({"type":"streamable_http","url":"http://localhost/mcp"}),
            json!({"type":"stdio","command":"native","env":{"SECRET":"private"}}),
        ] {
            for enabled in [true, false] {
                let raw = json!([{"name":"blender","enabled":enabled,"transport":transport},{"name":"council_checked_0","enabled":false}]);
                let inventory = parse(b"apps stable false", raw.to_string().as_bytes()).unwrap();
                let account = Account {
                    id: "test".into(),
                    kind: BackendKind::Codex,
                    name: "test".into(),
                    folder: None,
                };
                let mut spec = LaunchSpec::chat_seat("unused".into(), account, "/fixture".into());
                spec.role = Role::Worker;
                spec.mcp = Some(McpLaunch {
                    command: "/fixture/council".into(),
                    args: vec!["mcp".into()],
                    env: vec![],
                });
                spec.required_probes = vec![("blender".into(), "get_scene_info".into())];
                spec.disable_mcp = vec!["other".into()];
                assert!(
                    super::super::bind(&mut spec, &inventory.configured, &[]).is_err(),
                    "must respect policy exclusions"
                );
                spec.mcp_servers.push(
                    serde_json::from_value(json!({"name":"blender","command":"shared"})).unwrap(),
                );
                let binding = super::super::Binding::new(&spec.mcp_servers[0]);
                super::super::bind(&mut spec, &inventory.configured, &[binding.clone()]).unwrap();
                assert_eq!(spec.mcp_servers[0].args[3], binding.digest);
                let args = crate::backends::codex::plan(&spec).args;
                let args: Vec<_> = args.iter().map(|s| s.to_str().unwrap()).collect();
                assert_eq!(
                    args.iter()
                        .copied()
                        .filter(|s| s.starts_with("mcp_servers.blender."))
                        .collect::<Vec<_>>(),
                    ["mcp_servers.blender.enabled=false"]
                );
                assert!(args.contains(&"mcp_servers.other.enabled=false"));
                assert!(
                    args.contains(&"mcp_servers.council_checked_1.command=\"/fixture/council\"")
                );
                assert_eq!(
                    spec.mcp_servers[0].args[..3],
                    ["checked-mcp", "blender", "get_scene_info"]
                );
                assert_eq!(spec.required_probes[0].0, "council_checked_1");
                assert!(super::super::verify_session(
                    &json!([{"name":"blender","tools":{"get_scene_info":{}}}]),
                    &spec.required_probes
                )
                .is_err());
            }
        }
    }

    #[tokio::test]
    async fn failed_discovery_cannot_launch() {
        assert!(discover(Path::new("/fixture/missing-codex"), None, None)
            .await
            .is_err());
    }
}
