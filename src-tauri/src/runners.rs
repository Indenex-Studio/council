//! CI runners on your computers (GitHub self-hosted runners, as systemd services): see which are
//! running, stop them while you game, start them elsewhere ("move the runners to the laptop").
//!
//! Council lists services matching Settings → Devices → Runner services (default `actions.runner.*`
//! and `hearthwood-d*`) and starts or stops them with `systemctl start|stop <unit>.service`, on
//! this computer directly and on a device through `council node`. User services (`systemctl
//! --user`, like the hearthwood-d* containers) need nothing more; for system services a one-time
//! polkit rule (`polkit_rule`) lets this user start and stop exactly those units without a password;
//! nothing else is given root.

use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::json;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Runner {
    pub unit: String,
    /// "active", "inactive", "failed", "activating"…
    pub state: String,
    /// A user service (`systemctl --user`, no password needed) rather than a system one.
    pub user: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComputerRunners {
    /// "" = this computer, else a device name.
    pub device: String,
    pub label: String,
    pub runners: Vec<Runner>,
    pub error: Option<String>,
}

/// A unit name Council may start or stop: plain characters and `.service`.
pub fn valid_unit(u: &str) -> bool {
    u.ends_with(".service") && u.len() < 200 && !u.starts_with('-') && u.chars().all(|c| c.is_ascii_alphanumeric() || "@._-".contains(c))
}

/// A pattern for `systemctl list-units`: unit characters plus `*`.
pub fn valid_pattern(p: &str) -> bool {
    !p.is_empty() && p.len() < 100 && !p.starts_with('-') && p.chars().all(|c| c.is_ascii_alphanumeric() || "@._-*".contains(c))
}

fn list_args(patterns: &[String], user: bool) -> Vec<String> {
    let mut a: Vec<String> = if user { vec!["--user".to_string()] } else { vec![] };
    a.extend(["list-units", "--type=service", "--all", "--no-legend", "--plain", "--no-pager", "--full"].iter().map(|s| s.to_string()));
    for p in patterns.iter().filter(|p| valid_pattern(p)) {
        a.push(if p.ends_with(".service") || p.ends_with('*') { p.clone() } else { format!("{p}*") });
    }
    a
}

/// `systemctl list-units --plain --no-legend` lines: "unit load active sub description".
pub fn parse_list(out: &str, user: bool) -> Vec<Runner> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let unit = f.next()?.trim_start_matches('●').to_string();
            let load = f.next()?;
            let active = f.next()?.to_string();
            // Masked services are switched off on purpose (e.g. the other computer's runner names): not runners here.
            (valid_unit(&unit) && load != "masked").then_some(Runner { unit, state: active, user })
        })
        .collect()
}

