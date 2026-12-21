//! Use the offline Cargo recipe in impact.rs with this file as the library
//! path and `--lib impact_7` to run only these regressions.
#![cfg(test)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use serde_json::{json, Value};

const WORK_RULE: &str = "replace example.test/lib => ./lib";
const APP_RULE: &str = "replace example.test/lib => ../lib";
const LIB: &str = "module example.test/lib";
const FORK: &str = "module example.test/fork";

fn report(work_rule: &str, app_rule: &str, fork_manifest: &str) -> Value {
    let work = format!("go 1.22\nuse ./app\nuse ./peer\n{work_rule}");
    let app = format!("module example.test/app\nrequire example.test/lib v1.0.0\n{app_rule}");
    let mut files = [
        ("go.work", work.as_str()),
        ("app/go.mod", app.as_str()),
        (
            "peer/go.mod",
            "module example.test/peer\nrequire example.test/lib v1.0.0",
        ),
        ("lib/go.mod", LIB),
        ("fork/go.mod", fork_manifest),
    ];
    let changes = ["lib/value.go"];
    let result = impact::impact(&files, &changes, true);
    files.reverse();
    assert_eq!(result, impact::impact(&files, &changes, true));
    assert_eq!(result["roots"], json!([".", "app", "fork", "lib", "peer"]));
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
fn impact_7_agreeing_replacements_link_each_consumer_once() {
    // Only app has its own replacement. Peer relies on go.work.
    let result = report(WORK_RULE, APP_RULE, FORK);
    assert_eq!(result["fallback"], false, "{result}");
    assert!(result["reason"].is_null());
    assert_eq!(result["affected"], json!(["app", "lib", "peer"]));
    assert_eq!(
        result["edges"],
        json!([{"from": "app", "to": "lib"}, {"from": "peer", "to": "lib"}])
    );
}

#[test]
fn impact_7_conflicting_replacements_never_guess_precedence() {
    // Even with both directories present, neither rule can mask a mismatched module.
    let local_fork = "replace example.test/lib => ../fork";
    let work_fork = "replace example.test/lib => ./fork";
    assert_fallback(
        report(WORK_RULE, local_fork, FORK),
        "unresolved local reference",
    );
    assert_fallback(
        report(work_fork, APP_RULE, FORK),
        "unresolved local reference",
    );

    // Two copies declaring the requested identity cannot be disambiguated offline.
    assert_fallback(
        report(WORK_RULE, local_fork, LIB),
        "ambiguous project or reference",
    );
}

#[test]
fn impact_7_module_rule_alone_cannot_resolve_a_peer() {
    // Losing the workspace rule must also discard the already resolved app edge.
    assert_fallback(report("", APP_RULE, FORK), "unresolved local reference");
}
