//! Offline regression: path normalization collisions and case ambiguity in
//! changed inputs, run against the real `impact` implementation. Test only.
//! Nothing here is registered with the app, reads the filesystem or selects checks.
//!
//! Contract under test: a changed path or snapshot path that is not already
//! canonical, or that differs from a known root only by case, must never be
//! normalized, folded or guessed into an owner. The report falls back to the
//! full root inventory, with no edges, and `affected == roots`.
//!
//! Run from the repository root with Rust, a native linker and cached
//! dependencies (no network). The manifest lives in a temporary directory.
//!
//! ```sh
//! scratch=$(mktemp -d) || exit 1
//! cat > "$scratch/Cargo.toml" <<EOF
//! [package]
//! name = "council-impact-11"
//! version = "0.0.0"
//! edition = "2021"
//! [workspace]
//! [lib]
//! path = "$PWD/scripts/verification/regressions/impact_11.rs"
//! [dependencies]
//! serde_json = "=1.0.157"
//! EOF
//! cargo test --offline -j1 --manifest-path "$scratch/Cargo.toml" --lib impact_11
//! # Add `-- --ignored` to see the known gap fail.
//! ```
//!
//! Known gap: `impact_11_case_colliding_manifests_fall_back` is `#[ignore]`d
//! because the implementation compares paths byte for byte. Two manifest
//! directories that differ only by case are accepted as distinct roots, though
//! they are one directory on a case-insensitive checkout. See that test.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact;

use impact::impact;
use serde_json::{json, Value};

const UNSAFE: &str = "unsafe or nonliteral path";
const AMBIGUOUS: &str = "ambiguous project or reference";

fn pkg(name: &str) -> String {
    format!("[package]\nname = '{name}'")
}

fn lib_and_x() -> Vec<(&'static str, String)> {
    vec![("lib/Cargo.toml", pkg("lib")), ("x/Cargo.toml", pkg("x"))]
}

fn run(files: &[(&str, String)], changed: &[&str]) -> Value {
    let borrowed: Vec<(&str, &str)> = files.iter().map(|(p, d)| (*p, d.as_str())).collect();
    impact(&borrowed, changed, true)
}

fn assert_fallback(report: &Value, reason: &str) {
    assert_eq!(report["fallback"], true, "{report}");
    assert_eq!(report["reason"], reason, "{report}");
    assert_eq!(report["edges"], json!([]), "{report}");
    assert_eq!(report["affected"], report["roots"], "{report}");
    assert_eq!(report["scope"], "full_project");
    assert_eq!(report["requirements"], json!(["full"]));
    assert_eq!(report["advisory_only"], true);
}

#[test]
fn impact_11_exact_spelling_is_the_precise_baseline() {
    let report = run(&lib_and_x(), &["lib/src/a.rs"]);
    assert_eq!(report["fallback"], false, "{report}");
    assert_eq!(report["affected"], json!(["lib"]));
    assert_eq!(report["roots"], json!(["lib", "x"]));
}

#[test]
fn impact_11_case_variant_of_a_root_has_no_owner() {
    let files = lib_and_x();
    for change in ["Lib/src/a.rs", "LIB/src/a.rs", "lib/Src/../a.rs"] {
        let report = run(&files, &[change]);
        assert_eq!(report["fallback"], true, "{change}: {report}");
        assert_eq!(report["affected"], report["roots"], "{change}: {report}");
        assert_eq!(report["roots"], json!(["lib", "x"]));
    }
    assert_fallback(&run(&files, &["Lib/src/a.rs"]), "unknown owner");
}

#[test]
fn impact_11_case_variant_extension_is_not_folded_to_source() {
    let files = lib_and_x();
    for change in ["lib/src/A.RS", "lib/src/a.Rs", "lib/CARGO.TOML"] {
        let report = run(&files, &[change]);
        assert_eq!(report["fallback"], true, "{change}: {report}");
        assert_eq!(report["affected"], report["roots"], "{change}: {report}");
    }
    assert_fallback(&run(&files, &["lib/src/A.RS"]), "shared or unknown change");
}

#[test]
fn impact_11_one_ambiguous_change_discards_precision_for_all() {
    let files = lib_and_x();
    let report = run(&files, &["lib/src/a.rs", "Lib/src/a.rs"]);
    assert_fallback(&report, "unknown owner");
    assert_eq!(report["affected"], json!(["lib", "x"]));
    // Order of the changed list must not matter.
    assert_eq!(run(&files, &["Lib/src/a.rs", "lib/src/a.rs"]), report);
}

