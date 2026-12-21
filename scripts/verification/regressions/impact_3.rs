// Run the offline harness documented in impact.rs with this file as its [lib] path.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::json;

#[test]
fn impact_3_cargo_shared_changes_override_member_impact() {
    let manifests = [
        (
            "native/Cargo.toml",
            r#"[workspace]
members = ["3d", "viewer", "tools"]
[workspace.dependencies]
renderer = { path = "3d" }"#,
        ),
        ("native/3d/Cargo.toml", "[package]\nname = 'renderer'"),
        (
            "native/viewer/Cargo.toml",
            "[package]\nname = 'viewer'\n[dependencies]\nrenderer.workspace = true",
        ),
        ("native/tools/Cargo.toml", "[package]\nname = 'tools'"),
    ];

    // The member source sorts before Cargo.lock and Cargo.toml, after .cargo/.
    let source = "native/3d/src/lib.rs";
    let member = impact::impact(&manifests, &[source], true);
    assert_eq!(member["fallback"], false, "{member}");
    assert_eq!(member["affected"], json!(["native/3d", "native/viewer"]));
    assert_eq!(
        member["edges"],
        json!([{"from": "native/viewer", "to": "native/3d"}])
    );

    for shared in [
        "native/Cargo.lock",
        "native/Cargo.toml",
        "native/.cargo/config.toml",
        "native/.cargo/config",
    ] {
        let report = impact::impact(&manifests, &[source, shared], true);
        assert_eq!(report["fallback"], true, "{shared}: {report}");
        assert_eq!(report["reason"], "shared or unknown change", "{shared}");
        assert_eq!(
            report["roots"],
            json!(["native", "native/3d", "native/tools", "native/viewer"]),
            "{shared}"
        );
        assert_eq!(report["affected"], report["roots"], "{shared}");
        assert_eq!(report["edges"], json!([]), "{shared}");
        assert_eq!(report["advisory_only"], true, "{shared}");
        assert_eq!(report["scope"], "full_project", "{shared}");
        assert_eq!(report["requirements"], json!(["full"]), "{shared}");
        assert_eq!(impact::impact(&manifests, &[shared, source], true), report, "{shared}");
        assert_eq!(impact::impact(&manifests, &[shared], true), report, "{shared}");
    }
}
