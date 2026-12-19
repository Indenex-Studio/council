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
        let digest = args.next().context("missing configuration fingerprint")?;
        let m = Binding {
            name: name.clone(),
            alias: name,
            digest,
        }
        .resolve(&selected(settings()?, &[])?)?;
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

/// Pin the exact device-local definition without transmitting command arguments,
/// environment, or endpoint. Only the SSH node and checked helper need this data.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub name: String,
    pub alias: String,
    pub digest: String,
}

impl Binding {
    pub fn new(m: &McpServer) -> Self {
        use sha2::{Digest, Sha256};
        let encoded =
            serde_json::to_vec(m).expect("MCP definitions contain only strings and booleans");
        Self {
            name: m.name.clone(),
            alias: m.name.clone(),
            digest: format!("{:x}", Sha256::digest(encoded)),
        }
    }

    fn resolve(&self, available: &[McpServer]) -> Result<McpServer> {
        let mut m = available
            .iter()
            .find(|s| s.enabled && s.name == self.name && Self::new(s).digest == self.digest)
            .cloned()
            .with_context(|| format!("Device MCP '{}' changed after preflight", self.name))?;
        m.name = self.alias.clone();
        m.validate()?;
        Ok(m)
    }
}

/// Native transports are never substitutes for Shared tools. Disable collisions
/// even for optional servers and inject the selected definition under a free name.
pub fn bind(
    spec: &mut crate::backends::LaunchSpec,
    configured: &[String],
    bindings: &[Binding],
) -> Result<()> {
    if spec.remote.is_none()
        && (spec.account.kind == BackendKind::Codex || !bindings.is_empty())
        && (spec.mcp_servers.len() != bindings.len()
            || spec
                .mcp_servers
                .iter()
                .any(|m| !bindings.iter().any(|b| b.name == m.name)))
    {
        bail!("Worker MCP selection changed during preflight");
    }
    let mut occupied = configured.to_vec();
    occupied.extend(bindings.iter().map(|b| b.name.clone()));
    let mut next = 0;
    for binding in bindings {
        let mut b = binding.clone();
        let name = &b.name;
        if spec.account.kind == BackendKind::Codex && configured.contains(name) {
            if !spec.disable_mcp.contains(name) {
                spec.disable_mcp.push(name.clone());
            }
            loop {
                let alias = format!("council_checked_{next}");
                next += 1;
                if !occupied.contains(&alias) {
                    b.alias = alias;
                    break;
                }
            }
            if let Some(prompt) = spec.system_append.as_mut() {
                prompt.push_str(&format!(
                    "\nUse MCP server {} for {name} in this session.\n",
                    b.alias
                ));
            }
        }
        let required = spec.required_probes.iter_mut().find(|(n, _)| n == name);
        if let Some(r) = &mut spec.remote {
            if required.is_none() {
                r.servers.push(b);
                continue;
            }
        } else {
            let m = b.resolve(&spec.mcp_servers)?;
            spec.mcp_servers.retain(|m| &m.name != name);
            if required.is_none() {
                spec.mcp_servers.push(m);
                continue;
            }
        }
        if let Some((visible, probe)) = required {
            let helper = spec
                .mcp
                .as_ref()
                .context("Missing Council connector helper")?
                .command
                .to_str()
                .context("Invalid helper path")?;
            *visible = b.alias.clone();
            spec.mcp_servers.push(McpServer {
                name: b.alias,
                command: Some(helper.into()),
                url: None,
                enabled: true,
                args: vec!["checked-mcp".into(), b.name, probe.clone(), b.digest],
                env: Default::default(),
            });
        }
    }
    for (name, _) in &spec.required_probes {
        if name != "council"
            && !spec
                .mcp_servers
                .iter()
                .any(|m| &m.name == name && m.args.first().is_some_and(|a| a == "checked-mcp"))
        {
            bail!("Required MCP '{name}' excluded by worker policy");
        }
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
    pub bindings: Vec<Binding>,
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
    let servers = selected(settings()?, &off)?;
    i.bindings = servers.iter().map(Binding::new).collect();
    i.servers = scan(servers, required).await?;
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
        let servers = selected(settings, off)?;
        i.bindings = servers.iter().map(Binding::new).collect();
        i.servers = scan(servers, required).await?;
        return Ok(i);
    }
    let d = crate::devices::get(device)?;
    let repo = crate::devices::repo_on(&d, &p.id)?;
    let req = json!({"op":"capabilities","program":kind.as_str(),"cwd":cwd.unwrap_or(&repo),"off":off,"required":required});
    // Keep the SSH child owned by the discovery future. Dropping a blocking
    // task on cancellation would leave the device probe running.
    let plan = crate::devices::node_plan(&d, &req, &[]);
    let mut cmd = plan.to_command();
    cmd.stdin(std::process::Stdio::piped());
    let bytes = tokio::time::timeout(
        Duration::from_secs(40),
        discovery::output(&mut cmd, plan.preamble.as_deref()),
    )
    .await
    .context("Device discovery timed out")?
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

pub fn inject(program: &str, args: &mut Vec<String>, bindings: &[Binding]) -> Result<()> {
    let available = selected(settings()?, &[])?;
    let servers = bindings
        .iter()
        .map(|b| b.resolve(&available))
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
    fn changed_command_endpoint_or_environment_invalidates_binding() {
        let original = server();
        let binding = Binding::new(&original);
        assert_eq!(binding.resolve(&[original.clone()]).unwrap(), original);
        let mut changed = original.clone();
        changed.env.insert("LOCAL".into(), "replaced".into());
        assert!(binding.resolve(&[changed]).is_err());
        let mut changed = original.clone();
        changed.command = Some("other".into());
        assert!(binding.resolve(&[changed]).is_err());
        let mut http: McpServer =
            serde_json::from_value(json!({"name":"blender","url":"http://localhost:81"})).unwrap();
        let pin = Binding::new(&http);
        http.url = Some("http://localhost:82".into());
        assert!(pin.resolve(&[http]).is_err());
        assert!(!serde_json::to_string(&binding)
            .unwrap()
            .contains("device only"));
    }

    #[test]
    fn optional_native_collisions_use_only_the_pinned_shared_transport() {
        use crate::backends::{Account, LaunchSpec, RemoteTarget};
        for remote in [true, false] {
            for m in [
                server(),
                serde_json::from_value(json!({"name":"blender","url":"http://127.0.0.1:9999/mcp"}))
                    .unwrap(),
            ] {
                let a = Account {
                    id: "a".into(),
                    kind: BackendKind::Codex,
                    name: "fixture".into(),
                    folder: None,
                };
                let mut spec = LaunchSpec::chat_seat("unused".into(), a, "/fixture".into());
                if remote {
                    spec.remote = Some(RemoteTarget {
                        device: Default::default(),
                        servers: vec![],
                        cwd: "/fixture".into(),
                        forwards: vec![],
                    });
                } else {
                    spec.mcp_servers.push(m.clone());
                }
                bind(&mut spec, &["blender".into()], &[Binding::new(&m)]).unwrap();
                assert_eq!(spec.disable_mcp, ["blender"]);
                let actual = if let Some(r) = spec.remote {
                    r.servers[0].resolve(&[m.clone()]).unwrap()
                } else {
                    spec.mcp_servers.remove(0)
                };
                assert_eq!(actual.name, "council_checked_0");
                assert_eq!(actual.command, m.command);
                assert_eq!(actual.url, m.url);
                assert_eq!(actual.env, m.env);
            }
        }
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
