//! Use the offline Cargo recipe in impact.rs with `[lib].path` pointing here.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::{json, Value};

fn helper_change(declaration: &str) -> Value {
    // A valid edge before the tested table makes a partial graph observable.
    let app = format!(
        "[package]
name = 'app'
[dependencies.base]
path = '../base'
{declaration}"
    );
    let manifests = [
        ("app/Cargo.toml", app.as_str()),
        ("base/Cargo.toml", "[package]\nname = 'base'"),
        ("helper/Cargo.toml", "[package]\nname = 'helper'"),
        ("other/Cargo.toml", "[package]\nname = 'other'"),
    ];
    let report = impact::impact(&manifests, &["helper/src/lib.rs"], true);
    assert_eq!(report["scope"], "full_project");
    assert_eq!(report["requirements"], json!(["full"]));
    assert_eq!(report["advisory_only"], true);
    assert_eq!(report["roots"], json!(["app", "base", "helper", "other"]));
    report
}

#[test]
fn impact_2_build_and_dev_paths_propagate_to_the_consumer() {
    for declaration in [
        "[build-dependencies]\nhelper = { path = '../helper' }",
        "[dev-dependencies.helper]\npath = '../helper'",
    ] {
        let report = helper_change(declaration);
        assert_eq!(report["fallback"], false, "{declaration}: {report}");
        assert_eq!(
            report["edges"],
            json!([{"from": "app", "to": "base"}, {"from": "app", "to": "helper"}])
        );
        assert_eq!(report["affected"], json!(["app", "helper"]));
    }
}

#[test]
fn impact_2_target_conditions_discard_partial_edges_and_retain_all_roots() {
    for declaration in [
        "[target.'cfg(windows)'.dependencies]\nhelper = { path = '../helper' }",
        "[target.'cfg(unix)'.build-dependencies]\nhelper = { path = '../helper' }",
        "[target.'cfg(windows)'.dev-dependencies.helper]\npath = '../helper'",
    ] {
        let report = helper_change(declaration);
        assert_eq!(report["fallback"], true, "{declaration}: {report}");
        assert_eq!(report["reason"], "unsupported or dynamic manifest");
        assert_eq!(report["edges"], json!([]));
        assert_eq!(report["affected"], report["roots"]);
    }
}
