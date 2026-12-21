//! Offline regression: impact snapshot file-count and byte limits at the exact
//! boundary and one over. Test only; nothing here is registered with Council.
//! Uses the real impact module by path. Limit values are pinned from its report
//! so a silent change to a constant fails here instead of widening the bound.
//!
//! No Cargo manifest ships with this file. From the repository root, with a
//! cached serde_json 1.0.157 and no network:
//!
//! ```sh
//! scratch=$(mktemp -d) || exit 1
//! cat > "$scratch/Cargo.toml" <<EOF2
//! [package]
//! name = "council-impact-10"
//! version = "0.0.0"
//! edition = "2021"
//! [workspace]
//! [lib]
//! path = "$PWD/scripts/verification/regressions/impact_10.rs"
//! [dependencies]
//! serde_json = "=1.0.157"
//! EOF2
//! cargo test --offline -j1 --manifest-path "$scratch/Cargo.toml" --lib
//! ```
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/impact.rs"]
mod real_impact;

use real_impact::impact;
use serde_json::{json, Value};

const FILES: usize = 96;
const FILE_BYTES: usize = 64 * 1024;
const TOTAL_BYTES: usize = 512 * 1024;
const LIMIT: &str = "snapshot limit";

/// Valid JSON of exactly `len` bytes (len >= 2).
fn sized(len: usize) -> String {
    format!("{{}}{}", " ".repeat(len - 2))
}

fn run(files: &[(String, String)]) -> Value {
    let inputs: Vec<(&str, &str)> = files.iter().map(|(p, d)| (p.as_str(), d.as_str())).collect();
    impact(&inputs, &["d0/a.js"], true)
}

fn named(n: usize, data: &str) -> Vec<(String, String)> {
    (0..n).map(|i| (format!("d{i}/package.json"), data.to_owned())).collect()
}

fn accepted(result: &Value) {
    assert_eq!(result["fallback"], false, "{}", result["reason"]);
    assert_eq!(result["reason"], Value::Null);
    assert_eq!(result["affected"], json!(["d0"]));
}

/// Over a limit the report must be the conservative one: fallback set, full
/// requirements, advisory only, and no edges published.
fn rejected(result: &Value) {
    assert_eq!(result["fallback"], true);
    assert_eq!(result["reason"], LIMIT);
    assert_eq!(result["requirements"], json!(["full"]));
    assert_eq!(result["advisory_only"], true);
    assert_eq!(result["edges"], json!([]));
}

#[test]
fn reported_limits_match_the_boundaries_under_test() {
    let l = &run(&named(1, "{}"))["limits"];
    assert_eq!(l["manifests"], FILES);
    assert_eq!(l["file_bytes"], FILE_BYTES);
    assert_eq!(l["bytes"], TOTAL_BYTES);
}

#[test]
fn file_count_exact_limit_is_analyzed_and_one_over_falls_back() {
    accepted(&run(&named(FILES, "{}")));
    rejected(&run(&named(FILES + 1, "{}")));
}

#[test]
fn single_file_size_exact_limit_is_analyzed_and_one_byte_over_falls_back() {
    accepted(&run(&[("d0/package.json".into(), sized(FILE_BYTES))]));
    rejected(&run(&[("d0/package.json".into(), sized(FILE_BYTES + 1))]));
}

#[test]
fn total_bytes_exact_limit_is_analyzed_and_one_byte_over_falls_back() {
    // Seven full files, one two bytes short of full, then a 2-byte file: exactly 512 KiB.
    let mut files = named(7, &sized(FILE_BYTES));
    files.push(("d7/package.json".into(), sized(FILE_BYTES - 2)));
    files.push(("d8/package.json".into(), sized(2)));
    let total: usize = files.iter().map(|(_, d)| d.len()).sum();
    assert_eq!(total, TOTAL_BYTES);
    accepted(&run(&files));

    // Same set with the last file one byte larger: 512 KiB + 1.
    files[8].1 = sized(3);
    let total: usize = files.iter().map(|(_, d)| d.len()).sum();
    assert_eq!(total, TOTAL_BYTES + 1);
    rejected(&run(&files));
}

#[test]
fn total_budget_is_checked_before_content_is_parsed() {
    // Unparseable content over the total must still report the limit, not a parse reason.
    let mut files = named(8, &sized(FILE_BYTES));
    files.push(("d8/package.json".into(), "x".into()));
    rejected(&run(&files));
}
