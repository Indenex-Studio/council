//! Strict discovery for a scoped Codex launch. Never echo CLI output or server settings.
use anyhow::{ensure, Context, Result};
use std::process::Output;

pub fn parse(
    features: std::io::Result<Output>,
    servers: std::io::Result<Output>,
) -> Result<(Vec<String>, Vec<String>)> {
    let features = features.context("Cannot discover Codex features")?;
    let servers = servers.context("Cannot discover Codex MCP servers")?;
    ensure!(
        features.status.success() && servers.status.success(),
        "Codex tool discovery failed. Scoped launch refused."
    );
    let invalid = "Invalid Codex feature list";
    let mut names = Vec::new();
    for row in std::str::from_utf8(&features.stdout)
        .context(invalid)?
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let columns: Vec<_> = row.split_whitespace().collect();
        let name = columns[0];
        ensure!(
            columns.len() >= 3
                && matches!(columns.last(), Some(&"true" | &"false"))
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                && !names.iter().any(|s| s == name),
            invalid
        );
        names.push(name.to_owned());
    }
    ensure!(!names.is_empty(), invalid);
    #[derive(serde::Deserialize)]
    struct Server {
        name: String,
        enabled: bool,
    }
    let entries: Vec<Server> = serde_json::from_slice(&servers.stdout)
        .map_err(|_| anyhow::anyhow!("Invalid Codex MCP list"))?;
    let mut seen = std::collections::HashSet::new();
    let mut enabled = Vec::new();
    for s in entries {
        ensure!(
            !s.name.is_empty()
                && s.name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                && seen.insert(s.name.clone()),
            "Invalid or ambiguous MCP name"
        );
        if s.enabled {
            ensure!(
                s.name != "council",
                "Codex already has a server using Council's reserved name"
            );
            enabled.push(s.name)
        }
    }
    Ok((names, enabled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    fn out(code: i32, s: &str) -> std::io::Result<Output> {
        Ok(Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: s.as_bytes().to_vec(),
            stderr: b"private diagnostics".to_vec(),
        })
    }
    #[test]
    fn errors_and_denied_probes_are_not_empty_lists() {
        let features = || out(0, "apps stable true");
        let servers = || out(0, "[]");
        for res in [
            parse(Err(std::io::ErrorKind::PermissionDenied.into()), servers()),
            parse(features(), Err(std::io::ErrorKind::TimedOut.into())),
            parse(out(1, "apps stable true"), servers()),
            parse(features(), out(1, "[]")),
        ] {
            assert!(!res.unwrap_err().to_string().contains("private diagnostics"));
        }
        for bad in [
            "",
            "permission denied",
            "apps stable true\nmalformed",
            "apps stable maybe",
        ] {
            assert!(parse(out(0, bad), servers()).is_err())
        }
        for bad in [
            "",
            "null",
            "{}",
            "[{}]",
            r#"[{"name":"x"}]"#,
            r#"[{"enabled":true,"name":"bad.name"}]"#,
            r#"[{"enabled":true,"name":"council"}]"#,
        ] {
            assert!(parse(features(), out(0, bad)).is_err(), "{bad}")
        }
        assert_eq!(parse(features(), servers()).unwrap().1.len(), 0);
        assert_eq!(
            parse(
                features(),
                out(
                    0,
                    r#"[{"name":"browser","enabled":true},{"name":"off","enabled":false}]"#
                )
            )
            .unwrap()
            .1,
            ["browser"]
        );
    }
}
