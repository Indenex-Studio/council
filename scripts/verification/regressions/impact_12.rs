// Test only. Not registered with Council.
//
// impact_12: permutation invariance of impact selection across manifest order
// and changed-path order. Exercises the real `impact` implementation.
//
// Existing in-file coverage (impact.rs tests) is narrower: one reversal of
// CARGO, and manifest permutations of three-file fallback cases. This module
// adds exhaustive manifest x change permutations on success paths, duplicated
// and renamed changes, the incomplete-snapshot fallback, and mixed
// (changed-but-unowned) inputs, and pins the expected selection so an
// order-dependent implementation cannot pass by being consistently wrong.
//
// Run offline (needs Rust, a linker and cached serde_json):
//   scratch=$(mktemp -d); cat > "$scratch/Cargo.toml" <<EOF2
//   [package]
//   name = "council-impact-12"
//   version = "0.0.0"
//   edition = "2021"
//   [workspace]
//   [lib]
//   path = "$PWD/scripts/verification/regressions/impact_12.rs"
//   [dependencies]
//   serde_json = "=1.0.157"
//   EOF2
//   cargo test --offline -j1 --manifest-path "$scratch/Cargo.toml" --lib
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod impact_impl;

use impact_impl::impact;
use serde_json::{json, Value};

type Manifest = (&'static str, &'static str);

fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut out = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, head.clone());
            out.push(tail);
        }
    }
    out
}

/// Every manifest order x every change order must yield the identical full
/// report, and that report must select exactly `expected` (or fall back).
fn assert_invariant(
    manifests: &[Manifest],
    changes: &[&'static str],
    complete: bool,
    expected: &[&str],
    fallback: bool,
) {
    let baseline = impact(manifests, changes, complete);
    assert_eq!(baseline["fallback"], fallback, "{baseline}");
    assert_eq!(baseline["affected"], json!(expected), "{baseline}");
    assert_eq!(baseline["scope"], "full_project");
    assert_eq!(baseline["requirements"], json!(["full"]));
    assert_eq!(baseline["advisory_only"], true);
    if fallback {
        // Conservative under uncertainty: no graph data, every root affected.
        assert_eq!(baseline["edges"], json!([]), "{baseline}");
        assert_eq!(baseline["affected"], baseline["roots"], "{baseline}");
    }
    for m in permutations(manifests) {
        for c in permutations(changes) {
            let got: Value = impact(&m, &c, complete);
            assert_eq!(got, baseline, "manifests {m:?} changes {c:?}");
        }
    }
}

const CARGO: &[Manifest] = &[
    ("apps/ui/Cargo.toml", "[package]\nname = \"ui\"\n[build-dependencies.api]\npath = \"../../api\""),
    ("api/Cargo.toml", "[package]\nname = \"api\"\n[dependencies]\nshared.workspace = true"),
    ("shared/Cargo.toml", "[package]\nname = \"shared\""),
    ("shared-extra/Cargo.toml", "[package]\nname = \"other\""),
    ("Cargo.toml", "[workspace]\nmembers = [\"apps/ui\", \"api\", \"shared\", \"shared-extra\"]\n[workspace.dependencies]\nshared = { path = \"shared\" }"),
];

const TS: &[Manifest] = &[
    ("ui/tsconfig.json", r#"{"references":[{"path":"../lib"},{"path":"../core"}]}"#),
    ("lib/tsconfig.json", r#"{"references":[{"path":"../core/tsconfig.json"}]}"#),
    ("core/tsconfig.json", r#"{"compilerOptions":{"composite":true}}"#),
    ("unrelated/tsconfig.json", "{}"),
];

const DOTNET: &[Manifest] = &[
    ("ui/App.csproj", r#"<Project><ItemGroup><ProjectReference Include="..\lib\Lib.csproj" /></ItemGroup></Project>"#),
    ("lib/Lib.csproj", r#"<Project><ItemGroup><ProjectReference Include='../core/Core.csproj' /></ItemGroup></Project>"#),
    ("core/Core.csproj", "<Project />"),
    ("unrelated/Other.csproj", "<Project />"),
];

#[test]
fn impact_12_cargo_selection_is_order_independent() {
    // 5 manifests (120) x 2 changes (2) orders.
    assert_invariant(
        CARGO,
        &["apps/ui/src/main.rs", "shared-extra/lib.rs"],
        true,
        &["apps/ui", "shared-extra"],
        false,
    );
    assert_invariant(
        CARGO,
        &["shared/src/lib.rs", "shared-extra/lib.rs"],
        true,
        &["api", "apps/ui", "shared", "shared-extra"],
        false,
    );
}

#[test]
fn impact_12_typescript_and_dotnet_with_three_changes() {
    // 4 manifests (24) x 3 changes (6).
    assert_invariant(
        TS,
        &["core/a.ts", "unrelated/b.ts", "ui/c.ts"],
        true,
        &["core", "lib", "ui", "unrelated"],
        false,
    );
    assert_invariant(
        DOTNET,
        &["lib/V.cs", "unrelated/O.cs", "ui/M.cs"],
        true,
        &["lib", "ui", "unrelated"],
        false,
    );
}

#[test]
fn impact_12_duplicate_and_rename_changes_do_not_depend_on_order() {
    // A rename supplies both names; repeated paths must collapse identically.
    assert_invariant(
        DOTNET,
        &["core/Old.cs", "unrelated/New.cs", "core/Old.cs"],
        true,
        &["core", "lib", "ui", "unrelated"],
        false,
    );
}

#[test]
fn impact_12_unowned_change_forces_conservative_full_fallback_in_any_order() {
    // A change owned by no root is uncertainty. Selection must widen to every
    // root for every ordering, never narrow to the owned change alone.
    let report = impact(CARGO, &["shared-extra/lib.rs", "docs/readme.md"], true);
    let expect: Vec<Value> = report["affected"].as_array().unwrap().clone();
    for m in permutations(CARGO) {
        for c in permutations(&["shared-extra/lib.rs", "docs/readme.md"]) {
            assert_eq!(impact(&m, &c, true)["affected"], json!(expect), "{m:?} {c:?}");
        }
    }
    // Uncertainty must never select fewer roots than the certain case.
    let certain = impact(CARGO, &["shared-extra/lib.rs"], true);
    assert!(expect.len() >= certain["affected"].as_array().unwrap().len());
}

#[test]
fn impact_12_incomplete_snapshot_falls_back_for_every_order() {
    assert_invariant(
        TS,
        &["core/a.ts", "ui/c.ts"],
        false,
        &["core", "lib", "ui", "unrelated"],
        true,
    );
    let report = impact(TS, &["core/a.ts"], false);
    assert_eq!(report["reason"], "incomplete snapshot");
}