#[test]
fn impact_11_case_variants_of_one_owner_stay_precise_only_when_exact() {
    // Distinct spellings under the same exact root are harmless duplicates.
    let report = run(&lib_and_x(), &["lib/src/a.rs", "lib/src/A.rs", "lib/src/a.rs"]);
    assert_eq!(report["fallback"], false, "{report}");
    assert_eq!(report["affected"], json!(["lib"]));
}

#[test]
fn impact_11_noncanonical_changed_spellings_are_rejected_not_normalized() {
    let files = lib_and_x();
    let spellings = [
        "lib/./src/a.rs",
        "./lib/src/a.rs",
        "lib//src/a.rs",
        "lib/src/../src/a.rs",
        "lib/src/a.rs/",
        "lib/src/a.rs ",
        " lib/src/a.rs",
        "lib /src/a.rs",
        "lib/src/a.rs.",
        r"lib\src\a.rs",
        "/lib/src/a.rs",
        "C:/lib/src/a.rs",
        "lib/src/\u{e9}.rs",
        "lib/src/a\u{0}.rs",
        ".",
        "",
    ];
    for change in spellings {
        let report = run(&files, &[change]);
        assert_fallback(&report, UNSAFE);
        assert_eq!(report["roots"], json!(["lib", "x"]), "{change:?}");
        // The canonical spelling alongside must not rescue precision.
        let mixed = run(&files, &["lib/src/a.rs", change]);
        assert_fallback(&mixed, UNSAFE);
        assert_eq!(run(&files, &[change, "lib/src/a.rs"]), mixed, "{change:?}");
    }
}

#[test]
fn impact_11_noncanonical_snapshot_paths_never_collide_with_canonical() {
    for alias in ["lib/./Cargo.toml", "./lib/Cargo.toml", "lib//Cargo.toml", "lib/../lib/Cargo.toml"] {
        let files = vec![("lib/Cargo.toml", pkg("lib")), (alias, pkg("lib2")), ("x/Cargo.toml", pkg("x"))];
        let report = run(&files, &["x/src/a.rs"]);
        assert_fallback(&report, UNSAFE);
        let reversed: Vec<_> = files.iter().rev().cloned().collect();
        assert_eq!(run(&reversed, &["x/src/a.rs"]), report, "{alias}");
    }
}

#[test]
fn impact_11_exact_duplicate_snapshot_path_is_ambiguous() {
    let files = vec![("lib/Cargo.toml", pkg("a")), ("lib/Cargo.toml", pkg("b")), ("x/Cargo.toml", pkg("x"))];
    assert_fallback(&run(&files, &["x/src/a.rs"]), AMBIGUOUS);
}

#[test]
fn impact_11_case_variant_manifest_names_are_unknown_not_folded() {
    for name in ["lib/cargo.toml", "lib/CARGO.TOML", "lib/Cargo.TOML"] {
        let files = vec![(name, pkg("lib")), ("x/Cargo.toml", pkg("x"))];
        let report = run(&files, &["x/src/a.rs"]);
        assert_fallback(&report, "unknown manifest");
    }
}

#[test]
#[ignore = "gap: manifest directories differing only by case are accepted as distinct roots"]
fn impact_11_case_colliding_manifests_fall_back() {
    // On a case-insensitive checkout `Lib` and `lib` are one directory, so a
    // change under it has two plausible owners. A conservative implementation
    // reports fallback with every root. The current one compares bytes and
    // reports precise `["lib"]`, so this test fails until a fix lands.
    let files = vec![
        ("Lib/Cargo.toml", pkg("upper")),
        ("lib/Cargo.toml", pkg("lower")),
        ("x/Cargo.toml", pkg("x")),
    ];
    let report = run(&files, &["lib/src/a.rs"]);
    assert_eq!(report["fallback"], true, "{report}");
    assert_eq!(report["affected"], report["roots"], "{report}");
    assert_eq!(report["roots"], json!(["Lib", "lib", "x"]));
    let reversed: Vec<_> = files.iter().rev().cloned().collect();
    assert_eq!(run(&reversed, &["lib/src/a.rs"]), report);
}
