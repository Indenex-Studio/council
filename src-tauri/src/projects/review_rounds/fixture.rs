//! Complete reports for tests, made from the round a reviewer really has.

use super::*;
use crate::mcp::Grant;
use std::sync::Arc;

/// The reviewer's round for this commit, with everything Council needs to check a report.
pub async fn round(st: &AppState, reviewer: &str, target: &str, head: &str) -> Option<store::Round> {
    let (r, t) = (st.store.thread(reviewer).ok()?, st.store.thread(target).ok()?);
    let find = || store::round_of(&st.store, &r.id, brief::token(&r.task), target, head).unwrap();
    if find().is_none() {
        open_for(st, &t, head, route(r.cloud, &r.backend), Some(&r.id)).await.ok()?;
    }
    let mut round = find()?;
    resolve(st, &t, &mut round.spec).await.inspect_err(|e| eprintln!("no report for {head}: {e:#}")).ok()?;
    let notes = decisions::collect(&st.store, &t, &st.settings().user_name, round.spec.cloud, Some(&round.spec.notes)).unwrap();
    round.spec.add_notes(notes);
    // It answers for what it found on this commit before.
    for k in store::own_open(&st.store, &r.id, target, head).unwrap().iter().filter(|k| k.finding.blocking()) {
        if round.spec.check(&format!("R{}", k.n)).is_none() {
            round.spec.checks.push(earlier(k, r.cloud));
        }
    }
    // What a reviewer on this computer ran through `verify`.
    if !r.cloud {
        for x in runs(&round.spec) {
            seen(st, &r.id, head, x["command"].as_str().unwrap(), "passed");
        }
    }
    Some(round)
}

/// Every build and test the project asks for, or the one a project without any is given.
fn runs(spec: &Spec) -> Vec<Value> {
    let mut all: Vec<&str> = spec.commands.iter().flatten().map(|r| r.command.as_str()).collect();
    if all.is_empty() {
        all.push("cargo test");
    }
    all.into_iter().map(|c| json!({"command": c, "result": "passed", "exit_code": 0, "summary": "12 tests"})).collect()
}

/// A run in Council's own records.
pub fn seen(st: &AppState, thread: &str, sha: &str, command: &str, state: &str) {
    crate::verify::service(&st.paths.data).unwrap().note_run(thread, sha, command, state);
}

/// A report that covers all of it. A failure carries one blocking finding named after `summary`.
pub fn report(spec: &Spec, word: &str, summary: &str) -> Value {
    let files = spec.files.clone().unwrap_or_default();
    let checks: Vec<Value> = spec.ids(&files).iter().map(|id| match (word, id.as_str()) {
        ("BLOCKED", "proof") => json!({"id": id, "status": "blocked", "reason": format!("Missing here: {summary}")}),
        _ => json!({"id": id, "status": "checked", "evidence": format!("Compared {id} with the diff at {} and ran its tests", spec.head)}),
    }).collect();
    let findings = if word == "FAIL" {
        json!([{"id": "F1", "check": "REQ-1", "severity": "blocking", "kind": "broken_feature", "title": summary, "locations": ["src/lib.rs:1"],
            "reproduction": "Call the function with an empty input", "acceptance": "The function returns an error for empty input"}])
    } else { json!([]) };
    let proof = if word == "BLOCKED" { json!({}) } else { json!({"tree": spec.tree, "runs": runs(spec)}) };
    json!({"version": 1, "commit": spec.head, "verdict": word, "checks": checks, "proof": proof, "findings": findings})
}

/// The council-review block of a cloud reviewer's message.
pub async fn block(st: &AppState, reviewer: &str, target: &str, word: &str, head: &str, summary: &str) -> String {
    match round(st, reviewer, target, head).await {
        Some(r) => format!("```council-review\n{}\n```", serde_json::to_string_pretty(&report(&r.spec, word, summary)).unwrap()),
        None => String::new(),
    }
}

/// A cloud reviewer's whole final message.
pub async fn message(st: &AppState, reviewer: &str, target: &str, word: &str, head: &str, summary: &str) -> String {
    format!("{summary}\n{}\nCOUNCIL_VERDICT: {word} {head}", block(st, reviewer, target, word, head, summary).await)
}

/// `record_review` with a complete report, if the arguments name a commit one can be made for.
pub async fn record(st: &Arc<AppState>, g: &Grant, args: &Value) -> Result<String> {
    let mut args = args.clone();
    let project = st.store.threads(Some(&g.project_id))?;
    let target = project.iter().find(|t| args["id"] == t.id.as_str() || args["id"].as_str().and_then(|n| n.parse().ok()) == Some(t.number));
    if let (Some(t), Some(sha)) = (target, args["expected_sha"].as_str()) {
        let word = if args["passed"] == true { "PASS" } else { "FAIL" };
        if let Some(r) = round(st, &g.thread_id, &t.id, sha).await {
            args["report"] = report(&r.spec, word, args["summary"].as_str().unwrap_or("Broken"));
        }
    }
    crate::mcp::tools::call(st, g, "record_review", &args).await
}

/// Make this a review that was under way when reports were introduced.
pub fn legacy(store: &Store, reviewer: &str, target: &str) {
    let c = store.conn();
    c.execute("DELETE FROM review_rounds WHERE reviewer=?1", [reviewer]).unwrap();
    c.execute("INSERT INTO review_rounds(id,reviewer,target,version,created_at) VALUES('legacy:'||?1,?1,?2,0,?3)", rusqlite::params![reviewer, target, crate::store::now_ms()]).unwrap();
}

/// Every saved report on a worker: its state, its verdict and what was wrong with it.
pub fn saved(store: &Store, target: &str) -> Vec<(String, String, String)> {
    store::reports(store, target).unwrap().into_iter().map(|r| (r.state, r.verdict, r.problems.join("\n"))).collect()
}

/// The title of every finding with a number, whether it is open, and whether it blocks.
pub fn confirmed(store: &Store, target: &str) -> Vec<(String, bool, bool)> {
    store::findings(store, target).unwrap().into_iter().map(|k| (k.finding.title.clone(), k.open, k.finding.blocking())).collect()
}
