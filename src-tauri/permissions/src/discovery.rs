//! Strict discovery for each Codex launch. Never echo CLI output or server settings.
use anyhow::{ensure, Context, Result};
use std::process::Output;

pub fn parse(
    features: std::io::Result<Output>,
    servers: std::io::Result<Output>,
) -> Result<(Vec<String>, Vec<String>)> {
    let names = feature_names(features)?;
    let servers = servers.context("Cannot discover Codex MCP servers")?;
    ensure!(
        servers.status.success(),
        "Codex MCP discovery failed. Launch refused."
    );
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

pub fn feature_names(features: std::io::Result<Output>) -> Result<Vec<String>> {
    let features = features.context("Cannot discover Codex features")?;
    ensure!(
        features.status.success(),
        "Codex feature discovery failed. Launch refused."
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
    Ok(names)
}

/// Require an affirmative effective setting from the app-server before opening a scoped thread.
pub fn search_disabled(reply: &serde_json::Value) -> bool {
    let config = &reply["result"]["config"];
    let settings = [config.get("web_search"), config.get("webSearch")];
    reply.get("error").is_none()
        && settings.iter().any(Option::is_some)
        && settings.into_iter().flatten().all(|v| v == "disabled")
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
    fn effective_search_policy_must_be_verified() {
        use serde_json::json;
        for config in [
            json!({}),
            json!({"web_search":null}),
            json!({"web_search":"cached"}),
            json!({"webSearch":"live"}),
            json!({"web_search":"disabled","webSearch":"live"}),
        ] {
            assert!(!search_disabled(&json!({"result":{"config":config}})));
        }
        let mut reply = json!({"result":{"config":{"web_search":"disabled"}}});
        assert!(search_disabled(&reply));
        reply["error"] = json!({"message":"denied"});
        assert!(!search_disabled(&reply));
    }

    #[test]
    fn same_executable_different_inventories_and_denial() {
        let inventory = |folder: Option<&str>| {
            let probe = |args: &[&str]| {
                let exe = concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../tests/fakes/fake_codex_appserver.py"
                );
                let mut cmd = std::process::Command::new(exe);
                cmd.env_clear().env("PATH", "/usr/bin:/bin").args(args);
                if let Some(account) = folder {
                    cmd.env("CODEX_HOME", account);
                }
                cmd.output()
            };
            parse(
                probe(&["features", "list"]),
                probe(&["mcp", "list", "--json"]),
            )
        };
        let default = inventory(None).unwrap();
        assert_eq!(default.0, ["apps", "shell_tool"]);
        assert_eq!(default.1, ["rea", "refuse_me"]);
        let second = inventory(Some("fixture-second")).unwrap();
        assert_eq!(second.0, ["plugins"]);
        assert_eq!(second.1, ["second"]);
        assert!(inventory(Some("fixture-denied")).is_err());
        assert_eq!(inventory(None).unwrap(), default);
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
