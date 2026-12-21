// Use the offline Cargo harness in impact.rs with this file as [lib].path.
// Filter on `impact_1_` to run only these regressions.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::{json, Value};

// The workspace key, package name and directory differ. A separate member
// named "codec" must stay unrelated despite matching the dependency key.
const WORKSPACE: [(&str, &str); 5] = [
    (
        "game/Cargo.toml",
        r#"[workspace]
members = ["cli", "codec", "libs/format", "tools/import"]
[workspace.dependencies]
codec = { package = "asset-format", path = "libs/format" }
"#,
    ),
    (
        "game/tools/import/Cargo.toml",
        r#"[package]
name = "asset-import"
[dependencies]
codec = { workspace = true }
"#,
    ),
    (
        "game/cli/Cargo.toml",
        r#"[package]
name = "cli"
[dependencies]
importer = { package = "asset-import", path = "../tools/import" }
"#,
    ),
    (
        "game/libs/format/Cargo.toml",
        "[package]\nname = 'asset-format'",
    ),
    ("game/codec/Cargo.toml", "[package]\nname = 'codec'"),
];

const CHANGE: &[&str] = &["game/libs/format/src/lib.rs"];

fn assert_full_checks(report: &Value) {
    assert_eq!(report["scope"], "full_project");
    assert_eq!(report["requirements"], json!(["full"]));
    assert_eq!(report["advisory_only"], true);
}

#[test]
fn impact_1_follows_inherited_and_direct_renames() {
    let report = impact::impact(&WORKSPACE, CHANGE, true);
    assert_full_checks(&report);
    assert_eq!(report["fallback"], false, "{report}");
    assert_eq!(report["reason"], Value::Null);
    assert_eq!(
        report["edges"],
        json!([
            {"from": "game/cli", "to": "game/tools/import"},
            {"from": "game/tools/import", "to": "game/libs/format"}
        ])
    );
    assert_eq!(
        report["affected"],
        json!(["game/cli", "game/libs/format", "game/tools/import"])
    );

    let mut reversed = WORKSPACE;
    reversed.reverse();
    assert_eq!(impact::impact(&reversed, CHANGE, true), report);

    let unrelated = impact::impact(&WORKSPACE, &["game/codec/src/lib.rs"], true);
    assert_eq!(unrelated["affected"], json!(["game/codec"]));
}

#[test]
fn impact_1_uncertain_inheritance_discards_even_resolved_edges() {
    // The package exists, but only "codec" is a workspace dependency key.
    let mut wrong_key = WORKSPACE;
    wrong_key[1].1 = r#"[package]
name = "asset-import"
[dependencies]
asset-format = { workspace = true }
"#;

    for (files, complete, reason) in [
        (wrong_key, true, "unresolved local reference"),
        (WORKSPACE, false, "incomplete snapshot"),
    ] {
        let report = impact::impact(&files, CHANGE, complete);
        assert_full_checks(&report);
        assert_eq!(report["fallback"], true, "{report}");
        assert_eq!(report["reason"], reason);
        assert_eq!(report["edges"], json!([]));
        assert_eq!(
            report["roots"],
            json!([
                "game",
                "game/cli",
                "game/codec",
                "game/libs/format",
                "game/tools/import"
            ])
        );
        assert_eq!(report["affected"], report["roots"]);
    }
}
