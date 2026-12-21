// Use the offline Cargo recipe in impact.rs with this file as the library path.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::{json, Value};

fn workspace(tools: &str) -> [(&str, &str); 6] {
    [
        (
            "package.json",
            r#"{"workspaces":["app","fixtures","host","plugin","tools"]}"#,
        ),
        (
            "app/package.json",
            r#"{"name":"app","optionalDependencies":{"plugin":"file:../plugin"}}"#,
        ),
        (
            "plugin/package.json",
            r#"{
                "name":"plugin",
                "peerDependencies":{"@demo/host":"workspace:^"},
                "peerDependenciesMeta":{"@demo/host":{"optional":true}}
            }"#,
        ),
        (
            "host/package.json",
            r#"{"name":"@demo/host","devDependencies":{"fixtures":"file:../fixtures"}}"#,
        ),
        ("fixtures/package.json", r#"{"name":"fixtures"}"#),
        ("tools/package.json", tools),
    ]
}

fn assert_full_checks(report: &Value) {
    assert_eq!(report["scope"], "full_project");
    assert_eq!(report["requirements"], json!(["full"]));
    assert_eq!(report["advisory_only"], true);
    assert_eq!(
        report["roots"],
        json!([".", "app", "fixtures", "host", "plugin", "tools"])
    );
}

#[test]
fn npm_optional_peer_and_dev_dependencies_propagate_to_consumers_only() {
    let files = workspace("{}");
    for (change, affected) in [
        (
            "fixtures/data.js",
            json!(["app", "fixtures", "host", "plugin"]),
        ),
        ("host/src/index.ts", json!(["app", "host", "plugin"])),
        ("plugin/index.js", json!(["app", "plugin"])),
        ("app/main.ts", json!(["app"])),
        ("tools/check.js", json!(["tools"])),
    ] {
        let report = impact::impact(&files, &[change], true);
        assert_full_checks(&report);
        assert_eq!(report["fallback"], false, "{change}: {report}");
        assert_eq!(report["reason"], Value::Null);
        assert_eq!(report["affected"], affected, "{change}");
        assert_eq!(
            report["edges"],
            json!([
                {"from":"app","to":"plugin"},
                {"from":"host","to":"fixtures"},
                {"from":"plugin","to":"host"}
            ])
        );
    }
}

#[test]
fn npm_uncertainty_discards_even_resolved_edges() {
    // Tools sorts after the valid chain. Even an unrelated failure invalidates it.
    let unresolved = "unresolved local reference";
    for (tools, complete, reason) in [
        (
            r#"{"optionalDependencies":{"missing":"file:../missing"}}"#,
            true,
            unresolved,
        ),
        (
            r#"{"peerDependencies":{"@demo/host":"^1.0.0"}}"#,
            true,
            unresolved,
        ),
        (
            r#"{"devDependencies":{"missing":"workspace:*"}}"#,
            true,
            unresolved,
        ),
        ("{}", false, "incomplete snapshot"),
    ] {
        let report = impact::impact(&workspace(tools), &["fixtures/data.js"], complete);
        assert_full_checks(&report);
        assert_eq!(report["fallback"], true, "{tools}: {report}");
        assert_eq!(report["reason"], reason, "{tools}");
        assert_eq!(report["edges"], json!([]), "{tools}");
        assert_eq!(report["affected"], report["roots"], "{tools}");
    }
}
