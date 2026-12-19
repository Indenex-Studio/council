//! Device-local MCP selection. Only names and probe outcomes cross the SSH boundary.
mod discovery;
mod probe;

pub mod session;
use crate::{
    backends::{claude, codex, BackendKind},
    settings::{McpServer, Settings},
    state::AppState,
    store::Project,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};

/// Run only an enabled, device-local Shared tool. No command, URL or environment
/// comes from the caller. Never print a connector response on the error channel.
pub fn checked_connector() -> i32 {
    let run = || -> Result<()> {
        let mut args = std::env::args().skip(2);
        let name = args.next().context("missing server")?;
        let expected = args.next().context("missing probe")?;
        let m = selected(settings()?, &[])?
            .into_iter()
            .find(|s| s.name == name)
            .context("server unavailable")?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(probe::relay(m, expected))
    };
    if run().is_err() {
        eprintln!("Required MCP connector unavailable or harmless probe failed");
        return 2;
    }
    0
}

/// Route required connectors through a fresh checked connection for this launch.
/// The CLI must still report the exact tool after applying its own filters.
pub fn wrap_required(spec: &mut crate::backends::LaunchSpec, configured: &[String]) -> Result<()> {
    let required: Vec<_> = spec
        .required_probes
        .iter_mut()
        .filter(|(n, _)| n != "council")
        .collect();
    if required.is_empty() {
        return Ok(());
    }
    let helper = spec
        .mcp
        .as_ref()
        .context("Missing Council connector helper")?
        .command
        .to_str()
        .context("Invalid helper path")?;
    for (name, probe) in required {
        let selected = if let Some(r) = &mut spec.remote {
            let found = r.servers.contains(name);
            r.servers.retain(|s| s != name);
            found
        } else {
            spec.mcp_servers
                .iter()
                .any(|m| &m.name == name && m.enabled)
        };
        if !selected {
            bail!("Required MCP '{name}' excluded by worker policy");
        }
        spec.mcp_servers.retain(|m| m.name != *name);
        let source = name.clone();
        if spec.account.kind == BackendKind::Codex && configured.contains(name) {
            // Codex merges individual overrides with native transport fields. Never
            // write a command over a URL, or inherit native stdio args/env. Keep
            // the original disabled and verify the replacement by its own name.
            if !spec.disable_mcp.contains(name) {
                spec.disable_mcp.push(source.clone());
            }
            let mut n = 0;
            loop {
                let alias = format!("council_checked_{n}");
                if !configured.contains(&alias)
                    && !spec.mcp_servers.iter().any(|m| m.name == alias)
                    && !spec
                        .remote
                        .as_ref()
                        .is_some_and(|r| r.servers.contains(&alias))
                {
                    *name = alias;
                    break;
                }
                n += 1;
            }
            if let Some(prompt) = spec.system_append.as_mut() {
                prompt.push_str(&format!(
                    "\nUse MCP server {name} for {source} in this session.\n"
                ));
            }
        }
        spec.mcp_servers.push(McpServer {
            name: name.clone(),
            command: Some(helper.into()),
            url: None,
            enabled: true,
            args: vec!["checked-mcp".into(), source, probe.clone()],
            env: Default::default(),
        });
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Default)]
pub struct Inventory {
    // Older nodes don't recognize the checked-mcp subcommand.
    #[serde(default)]
    checked_mcp: bool,
    pub home: PathBuf,
    pub helper: PathBuf,
    pub features: Vec<String>,
    pub native: Vec<String>,
    pub configured: Vec<String>,
    pub servers: Vec<probe::Status>,
}

pub fn requirements(task: &str) -> Result<Vec<String>> {
    let mut names = vec![];
    for line in task
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Required MCP:"))
    {
        for n in line.split(',').map(str::trim) {
            if n.is_empty()
                || n.len() > 40
                || !n
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
            {
                bail!("Invalid required MCP server name");
            }
            if !names.iter().any(|s| s == n) {
                names.push(n.to_owned());
            }
        }
    }
    Ok(names)
}

pub fn task(text: &str, required: &Value) -> Result<String> {
    if required.is_null() {
        return Ok(text.into());
    }
    let names: Vec<String> = serde_json::from_value(required.clone())
        .context("required_mcp must be a list of server names")?;
    if names.is_empty() {
        return Ok(text.into());
    }
    if names.iter().any(|s| s.contains([',', '\n', '\r'])) {
        bail!("Invalid required MCP server name");
    }
    let result = format!("{text}\n\nRequired MCP: {}", names.join(", "));
    requirements(&result)?;
    Ok(result)
}

impl Inventory {
    pub fn require(&self, names: &[String]) -> Result<Vec<(String, String)>> {
        names.iter().map(|name| {
            let status = self.servers.iter().find(|s| s.name==*name)
                .with_context(||format!("Required MCP '{name}' isn't injected. Enable it in Shared tools on the worker device and allow it for this project."))?;
            if let Some(error) = &status.error { bail!("Required MCP '{name}' unavailable: {error}"); }
            let probe = status.probe.clone().filter(|_|status.tools>0).with_context(||format!("Required MCP '{name}' has no callable probe"))?;
            Ok((name.clone(),probe))
        }).collect()
    }
}

