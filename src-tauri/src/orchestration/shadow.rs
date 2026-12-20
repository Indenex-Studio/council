//! Compare a cold-start policy decision with one informed by a T203 batch.
//! Pure and internal: nothing here launches, stores or changes a live route,
//! and no launch path calls it. Live routing keeps its empty history.
//!
//! The host states the scope of the request. It is never read from the batch
//! or the request, because a batch that is uniformly from another project or
//! plan looks perfectly consistent to `history_inputs`.

use super::{history_inputs, policy};
use serde_json::{json, Value};

/// Facts the host knows about the request. `workload` is T203's `cohort`.
#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    pub project: &'a str,
    pub subscription: &'a str,
    pub workload: &'a str,
    pub concurrency: u64,
}

fn known(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && !s.trim().eq_ignore_ascii_case("unknown")
}

fn check(scope: &Scope, input: &Value, batch: &Value) -> Result<(), &'static str> {
    if ![scope.project, scope.subscription, scope.workload]
        .into_iter()
        .all(known)
        || scope.concurrency == 0
    {
        return Err("host scope is incomplete");
    }
    if !input.is_object() {
        return Err("invalid request");
    }
    let rows = batch["rows"].as_array().filter(|r| !r.is_empty());
    let rows = rows.ok_or("batch has no rows")?;
    if batch["kind"] != "observed" || rows.iter().any(|r| r["kind"] != "observed") {
        return Err("batch is not observed evidence");
    }
    // Every row counts, including stale ones and those for other tasks.
    for row in rows {
        for (key, expected) in [
            ("project", scope.project),
            ("subscription", scope.subscription),
            ("cohort", scope.workload),
        ] {
            match row[key].as_str().filter(|s| known(s)) {
                None => return Err("row is missing scope provenance"),
                Some(actual) if actual != expected => return Err("batch is from another scope"),
                _ => {}
            }
        }
        match row["concurrency"].as_u64().filter(|n| *n > 0) {
            None => return Err("row is missing scope provenance"),
            Some(n) if n != scope.concurrency => return Err("batch is from another scope"),
            _ => {}
        }
        if row["model_confirmed"] != true {
            return Err("row has no confirmed model");
        }
    }
    Ok(())
}

/// Does the batch hold any row about this candidate's work on this request?
/// An absent or unknown dimension might be about it, so it counts.
fn attempted(candidate: &Value, input: &Value, batch: &Value) -> bool {
    let text = |key: &str| input[key].as_str().unwrap_or_default();
    batch["rows"].as_array().into_iter().flatten().any(|row| {
        [
            ("task", text("task_kind")),
            ("stage", text("stage")),
        ]
        .into_iter()
        .chain(
            ["provider", "model", "effort", "speed"]
                .map(|key| (key, candidate[key].as_str().unwrap_or_default())),
        )
        .all(|(key, expected)| {
            row[key]
                .as_str()
                .is_none_or(|v| v == expected || v.eq_ignore_ascii_case("unknown"))
        })
    })
}

