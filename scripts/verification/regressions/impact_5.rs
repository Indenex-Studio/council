//! Use the scratch manifest documented in `impact.rs` with this file as its
//! `[lib]` path. Run `cargo test --offline -j1 --lib npm_workspace` there.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::{json, Value};

const ROOT: &str = r#"{"workspaces":["tools"]}"#;
const WEB: &str = r#"{"workspaces":{"packages":["packages/app","packages/lib"]}}"#;

fn report(root: &str, web: &str) -> Value {
    let mut manifests = [
        ("package.json", root),
        ("tools/package.json", r#"{"name":"tools"}"#),
        ("web/package.json", web),
        (
            "web/packages/app/package.json",
            r#"{"name":"app","dependencies":{"lib":"workspace:*"}}"#,
        ),
        ("web/packages/lib/package.json", r#"{"name":"lib"}"#),
    ];
    let changed = ["web/packages/lib/src/index.ts"];
    let result = impact::impact(&manifests, &changed, true);
    manifests.reverse();
    assert_eq!(impact::impact(&manifests, &changed, true), result);
    assert_eq!(
        result["roots"],
        json!([".", "tools", "web", "web/packages/app", "web/packages/lib"])
    );
    assert_eq!(result["scope"], "full_project");
    assert_eq!(result["requirements"], json!(["full"]));
    assert_eq!(result["advisory_only"], true);
    result
}

fn assert_fallback(result: Value, reason: &str) {
    assert_eq!(result["fallback"], true, "{result}");
    assert_eq!(result["reason"], reason);
    assert_eq!(result["affected"], result["roots"]);
    assert_eq!(result["edges"], json!([]));
}

#[test]
fn npm_workspace_star_version_resolves_for_literal_members() {
    let result = report(ROOT, WEB);
    assert_eq!(result["fallback"], false, "{result}");
    assert_eq!(result["reason"], Value::Null);
    assert_eq!(
        result["edges"],
        json!([{"from":"web/packages/app","to":"web/packages/lib"}])
    );
    assert_eq!(
        result["affected"],
        json!(["web/packages/app", "web/packages/lib"])
    );
}

#[test]
fn npm_workspace_globs_fail_even_with_matching_packages() {
    for web in [
        r#"{"workspaces":["packages/*"]}"#,
        // Ignoring a trailing glob would leave an apparently valid dependency.
        r#"{"workspaces":{"packages":["packages/app","packages/lib","packages/*"]}}"#,
    ] {
        assert_fallback(report(ROOT, web), "unsafe or nonliteral path");
    }
}

#[test]
fn npm_workspace_membership_must_have_one_owner() {
    // The outer workspace claims either a member of web or web itself.
    for root in [
        r#"{"workspaces":["tools","web/packages/lib"]}"#,
        r#"{"workspaces":["tools","web"]}"#,
    ] {
        assert_fallback(report(root, WEB), "ambiguous project or reference");
    }
}

#[test]
fn npm_workspace_build_script_makes_parent_ownership_ambiguous() {
    let web = r#"{
        "workspaces":{"packages":["packages/app","packages/lib"]},
        "scripts":{"build":"tsc"}
    }"#;
    assert_fallback(report(ROOT, web), "ambiguous project or reference");
}
