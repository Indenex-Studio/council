// Test only. None of these modules is registered with Council.
#![cfg(test)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/optimization/eligibility.rs"]
mod eligibility;
#[path = "../../../src-tauri/src/optimization/eligibility_store.rs"]
mod eligibility_store;

mod replay;
