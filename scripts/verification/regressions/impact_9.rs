// Test only. Standalone offline regression for the real impact module.
// Generated files and unowned root build scripts mixed with known sources must
// fall back to every known root (conservative), never narrow the result.
//
// Run offline from a scratch manifest whose [lib] path is this file and which
// depends only on serde_json = "=1.0.157" (see the header of impact.rs).
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use impact::impact;
use serde_json::{json, Value};

const CARGO: &[(&str, &str)] = &[
    ("Cargo.toml", "[workspace]\nmembers = [\"api\", \"shared\", \"other\"]\n[workspace.dependencies]\nshared = { path = \"shared\" }"),
    ("api/Cargo.toml", "[package]\nname = \"api\"\n[dependencies]\nshared.workspace = true"),
    ("shared/Cargo.toml", "[package]\nname = \"shared\""),
    ("other/Cargo.toml", "[package]\nname = \"other\""),
];
const CARGO_ROOTS: &[&str] = &[".", "api", "other", "shared"];

const NODE: &[(&str, &str)] = &[
    ("package.json", r#"{"workspaces":["app","lib"]}"#),
    ("app/package.json", r#"{"dependencies":{"lib":"workspace:*"}}"#),
    ("lib/package.json", r#"{"name":"lib"}"#),
];
const NODE_ROOTS: &[&str] = &[".", "app", "lib"];

const GO: &[(&str, &str)] = &[
    ("a/go.mod", "module example.com/a\ngo 1.21\n"),
    ("b/go.mod", "module example.com/b\ngo 1.21\n"),
];
const GO_ROOTS: &[&str] = &["a", "b"];

const DOTNET: &[(&str, &str)] = &[
    ("app/App.csproj", "<Project />"),
    ("lib/Lib.csproj", "<Project />"),
];
const DOTNET_ROOTS: &[&str] = &["app", "lib"];

fn run(files: &[(&str, &str)], changed: &[&str]) -> Value {
    let result = impact(files, changed, true);
    assert_eq!(result["scope"], "full_project");
    assert_eq!(result["requirements"], json!(["full"]));
    assert_eq!(result["advisory_only"], true);
    result
}

fn assert_fallback(files: &[(&str, &str)], roots: &[&str], changed: &[&str]) {
    let result = run(files, changed);
    assert_eq!(result["fallback"], true, "{changed:?}: {result}");
    assert!(result["reason"].is_string(), "{changed:?}: {result}");
    assert_eq!(result["affected"], json!(roots), "{changed:?}: {result}");
    // Fallback must retain the full root inventory too.
    assert_eq!(result["roots"], json!(roots), "{changed:?}: {result}");
}

#[test]
fn known_source_alone_is_narrow_control() {
    let result = run(CARGO, &["shared/src/lib.rs"]);
    assert_eq!(result["fallback"], false, "{result}");
    assert_eq!(result["affected"], json!(["api", "shared"]));
}

#[test]
fn generated_files_mixed_with_known_sources_fall_back_to_all_roots() {
    for generated in ["other/src/schema.generated.rs", "other/src/out/types.generated.rs"] {
        assert_fallback(CARGO, CARGO_ROOTS, &["shared/src/lib.rs", generated]);
        assert_fallback(CARGO, CARGO_ROOTS, &[generated, "shared/src/lib.rs"]);
    }
    assert_fallback(NODE, NODE_ROOTS, &["lib/index.ts", "app/api.generated.ts"]);
    assert_fallback(GO, GO_ROOTS, &["a/main.go", "b/api.pb.go"]);
    assert_fallback(DOTNET, DOTNET_ROOTS, &["lib/Main.cs", "app/Models.g.cs"]);
    assert_fallback(DOTNET, DOTNET_ROOTS, &["lib/Main.cs", "app/Models.generated.cs"]);
}

#[test]
fn unowned_root_build_scripts_mixed_with_known_sources_fall_back() {
    for script in [
        "build.rs", "Makefile", "build.sh", "justfile", "build.gradle",
        "scripts/build.py", "Dockerfile",
    ] {
        assert_fallback(CARGO, CARGO_ROOTS, &["api/src/lib.rs", script]);
        assert_fallback(CARGO, CARGO_ROOTS, &[script, "api/src/lib.rs"]);
        assert_fallback(NODE, NODE_ROOTS, &["app/index.js", script]);
        assert_fallback(GO, GO_ROOTS, &["a/main.go", script]);
    }
}

#[test]
fn script_with_a_foreign_extension_falls_back_for_cargo_and_go() {
    assert_fallback(CARGO, CARGO_ROOTS, &["api/src/lib.rs", "tools/gen.mjs"]);
    assert_fallback(GO, GO_ROOTS, &["a/main.go", "tools/gen.mjs"]);
}

#[test]
fn package_level_build_scripts_and_configs_fall_back() {
    assert_fallback(CARGO, CARGO_ROOTS, &["api/src/lib.rs", "api/build.rs"]);
    assert_fallback(NODE, NODE_ROOTS, &["app/index.ts", "app/vite.config.ts"]);
    assert_fallback(NODE, NODE_ROOTS, &["app/index.ts", "app/.eslintrc.js"]);
}

#[test]
fn fallback_ignores_change_order_and_duplicates() {
    let a = run(CARGO, &["shared/src/lib.rs", "build.rs", "x.generated.rs", "build.rs"]);
    let b = run(CARGO, &["build.rs", "x.generated.rs", "shared/src/lib.rs"]);
    assert_eq!(a["fallback"], true);
    assert_eq!(a["affected"], b["affected"]);
    assert_eq!(a["affected"], json!(CARGO_ROOTS));
}

#[test]
fn generated_and_scripts_never_narrow_without_known_files() {
    assert_fallback(CARGO, CARGO_ROOTS, &["build.rs"]);
    assert_fallback(CARGO, CARGO_ROOTS, &["other/gen.generated.rs"]);
    assert_fallback(CARGO, CARGO_ROOTS, &["Makefile", "build.sh"]);
}

#[test]
fn relative_or_noncanonical_script_paths_fall_back() {
    for path in ["./build.rs", "api/../build.rs", "/abs/build.sh", "api//gen.generated.rs"] {
        assert_fallback(CARGO, CARGO_ROOTS, &["api/src/lib.rs", path]);
    }
}

#[test]
fn incomplete_snapshot_overrides_even_known_sources() {
    let result = impact(CARGO, &["shared/src/lib.rs", "build.rs"], false);
    assert_eq!(result["fallback"], true);
    assert_eq!(result["reason"], "incomplete snapshot");
    assert_eq!(result["affected"], json!(CARGO_ROOTS));
}
