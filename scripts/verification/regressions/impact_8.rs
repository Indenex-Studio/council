// Use the offline scratch manifest in impact.rs with this file as the library
// path and the test filter impact_8.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::json;

#[test]
fn impact_8_go_workspace_does_not_hide_an_enclosing_module() {
    let mut manifests = vec![
        (
            "apps/go.work",
            "go 1.22\nuse ./client\nuse ./lib\nuse ./other",
        ),
        (
            "apps/client/go.mod",
            "module example.test/apps/client\nrequire example.test/apps/lib v1.0.0",
        ),
        ("apps/lib/go.mod", "module example.test/apps/lib"),
        ("apps/other/go.mod", "module example.test/apps/other"),
    ];
    let package = "apps/lib/codec/decode.go";
    let edge = json!([{"from": "apps/client", "to": "apps/lib"}]);

    // A workspace alone does not own its members' packages.
    let member = impact::impact(&manifests, &[package], true);
    assert_eq!(member["fallback"], false, "{member}");
    assert_eq!(member["affected"], json!(["apps/client", "apps/lib"]));
    assert_eq!(member["edges"], edge);

    // The same package path now fits both module roots. The intervening
    // go.work must not stop the ancestor search or invalidate unrelated files.
    manifests.push(("go.mod", "module example.test"));
    let host = "api/server.go";
    let outer = impact::impact(&manifests, &[host], true);
    assert_eq!(outer["fallback"], false, "{outer}");
    assert_eq!(outer["affected"], json!(["."]));
    assert_eq!(outer["edges"], edge);

    let ambiguous = impact::impact(&manifests, &[package], true);
    assert_eq!(ambiguous["fallback"], true, "{ambiguous}");
    assert_eq!(ambiguous["reason"], "ambiguous project or reference");
    assert_eq!(
        ambiguous["roots"],
        json!([".", "apps", "apps/client", "apps/lib", "apps/other"])
    );
    assert_eq!(ambiguous["affected"], ambiguous["roots"]);
    assert_eq!(ambiguous["edges"], json!([]));
    assert_eq!(ambiguous["scope"], "full_project");
    assert_eq!(ambiguous["requirements"], json!(["full"]));
    assert_eq!(ambiguous["advisory_only"], true);

    // One uncertain package invalidates the whole batch, including the
    // already resolved host change and client dependency.
    assert_eq!(impact::impact(&manifests, &[host, package], true), ambiguous);
    manifests.reverse();
    assert_eq!(impact::impact(&manifests, &[package, host], true), ambiguous);
}
