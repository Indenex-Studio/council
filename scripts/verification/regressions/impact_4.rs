//! Use the offline Cargo recipe in impact.rs with this file as the library path.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::{json, Value};

fn analyze(alias: &str, change: &str) -> Value {
    // The alias key also names a real sibling. Only the file path identifies the shim.
    let current = json!({
        "name": "@acme/core",
        "version": "1.0.0",
        "dependencies": {"@legacy/core": alias}
    })
    .to_string();
    let mut files = [
        (
            "package.json",
            r#"{"private":true,"workspaces":["app","current","legacy","shim"]}"#,
        ),
        (
            "app/package.json",
            r#"{"name":"@acme/app","dependencies":{"@acme/core":"workspace:^"}}"#,
        ),
        ("current/package.json", current.as_str()),
        (
            "legacy/package.json",
            r#"{"name":"@legacy/core","version":"1.0.0"}"#,
        ),
        (
            "shim/package.json",
            r#"{"name":"@acme/shim","version":"1.0.0"}"#,
        ),
    ];
    let report = impact::impact(&files, &[change], true);
    files.reverse();
    assert_eq!(report, impact::impact(&files, &[change], true));
    assert_eq!(report["scope"], "full_project");
    assert_eq!(report["requirements"], json!(["full"]));
    assert_eq!(report["advisory_only"], true);
    report
}

#[test]
fn impact_4_scoped_workspace_and_renamed_file_dependency() {
    let report = analyze("file:../shim", "shim/src/index.ts");
    assert_eq!(report["fallback"], false, "{report}");
    assert_eq!(report["reason"], Value::Null);
    assert_eq!(
        report["edges"],
        json!([
            {"from": "app", "to": "current"},
            {"from": "current", "to": "shim"}
        ])
    );
    assert_eq!(report["affected"], json!(["app", "current", "shim"]));

    let sibling = analyze("file:../shim", "legacy/src/index.ts");
    assert_eq!(sibling["affected"], json!(["legacy"]));
}

#[test]
fn impact_4_unresolved_alias_discards_the_scoped_workspace_edge() {
    // Even when both names exist locally, these aliases need package manager resolution.
    for alias in ["npm:@acme/shim@^1.0.0", "workspace:@acme/shim@*"] {
        let report = analyze(alias, "shim/src/index.ts");
        assert_eq!(report["fallback"], true, "{alias}: {report}");
        assert_eq!(report["reason"], "unresolved local reference");
        assert_eq!(
            report["roots"],
            json!([".", "app", "current", "legacy", "shim"])
        );
        assert_eq!(report["affected"], report["roots"]);
        assert_eq!(report["edges"], json!([]));
    }
}