/// Evaluate the request twice, without and with the batch's history. Any
/// history already in `input` is discarded, since its scope is unproven.
///
/// The policy gives a model whose evidence was suppressed the same optimistic
/// default as a model nobody has measured. `evidence` tells them apart:
/// `measured`, `withheld` (rows exist but were failed, stale, sparse or
/// otherwise unusable) or `cold_start` (no rows). Only when every eligible
/// candidate is measured is the informed decision `comparable`.
pub fn evaluate(scope: &Scope, input: &Value, batch: &Value) -> Value {
    if let Err(reason) = check(scope, input, batch) {
        return json!({"status":"rejected", "reason":reason});
    }
    let mut request = input.clone();
    request["history"] = json!([]);
    let cold = policy::route(&request);
    request["history"] = history_inputs::for_route(input, batch);
    let informed = policy::route(&request);

    let evidence: Vec<Value> = informed["trace"]["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["rejected"].is_null())
        .map(|c| {
            let state = if c["samples"].as_u64().unwrap_or_default() > 0 {
                "measured"
            } else if attempted(c, input, batch) {
                "withheld"
            } else {
                "cold_start"
            };
            json!({"provider":c["provider"], "model":c["model"], "effort":c["effort"],
                "speed":c["speed"], "samples":c["samples"], "state":state})
        })
        .collect();
    let comparable = !evidence.is_empty() && evidence.iter().all(|e| e["state"] == "measured");
    json!({"status":"evaluated", "cold_start":cold, "informed":informed,
        "evidence":evidence, "comparable":comparable})
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_795_000_000_000;
    const DAY: u64 = 86_400_000;
    const HOST: Scope = Scope {
        project: "p",
        subscription: "plan",
        workload: "small",
        concurrency: 2,
    };

    fn request() -> Value {
        let model = |id: &str, provider: &str| {
            json!({"id":id, "provider":provider, "available":true, "efforts":["medium"],
                "speeds":["standard"], "context_window":128000, "capabilities":["coding"]})
        };
        json!({"models":[model("a","codex"), model("b","claude")],
            "task_kind":"coding", "risk":"low", "now_ms":NOW})
    }

    // Invented numbers. "observed" only exercises the observed code path.
    fn batch(sets: &[(&str, &str, u64)]) -> Value {
        let (mut ids, mut rows) = (Vec::new(), Vec::new());
        for (provider, model, latency) in sets {
            for i in 0..3 {
                let id = format!("{model}{i}");
                for side in ["baseline", "candidate"] {
                    rows.push(json!({"kind":"observed", "side":side, "id":id, "project":"p",
                        "cohort":"small", "task":"coding", "subscription":"plan",
                        "provider":provider, "model":model, "model_confirmed":true,
                        "concurrency":2, "stage":"", "effort":"medium", "speed":"standard",
                        "required":["unit"], "checks":{"unit":"pass"}, "outcome":"accepted",
                        "corrections":0, "attempt_ms":[latency], "latency_ms":latency,
                        "review_ms":5000, "observed_at_ms":NOW - DAY}));
                }
                ids.push(id);
            }
        }
        json!({"kind":"observed", "expected_ids":ids, "baseline_window_ms":DAY,
            "candidate_window_ms":DAY, "rows":rows})
    }

    fn both() -> Value {
        batch(&[("codex", "a", 85_000), ("claude", "b", 35_000)])
    }

    fn set_all(batch: &mut Value, field: &str, value: &Value) {
        for row in batch["rows"].as_array_mut().unwrap() {
            row[field] = value.clone();
        }
    }

    fn states(out: &Value) -> Vec<&str> {
        let list = out["evidence"].as_array().unwrap();
        list.iter().map(|e| e["state"].as_str().unwrap()).collect()
    }

    fn rejected(out: &Value, reason: &str) {
        assert_eq!(*out, json!({"status":"rejected", "reason":reason}));
    }

    #[test]
    fn matching_scope_informs_only_the_shadow_decision() {
        let input = request();
        let out = evaluate(&HOST, &input, &both());
        assert_eq!(out["cold_start"], policy::route(&input));
        assert_eq!(out["cold_start"]["model"], "a");
        assert_eq!(out["informed"]["model"], "b");
        assert_eq!(out["informed"]["trace"]["candidates"][0]["predicted_ms"], 90_000);
        assert_eq!(states(&out), ["measured", "measured"]);
        assert_eq!(out["comparable"], true);
        assert!(out["model"].is_null() && input.get("history").is_none());
    }

    #[test]
    fn uniformly_wrong_scope_is_rejected() {
        for (field, value) in [
            ("project", json!("q")),
            ("subscription", json!("other")),
            ("cohort", json!("large")),
            ("concurrency", json!(3)),
        ] {
            let mut data = both();
            set_all(&mut data, field, &value);
            // The adapter alone accepts it: the batch agrees with itself.
            let rows = history_inputs::for_route(&request(), &data);
            assert_eq!(rows.as_array().unwrap().len(), 12, "{field}");
            let out = evaluate(&HOST, &request(), &data);
            rejected(&out, "batch is from another scope");
        }
        // One foreign row is enough, even for another task.
        let mut data = both();
        data["rows"][0]["project"] = json!("q");
        data["rows"][0]["task"] = json!("tests");
        let out = evaluate(&HOST, &request(), &data);
        rejected(&out, "batch is from another scope");
    }

    #[test]
    fn missing_provenance_is_rejected() {
        for field in ["project", "subscription", "cohort", "concurrency"] {
            for value in [Value::Null, json!(""), json!("Unknown"), json!(0)] {
                let mut data = both();
                data["rows"][3][field] = value;
                let out = evaluate(&HOST, &request(), &data);
                rejected(&out, "row is missing scope provenance");
            }
        }
        for value in [Value::Null, json!(false), json!("true")] {
            let mut data = both();
            data["rows"][3]["model_confirmed"] = value;
            let out = evaluate(&HOST, &request(), &data);
            rejected(&out, "row has no confirmed model");
        }
        for kind in [Value::Null, json!("simulated"), json!("projected")] {
            let (mut whole, mut row) = (both(), both());
            whole["kind"] = kind.clone();
            row["rows"][0]["kind"] = kind;
            for data in [whole, row] {
                let out = evaluate(&HOST, &request(), &data);
                rejected(&out, "batch is not observed evidence");
            }
        }
        for data in [Value::Null, json!([]), json!({"kind":"observed","rows":[]})] {
            rejected(&evaluate(&HOST, &request(), &data), "batch has no rows");
        }
        rejected(&evaluate(&HOST, &json!([]), &both()), "invalid request");
    }

    #[test]
    fn host_must_state_every_scope_fact() {
        for scope in [
            Scope { project: "", ..HOST },
            Scope { subscription: " unknown ", ..HOST },
            Scope { workload: " ", ..HOST },
            Scope { concurrency: 0, ..HOST },
        ] {
            // A scope in the request does not stand in for the host's.
            let mut input = request();
            input["project"] = json!("p");
            rejected(&evaluate(&scope, &input, &both()), "host scope is incomplete");
        }
    }

    #[test]
    fn suppressed_evidence_is_not_a_cold_start() {
        let mut data = both();
        data["rows"][0]["outcome"] = json!("failed");
        let suppressed = evaluate(&HOST, &request(), &data);
        let unmeasured = evaluate(&HOST, &request(), &batch(&[("claude", "b", 35_000)]));
        // The policy cannot tell the two apart and predicts the same default.
        assert_eq!(suppressed["informed"], unmeasured["informed"]);
        let a = &suppressed["informed"]["trace"]["candidates"][0];
        assert_eq!((&a["samples"], &a["predicted_ms"]), (&json!(0), &json!(60_000)));
        assert_eq!(states(&suppressed), ["withheld", "measured"]);
        assert_eq!(states(&unmeasured), ["cold_start", "measured"]);
        for out in [suppressed, unmeasured] {
            assert_eq!(out["comparable"], false);
        }
    }

    #[test]
    fn failure_can_make_a_model_look_better_but_never_comparable() {
        // Both slow, "a" slower. Suppressing its failed batch makes it win.
        let mut data = batch(&[("codex", "a", 175_000), ("claude", "b", 85_000)]);
        assert_eq!(evaluate(&HOST, &request(), &data)["informed"]["model"], "b");
        data["rows"][0]["outcome"] = json!("failed");
        let out = evaluate(&HOST, &request(), &data);
        assert_eq!(out["informed"]["model"], "a");
        assert_eq!(states(&out), ["withheld", "measured"]);
        assert_eq!(out["comparable"], false);
    }

    #[test]
    fn unusable_evidence_is_withheld_and_leaves_the_cold_decision() {
        for (field, value) in [
            ("outcome", json!("failed")),
            ("review_ms", Value::Null),
            ("effort", Value::Null),
            ("effort", json!("unknown")),
            ("observed_at_ms", json!(NOW - 31 * DAY)),
        ] {
            let mut data = both();
            set_all(&mut data, field, &value);
            let out = evaluate(&HOST, &request(), &data);
            assert_eq!(out["informed"], out["cold_start"], "{field}");
            assert_eq!(states(&out), ["withheld", "withheld"], "{field}");
            assert_eq!(out["comparable"], false);
        }
        // Work on another task says nothing about this one.
        let mut data = both();
        set_all(&mut data, "task", &json!("tests"));
        let out = evaluate(&HOST, &request(), &data);
        assert_eq!(states(&out), ["cold_start", "cold_start"]);
    }

    #[test]
    fn unscoped_history_in_the_request_is_discarded() {
        let mut input = request();
        input["history"] = json!([{"model":"a", "elapsed_ms":1}]);
        let out = evaluate(&HOST, &input, &both());
        assert_eq!(out, evaluate(&HOST, &request(), &both()));
    }

    #[test]
    fn blocked_requests_stay_blocked() {
        let mut input = request();
        input["models"] = json!([]);
        let out = evaluate(&HOST, &input, &both());
        assert_eq!(out["informed"]["status"], "blocked");
        assert_eq!(out["evidence"], json!([]));
        assert_eq!(out["comparable"], false);
    }
}