fn systemctl_here(args: &[String]) -> Result<String> {
    let out = std::process::Command::new("systemctl").args(args).stdin(std::process::Stdio::null()).output().context("systemctl isn't available here")?;
    if !out.status.success() {
        bail!("{}", explain(&String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn systemctl_on(device: &str, args: &[String]) -> Result<String> {
    let d = crate::devices::get(device)?;
    let out = crate::devices::run_blocking(&d, &json!({"op": "run", "program": "systemctl", "args": args}), Duration::from_secs(120)).map_err(|e| anyhow::anyhow!(explain(&e.to_string())))?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn explain(err: &str) -> String {
    let e = err.trim();
    if e.contains("Interactive authentication required") || e.contains("Access denied") || e.contains("authentication") {
        return "This computer doesn't let Council start or stop runner services yet. Add the one-time rule from Settings → Devices → Runners (it allows only these services).".into();
    }
    e.to_string()
}

fn run(device: &str, args: &[String]) -> Result<String> {
    if device.is_empty() {
        systemctl_here(args)
    } else {
        systemctl_on(device, args)
    }
}

/// Runner services on one computer: user services first, then system ones.
pub fn list(device: &str, patterns: &[String]) -> Result<Vec<Runner>> {
    let mut v = parse_list(&run(device, &list_args(patterns, true))?, true);
    if let Ok(out) = run(device, &list_args(patterns, false)) {
        v.extend(parse_list(&out, false));
    }
    Ok(v)
}

/// Start or stop runner services on one computer (all of them when `units` is empty).
pub fn set(device: &str, patterns: &[String], start: bool, units: &[String]) -> Result<Vec<Runner>> {
    let all = list(device, patterns)?;
    let pick: Vec<&Runner> = if units.is_empty() { all.iter().collect() } else { all.iter().filter(|r| units.contains(&r.unit)).collect() };
    for u in units {
        if !valid_unit(u) || !all.iter().any(|r| &r.unit == u) {
            bail!("{u} isn't one of the runner services on that computer");
        }
    }
    // Starting: skip system services that aren't set up to run (no point asking for a password).
    for user in [true, false] {
        let names: Vec<String> = pick.iter().filter(|r| r.user == user).filter(|r| !start || user || r.state != "inactive" || !units.is_empty()).map(|r| r.unit.clone()).collect();
        if names.is_empty() {
            continue;
        }
        let mut args: Vec<String> = if user { vec!["--user".into()] } else { vec![] };
        args.push(if start { "start" } else { "stop" }.into());
        args.push("--no-block".into());
        args.extend(names);
        run(device, &args)?;
    }
    std::thread::sleep(Duration::from_millis(800));
    list(device, patterns)
}

/// Every computer's runners (devices that can't be reached say so).
pub async fn overview(st: &AppState) -> Vec<ComputerRunners> {
    let s = st.settings();
    let patterns = s.runner_units.clone();
    let mut out = vec![];
    let here = crate::backup::device_name(&s);
    let p = patterns.clone();
    let r = tokio::task::spawn_blocking(move || list("", &p)).await.unwrap_or_else(|e| Err(e.into()));
    out.push(match r {
        Ok(runners) => ComputerRunners { device: String::new(), label: format!("This computer ({here})"), runners, error: None },
        Err(e) => ComputerRunners { device: String::new(), label: format!("This computer ({here})"), runners: vec![], error: Some(format!("{e:#}")) },
    });
    for d in s.devices {
        let (name, p) = (d.name.clone(), patterns.clone());
        let r = tokio::task::spawn_blocking(move || list(&name, &p)).await.unwrap_or_else(|e| Err(e.into()));
        out.push(match r {
            Ok(runners) => ComputerRunners { device: d.name.clone(), label: d.name.clone(), runners, error: None },
            Err(e) => ComputerRunners { device: d.name.clone(), label: d.name.clone(), runners: vec![], error: Some(format!("{e:#}")) },
        });
    }
    out
}

/// Stop the runners on every other computer and start them on `to` ("" = this one).
pub async fn move_to(st: &AppState, to: &str) -> Result<String> {
    let s = st.settings();
    if !to.is_empty() {
        crate::devices::get(to)?;
    }
    let patterns = s.runner_units.clone();
    let mut said = vec![];
    // Start where they're going first, so jobs aren't left with nowhere to run.
    let (t, p) = (to.to_string(), patterns.clone());
    let started = tokio::task::spawn_blocking(move || set(&t, &p, true, &[])).await??;
    said.push(format!("started {} on {}", started.iter().filter(|r| r.state == "active" || r.state == "activating").count(), if to.is_empty() { "this computer" } else { to }));
    let mut others: Vec<String> = s.devices.iter().map(|d| d.name.clone()).filter(|d| d != to).collect();
    if !to.is_empty() {
        others.insert(0, String::new());
    }
    for d in others {
        let (dd, p) = (d.clone(), patterns.clone());
        match tokio::task::spawn_blocking(move || set(&dd, &p, false, &[])).await? {
            Ok(r) => said.push(format!("stopped {} on {}", r.len(), if d.is_empty() { "this computer" } else { &d })),
            Err(e) => said.push(format!("couldn't stop them on {}: {e:#}", if d.is_empty() { "this computer" } else { &d })),
        }
    }
    Ok(said.join("; "))
}

/// The one-time rule (for /etc/polkit-1/rules.d/) that lets `user` start, stop and restart exactly
/// the runner services, without a password.
pub fn polkit_rule(user: &str, patterns: &[String]) -> String {
    let res: Vec<String> = patterns
        .iter()
        .filter(|p| valid_pattern(p))
        .map(|p| {
            let base = p.trim_end_matches(".service");
            let re = base.replace('.', "\\.").replace('*', "[A-Za-z0-9@._-]*");
            format!("/^{re}\\.service$/")
        })
        .collect();
    format!(
        "// Council: let {user} start and stop the CI runner services (and nothing else) without a password.\npolkit.addRule(function(action, subject) {{\n  if (action.id == \"org.freedesktop.systemd1.manage-units\" && subject.user == \"{user}\") {{\n    var unit = action.lookup(\"unit\") || \"\";\n    var verb = action.lookup(\"verb\");\n    var runner = [{}].some(function (re) {{ return re.test(unit); }});\n    if (runner && (verb == \"start\" || verb == \"stop\" || verb == \"restart\")) {{\n      return polkit.Result.YES;\n    }}\n  }}\n}});\n",
        res.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units_and_validates() {
        let out = "actions.runner.Indenex-Studio.gpu-2.service loaded active running GitHub Actions Runner (Indenex-Studio.gpu-2)\nhearthwood-d1.service loaded inactive dead Hearthwood CI runner 1\nhearthwood-d2.service masked inactive dead hearthwood-d2.service\n● bad;name.service loaded failed failed x\n";
        let r = parse_list(out, false);
        assert_eq!(r, vec![Runner { unit: "actions.runner.Indenex-Studio.gpu-2.service".into(), state: "active".into(), user: false }, Runner { unit: "hearthwood-d1.service".into(), state: "inactive".into(), user: false }]);
        assert!(!valid_unit("x.service; rm -rf"));
        assert!(!valid_unit("-x.service"));
        assert!(valid_pattern("hearthwood-d*"));
        assert!(!valid_pattern("a b"));
        assert_eq!(list_args(&["hearthwood-d".into(), "actions.runner.*".into()], true)[8..], ["hearthwood-d*".to_string(), "actions.runner.*".to_string()]);
    }

    #[test]
    fn polkit_rule_allows_only_runner_units() {
        let r = polkit_rule("ky", &["actions.runner.*".into(), "hearthwood-d*".into()]);
        assert!(r.contains(r#"subject.user == "ky""#));
        assert!(r.contains(r"/^actions\.runner\.[A-Za-z0-9@._-]*\.service$/"), "{r}");
        assert!(r.contains(r"/^hearthwood-d[A-Za-z0-9@._-]*\.service$/"));
        assert!(r.contains(r#"verb == "start" || verb == "stop" || verb == "restart""#));
    }
}