fn selected(s: Settings, off: &[String]) -> Result<Vec<McpServer>> {
    let mut servers = vec![];
    for m in s.mcp_servers {
        m.validate()?;
        if m.enabled && !off.contains(&m.name) {
            if servers.iter().any(|x: &McpServer| x.name == m.name) {
                bail!("Duplicate shared MCP server");
            }
            servers.push(m);
        }
    }
    Ok(servers)
}

fn settings() -> Result<Settings> {
    Settings::load(&crate::paths::Paths::from_env()?.settings_file())
        .map_err(|_| anyhow::anyhow!("Cannot read device Council settings"))
}

async fn scan(
    servers: Vec<McpServer>,
    required: Option<Vec<String>>,
) -> Result<Vec<probe::Status>> {
    let mut result = vec![];
    let mut jobs = tokio::task::JoinSet::new();
    for m in servers {
        if required
            .as_ref()
            .is_none_or(|names| names.contains(&m.name))
        {
            jobs.spawn(probe::inspect(m));
        } else {
            result.push(probe::Status {
                name: m.name,
                tools: 0,
                probe: None,
                error: Some("not probed".into()),
            });
        }
    }
    while let Some(job) = jobs.join_next().await {
        result.push(job?);
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

pub async fn device_inventory(
    program: String,
    cwd: String,
    off: Vec<String>,
    required: Option<Vec<String>>,
) -> Result<Inventory> {
    let kind = BackendKind::parse(&program)?;
    let exe = crate::node::find(&program).context("Worker CLI missing on device")?;
    // Remote app-server deliberately uses the device default, never a host path.
    let mut i = if kind == BackendKind::Codex {
        discovery::discover(&exe, None, Some(&crate::node::expand(&cwd))).await?
    } else {
        Inventory::default()
    };
    i.home = crate::node::expand("~");
    i.helper = std::env::current_exe()?;
    i.checked_mcp = true;
    i.servers = scan(selected(settings()?, &off)?, required).await?;
    Ok(i)
}

pub async fn inspect(
    st: &AppState,
    p: &Project,
    account: &crate::backends::Account,
    device: &str,
    cwd: Option<&str>,
    required: Option<Vec<String>>,
) -> Result<Inventory> {
    let off = &p.worker_tools.mcp_off;
    let kind = account.kind;
    if device.is_empty() {
        let settings = st.settings();
        let exe = crate::setup::find_cli(kind, &settings, &st.paths.home)?;
        let mut i = if kind == BackendKind::Codex {
            discovery::discover(
                &exe,
                account.folder.as_deref(),
                cwd.or(p.repo_path.as_deref()).map(std::path::Path::new),
            )
            .await?
        } else {
            Inventory::default()
        };
        i.servers = scan(selected(settings, off)?, required).await?;
        return Ok(i);
    }
    let d = crate::devices::get(device)?;
    let repo = crate::devices::repo_on(&d, &p.id)?;
    let req = json!({"op":"capabilities","program":kind.as_str(),"cwd":cwd.unwrap_or(&repo),"off":off,"required":required});
    let bytes = tokio::task::spawn_blocking(move || {
        crate::devices::run_blocking(&d, &req, Duration::from_secs(40))
    })
    .await?
    .with_context(|| {
        format!("Cannot verify MCP on {device}. Check the device and its Council version")
    })?;
    let inventory: Inventory = serde_json::from_slice(&bytes)
        .context("Invalid device inventory. Update Council on the device.")?;
    if !inventory.checked_mcp && required.as_ref().is_none_or(|names| !names.is_empty()) {
        bail!("Update Council on {device} to verify injected MCP tools before assignment");
    }
    Ok(inventory)
}

pub fn inject(program: &str, args: &mut Vec<String>, names: &[String]) -> Result<()> {
    let available = selected(settings()?, &[])?;
    let servers = names
        .iter()
        .map(|n| {
            available
                .iter()
                .find(|s| s.name == *n)
                .cloned()
                .with_context(|| format!("Device MCP '{n}' changed after preflight"))
        })
        .collect::<Result<Vec<_>>>()?;
    merge(program, args, &servers)
}

fn merge(program: &str, args: &mut Vec<String>, servers: &[McpServer]) -> Result<()> {
    match BackendKind::parse(program)? {
        BackendKind::Codex => {
            for m in servers {
                args.extend(codex::shared_overrides(m));
            }
        }
        BackendKind::Claude => {
            let flag = |s: &str| {
                args.iter()
                    .position(|a| a == s)
                    .map(|i| i + 1)
                    .filter(|i| *i < args.len())
                    .context("Missing Claude MCP configuration")
            };
            let cfg = flag("--mcp-config")?;
            let allowed = flag("--allowedTools")?;
            let mut json: Value = serde_json::from_str(&args[cfg])?;
            let extra: Value = serde_json::from_str(&claude::mcp_config_json(None, servers))?;
            for m in servers {
                json["mcpServers"][&m.name] = extra["mcpServers"][&m.name].clone();
                args[allowed].push_str(&format!(",mcp__{}", m.name));
            }
            args[cfg] = json.to_string();
        }
    }
    Ok(())
}

/// Check the actual session, independently of settings, CLI inventory and probe success.
pub fn verify_session(rows: &Value, expected: &[(String, String)]) -> Result<()> {
    let rows = rows
        .as_array()
        .context("CLI did not report session MCP tools")?;
    for (server, tool) in expected {
        let row = rows
            .iter()
            .find(|r| r["name"] == *server)
            .with_context(|| format!("MCP '{server}' was not injected into the worker session"))?;
        let tools = &row["tools"];
        let present = tools
            .get(tool)
            .is_some_and(|v| v.is_object() && !probe::unavailable(v))
            || tools.as_array().is_some_and(|a| {
                a.iter().any(|v| {
                    !probe::unavailable(v)
                        && (v["name"] == *tool || v["name"] == format!("mcp__{server}__{tool}"))
                })
            });
        if !present
            || probe::unavailable(row)
            || row["status"]
                .as_str()
                .is_some_and(|s| s != "connected" && s != "ready")
        {
            bail!("MCP '{server}' did not expose callable '{tool}' in the worker session");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> McpServer {
        serde_json::from_value(json!({"name":"blender","command":"/device/bin/blender-mcp","env":{"LOCAL":"device only"}})).unwrap()
    }

    #[test]
    fn requirements_survive_restart_but_readiness_does_not() {
        let saved = task("Check scene", &json!(["blender"])).unwrap();
        let names = requirements(&saved).unwrap();
        let mut inv = Inventory::default();
        inv.native = names.clone();
        assert!(inv.require(&names).is_err(), "paired only");
        inv.servers.push(probe::Status {
            name: "blender".into(),
            tools: 1,
            probe: Some("get_scene_info".into()),
            error: None,
        });
        assert!(inv.require(&names).is_ok());
        inv.servers[0].tools = 0;
        assert!(inv.require(&requirements(&saved).unwrap()).is_err());
        assert!(task("brief", &json!(["x\nmalicious"])).is_err());
    }

    #[test]
    fn actual_session_must_expose_required_tools() {
        let need = vec![("blender".into(), "get_scene_info".into())];
        for rows in [
            json!([]),
            json!([{"name":"blender","enabled":true,"tools":{}}]),
            json!([{"name":"blender","status":"failed","tools":[{"name":"get_scene_info"}]}]),
        ] {
            assert!(verify_session(&rows, &need).is_err());
        }
        assert!(verify_session(
            &json!([{"name":"blender","tools":{"get_scene_info":{}}}]),
            &need
        )
        .is_ok());
        assert!(verify_session(
            &json!([{"name":"blender","status":"connected","tools":[{"name":"get_scene_info"}]}]),
            &need
        )
        .is_ok());
    }

    #[test]
    fn paired_firefox_must_be_available_to_the_worker_after_injection() {
        let need = vec![("firefox".into(), "list_tabs".into())];
        for row in [
            json!({"name":"firefox","paired":true,"tools":{}}),
            json!({"name":"firefox","paired":true,"available":false,"tools":{"list_tabs":{}}}),
            json!({"name":"firefox","paired":true,"tools":{"navigate":{}}}),
            json!({"name":"firefox","status":"connected","tools":[{"name":"list_tabs","enabled":false}]}),
            json!({"name":"firefox","paired":true,"tools":{"list_tabs":{"available":false}}}),
        ] {
            assert!(verify_session(&json!([row]), &need).is_err());
        }
        assert!(verify_session(&json!([{"name":"firefox","status":"connected","tools":[{"name":"mcp__firefox__list_tabs"}]}]),&need).is_ok());
    }

    #[test]
    fn device_only_configuration_and_project_denials() {
        let mut s = Settings::default();
        s.mcp_servers = vec![server()];
        assert!(selected(s.clone(), &["blender".into()]).unwrap().is_empty());
        s.mcp_servers[0].enabled = false;
        assert!(selected(s, &[]).unwrap().is_empty());
        let mut c = vec![
            "--allowedTools".into(),
            "mcp__council__*".into(),
            "--mcp-config".into(),
            json!({"mcpServers":{"council":{"command":"/device/council"}}}).to_string(),
        ];
        merge("claude", &mut c, &[server()]).unwrap();
        assert!(c[1].contains("mcp__blender"));
        assert!(c[3].contains("/device/council") && c[3].contains("/device/bin/blender-mcp"));
        let mut x = vec![];
        merge("codex", &mut x, &[server()]).unwrap();
        assert!(x.iter().any(|v| v == "mcp_servers.blender.enabled=true"));
        assert!(x.iter().any(|v| v.contains("/device/bin/blender-mcp")));
    }
}
