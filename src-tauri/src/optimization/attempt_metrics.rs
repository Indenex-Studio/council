//! Version 1, one explicitly authorized single-worker benchmark run per export.
//! No storage, polling, provider calls, scheduling or trust decisions.
//!
//! Integration points at T226 fa4cd811 and T208 a9df37bc:
//! * Save optimization_dispatch (project,id,revision,attempt,generation) after
//!   admission::claim commits. Supply an ordinal only for a confirmed dispatch
//!   (admission::observe / reconcile Running), never for an unsent claim.
//!   Use opaque 32-hex local join tokens for project, worker id, pair_id and
//!   run_id. Preserve admission::revision's 64-hex input digest. attempt is
//!   Entry::attempt().generation, NOT the zero-based benchmark ordinal.
//! * Start a fresh segment after Store::rebind_attempt commits a verified
//!   reconnect. Keep the original dispatch. At orchestration::events::observe
//!   copy only the committed provider and confirmed_model for that exact
//!   (thread_id,generation). Never carry a model across generations.
//! * After notices::capture commits, terminal describes the final host
//!   disposition. Failed turns, idle, receipts and admission::complete alone
//!   cannot establish acceptance. Supply acceptance only from the independent
//!   normalized benchmark checker, linked to the final attempt and generation.
//! * Each interval uses two monotonic samples from one process epoch. Drop
//!   open intervals on restart. elapsed_ms is a separately closed run timer.
//!   Independent slot busy intervals use offsets from launch. Neither elapsed
//!   time nor worker_compute_ms (optional CPU time) supplies busy intervals.
//!   Heartbeats, activity, remote silence and reconnect gaps are never meters.
//!
//! Segments require thread_id, revision, attempt and generation even if no
//! timer or model is available. Reconnects also require rebound_from. Link
//! terminal and acceptance by the same tuple. Only acceptance.status verified
//! with positive complete tests, zero escapes and verified_ms counts.
//! See tests::input for the JSON contract. The host supplies only
//! committed, authorized snapshots and deduplicates exports by run_id. Pass
//! the emitted envelope directly to T203 importer.import_runs (7593bb11).
//! Pair sides externally with an independently recorded roster and windows.
//! T203 ignores the extra provenance fields and worker_compute_ms.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, &'static str>;

fn number(v: &Value) -> Result<u64> {
    v.as_u64().filter(|n| *n <= 100_000_000_000).ok_or("invalid counter")
}

fn optional(v: &Value) -> Result<Option<u64>> {
    if v.is_null() { Ok(None) } else { number(v).map(Some) }
}

fn token(v: &Value, len: usize) -> Result<&str> {
    v.as_str().filter(|s| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("expected opaque token")
}

fn choice<'a>(v: &'a Value, values: &[&str]) -> Result<&'a str> {
    v.as_str().filter(|s| values.contains(s)).ok_or("invalid label")
}

fn list(v: &Value, max: usize) -> Result<&[Value]> {
    v.as_array().filter(|a| a.len() <= max).map(Vec::as_slice).ok_or("invalid list")
}

// Epoch identifiers and absolute monotonic readings never leave the host.
fn elapsed(v: &Value) -> Result<Option<u64>> {
    if v.is_null() { return Ok(None); }
    let start = &v["start"];
    let end = &v["end"];
    if start.is_null() || end.is_null() { return Ok(None); }
    if number(&start["epoch"])? != number(&end["epoch"])? { return Ok(None); }
    let a = number(&start["ms"])?;
    let b = number(&end["ms"])?;
    Ok(Some(b.checked_sub(a).ok_or("reversed interval")?))
}

fn busy(v: &Value, wall: Option<u64>) -> Result<Value> {
    let Some(limit) = wall else { return Ok(Value::Null); };
    if v.is_null() { return Ok(Value::Null); }
    let mut samples = BTreeSet::new();
    for interval in list(v, 64)? {
        let start = number(&interval["start_ms"])?;
        let end = number(&interval["end_ms"])?;
        if start >= end || end > limit || number(&interval["slot"])? != 0 {
            return Err("invalid independent meter");
        }
        samples.insert((start, end));
    }
    Ok(Value::Array(samples.into_iter().map(|(a,b)| {
        json!({"slot":0, "start_ms":a, "end_ms":b})
    }).collect()))
}

fn corrections(v: &Value) -> Result<Value> {
    if v.is_null() { return Ok(Value::Null); }
    let mut ids = BTreeSet::new();
    for id in list(v, 64)? {
        ids.insert(token(id, 32)?);
    }
    Ok(json!(ids))
}

fn confirmation(segment: &Value, observed: bool) -> Result<Option<Value>> {
    if !observed || segment["confirmed_model"].is_null() || segment["provider"].is_null() {
        return Ok(None);
    }
    let provider = choice(&segment["provider"], &["claude", "codex"])?;
    let model = segment["confirmed_model"].as_str().filter(|s| {
        (1..=128).contains(&s.len()) && !s.eq_ignore_ascii_case("unknown") &&
        s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:[]".contains(&b))
    }).ok_or("invalid confirmed model")?;
    Ok(Some(json!({"thread_id":segment["thread_id"],"generation":segment["generation"],
                   "provider":provider,"confirmed_model":model})))
}

/// Build a redacted importer envelope from a bounded snapshot. The caller
/// owns authorization and the immutable attempt-to-run mapping. No event
/// content is copied wholesale. Exact replays collapse, conflicting ones fail.
pub fn export(authorized: bool, input: &str) -> Result<Value> {
    if !authorized { return Err("not authorized"); }
    if input.len() > 65_536 { return Err("snapshot too large"); }
    let data: Value = serde_json::from_str(input).map_err(|_| "invalid snapshot")?;
    if data["schema_version"] != 1 { return Err("unsupported version"); }
    let kind = choice(&data["kind"], &["observed", "simulated"])?;
    let side = choice(&data["side"], &["baseline", "candidate"])?;
    let pair = token(&data["pair_id"], 32)?;
    let project = token(&data["project"], 32)?;
    let worker = token(&data["id"], 32)?;
    let revision = token(&data["revision"], 64)?;
    let config = choice(&data["config"], &["automatic", "single_sonnet", "single_sol",
        "single_astra_medium", "single_astra_high", "single_opus"])?;
    let category = choice(&data["category"], &["bug", "feature", "debug", "refactor",
        "architecture", "tests", "review", "graphical_implementation", "visual_verification",
        "parallel"])?;
    let key = json!({"config":config, "category":category, "phase":choice(&data["phase"], &["cold","warm"])?,
                     "fixture":token(&data["fixture"],64)?, "injection":"none",
                     "run_id":token(&data["run_id"],32)?});
    let wall = elapsed(&data["timer"])?;
    let bound = |v: &Value, attempt: u64| {
        v["thread_id"] == worker && v["revision"] == revision && v["attempt"] == attempt
    };
    let mut attempts: BTreeMap<u64, &Value> = BTreeMap::new();
    for a in list(&data["attempts"], 16)? {
        let index = number(&a["ordinal"])?;
        if index > 1 || a["project"] != project || a["id"] != worker || a["revision"] != revision {
            return Err("unlinked dispatch");
        }
        if attempts.insert(index, a).is_some_and(|old| old != a) {
            return Err("conflicting attempt");
        }
    }
    if attempts.is_empty() { return Err("missing dispatch"); }
    let mut agents = Vec::new();
    let mut meters = Vec::new();
    let mut last_attempt = 0_u64;
    let mut last_generation: Option<u64> = None;
    for (ordinal, (index, a)) in attempts.into_iter().enumerate() {
        let attempt = number(&a["attempt"])?;
        let initial = number(&a["generation"])?;
        if index != ordinal as u64 || attempt <= last_attempt ||
            last_generation.is_some_and(|g| initial <= g) {
            return Err("stale or missing dispatch");
        }
        last_attempt = attempt;
        let mut segments: BTreeMap<u64, &Value> = BTreeMap::new();
        for s in list(&a["segments"], 32)? {
            let generation = number(&s["generation"])?;
            if !bound(s, attempt) ||
                segments.insert(generation, s).is_some_and(|old| old != s) {
                return Err("conflicting segment");
            }
        }
        let mut refs = Vec::new();
        let mut intervals = Vec::new();
        if segments.is_empty() { return Err("missing generation link"); }
        let mut previous: Option<u64> = None;
        for (generation, segment) in segments {
            // Only an explicit committed predecessor can extend the chain.
            let linked = match previous {
                None => generation == initial && segment["rebound_from"].is_null(),
                Some(g) => segment["rebound_from"] == g,
            };
            if !linked { return Err("unverified reconnect"); }
            previous = Some(generation);
            let ms = elapsed(&segment["timer"])?;
            if matches!((ms, wall), (Some(m), Some(w)) if m > w) {
                return Err("segment outside run");
            }
            refs.push(json!({"thread_id":worker, "generation":generation}));
            intervals.push(json!({"generation":generation,"elapsed_ms":ms}));
            if let Some(agent) = confirmation(segment, kind == "observed")? {
                agents.push(agent);
            }
        }
        last_generation = previous;
        meters.push(json!({
            "attempt":index, "dispatch_attempt":attempt, "dispatch_generation":initial,
            "agents":refs, "intervals":intervals,
            "worker_compute_ms":optional(&a["worker_compute_ms"])?,
            "verification_ms":optional(&a["verification_ms"])?,
            "busy_intervals":busy(&a["busy_intervals"],wall)?,
            "correction_ids":corrections(&a["correction_ids"])?
        }));
    }

    let mut row = key.clone();
    row["workers"] = json!(1);
    row["retries"] = json!(meters.len() - 1);
    row["elapsed_ms"] = json!(wall);
    let terminal = &data["terminal"];
    let acceptance = &data["acceptance"];
    let mut status: Option<&str> = None;
    if !terminal.is_null() {
        if !bound(terminal, last_attempt) || Some(number(&terminal["generation"])?) != last_generation {
            return Err("stale terminal");
        }
        let state = choice(&terminal["outcome"], &["completed", "failed", "abandoned"])?;
        row["terminal_outcome"] = json!(state);
        if state != "completed" { status = Some(state); }
    }
    if !acceptance.is_null() {
        if row["terminal_outcome"] != "completed" || !bound(acceptance, last_attempt) ||
            Some(number(&acceptance["generation"])?) != last_generation {
            return Err("unlinked acceptance");
        }
        let tests = optional(&acceptance["tests"])?;
        let passed = optional(&acceptance["passed"])?;
        let escapes = optional(&acceptance["escapes"])?;
        let verified = optional(&acceptance["verified_ms"])?;
        if matches!((passed, tests), (Some(p), Some(t)) if p > t) || matches!((verified,wall), (Some(v),Some(w)) if v > w) {
            return Err("inconsistent acceptance");
        }
        if acceptance["status"] == "verified"
            && tests.is_some_and(|n| n > 0)
            && passed == tests
            && escapes == Some(0)
            && verified.is_some()
        {
            status = Some("verified");
            row["verified_ms"] = json!(verified);
        }
        row["tests"] = json!(tests);
        row["passed"] = json!(passed);
        row["escapes"] = json!(escapes);
    }
    row["status"] = json!(status);
    Ok(json!({"schema_version":1, "kind":kind, "project":project, "runs":[row],
              "agents":agents, "roster":[{"id":pair, "side":side,"run":key,
              "input_revision":revision, "meters":meters}]}))
}

#[cfg(test)]
mod tests {
    use super::*;

    // These envelopes also serve as standalone stdin fixtures for importer.py.
    const COMPLETE: &str = r#"{
  "schema_version": 1,
  "kind": "simulated",
  "project": "22222222222222222222222222222222",
  "runs": [
    {
      "config": "automatic",
      "category": "bug",
      "phase": "cold",
      "fixture": "c19d25e681652a84ea4614882e988f45bed4f3edede601abce9a4887e4659fdf",
      "injection": "none",
      "run_id": "44444444444444444444444444444444",
      "workers": 1,
      "retries": 0, "elapsed_ms": 100,
      "terminal_outcome": "completed",
      "verified_ms": 90,
      "tests": 2,
      "passed": 2,
      "escapes": 0,
      "status": "verified"
    }
  ],
  "agents": [],
  "roster": [
    {
      "id": "33333333333333333333333333333333",
      "side": "candidate",
      "run": {
        "config": "automatic",
        "category": "bug",
        "phase": "cold",
        "fixture": "c19d25e681652a84ea4614882e988f45bed4f3edede601abce9a4887e4659fdf",
        "injection": "none",
        "run_id": "44444444444444444444444444444444"
      },
      "input_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "meters": [
        {
          "attempt": 0,
          "dispatch_attempt": 7,
          "dispatch_generation": 2,
          "agents": [
            { "thread_id": "11111111111111111111111111111111", "generation": 2
            }
          ],
          "intervals": [
            { "generation": 2, "elapsed_ms": 80
            }
          ],
          "worker_compute_ms": 17,
          "verification_ms": 4,
          "busy_intervals": [
            { "slot": 0, "start_ms": 20, "end_ms": 60
            }
          ],
          "correction_ids": []
        }
      ]
    }
  ]
}"#;
    const RESTART: &str = r#"{
  "schema_version": 1,
  "kind": "simulated",
  "project": "22222222222222222222222222222222",
  "runs": [
    {
      "config": "automatic",
      "category": "bug",
      "phase": "cold",
      "fixture": "c19d25e681652a84ea4614882e988f45bed4f3edede601abce9a4887e4659fdf",
      "injection": "none",
      "run_id": "44444444444444444444444444444444",
      "workers": 1,
      "retries": 0, "elapsed_ms": null,
      "terminal_outcome": "completed",
      "status": null
    }
  ],
  "agents": [],
  "roster": [
    {
      "id": "33333333333333333333333333333333",
      "side": "candidate",
      "run": {
        "config": "automatic",
        "category": "bug",
        "phase": "cold",
        "fixture": "c19d25e681652a84ea4614882e988f45bed4f3edede601abce9a4887e4659fdf",
        "injection": "none",
        "run_id": "44444444444444444444444444444444"
      },
      "input_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "meters": [
        {
          "attempt": 0,
          "dispatch_attempt": 7,
          "dispatch_generation": 2,
          "agents": [
            { "thread_id": "11111111111111111111111111111111", "generation": 2
            },
            { "thread_id": "11111111111111111111111111111111", "generation": 5
            }
          ],
          "intervals": [
            { "generation": 2, "elapsed_ms": 80
            },
            { "generation": 5, "elapsed_ms": null
            }
          ],
          "worker_compute_ms": null,
          "verification_ms": null,
          "busy_intervals": null,
          "correction_ids": null
        }
      ]
    }
  ]
}"#;

    fn input() -> Value {
        let project = "2".repeat(32);
        let worker = "1".repeat(32);
        let revision = "a".repeat(64);
        let link = json!({"thread_id":worker, "revision":revision, "attempt":7, "generation":2});
        let mut segment = link.clone();
        segment["timer"] = json!({"start":{"epoch":1,"ms":10},"end":{"epoch":1,"ms":90}});
        segment["requested_model"] = json!("never-export");
        segment["provider"] = json!("codex");
        segment["confirmed_model"] = json!("fixture-model");
        let mut terminal = link.clone();
        terminal["outcome"] = json!("completed");
        let mut check = link;
        check["status"] = json!("verified");
        check["tests"] = json!(2);
        check["passed"] = json!(2);
        check["escapes"] = json!(0);
        check["verified_ms"] = json!(90);
        json!({
            "schema_version":1, "kind":"simulated", "side":"candidate",
            "project":project, "id":worker, "revision":revision,
            "pair_id":"3".repeat(32), "run_id":"4".repeat(32),
            "config":"automatic", "category":"bug", "phase":"cold",
            "fixture":"c19d25e681652a84ea4614882e988f45bed4f3edede601abce9a4887e4659fdf",
            "timer":{"start":{"epoch":1,"ms":0},"end":{"epoch":1,"ms":100}},
            "attempts":[{
                "project":project,"id":worker,"revision":revision,
                "attempt":7,"ordinal":0,"generation":2,"segments":[segment],
                "busy_intervals":[{"slot":0,"start_ms":20,"end_ms":60}],
                "worker_compute_ms":17,"verification_ms":4,"correction_ids":[]
            }],
            "terminal":terminal, "acceptance":check, "message":"never-export"
        })
    }

    fn run(data: &Value) -> Value {
        export(true, &data.to_string()).unwrap()
    }

    #[test]
    fn exact_redacted_roundtrip_and_replay() {
        let mut data = input();
        let expected: Value = serde_json::from_str(COMPLETE).unwrap();
        let a = &mut data["attempts"][0];
        let replay = a["segments"][0].clone();
        a["segments"].as_array_mut().unwrap().push(replay);
        let replay = a.clone();
        data["attempts"].as_array_mut().unwrap().push(replay);
        assert_eq!(run(&data), expected);
        data["attempts"][1]["worker_compute_ms"] = json!(99);
        assert!(export(true, &data.to_string()).is_err());
    }

    #[test]
    fn reconnect_and_missing_measurements() {
        let mut data = input();
        data["timer"]["end"]["epoch"] = json!(2);
        data["terminal"]["generation"] = json!(5);
        data["acceptance"] = Value::Null;
        let a = &mut data["attempts"][0];
        for field in ["worker_compute_ms","verification_ms","correction_ids"] {
            a[field] = Value::Null;
        }
        let mut next = a["segments"][0].clone();
        next["generation"] = json!(5);
        next["rebound_from"] = json!(2);
        next["timer"]["end"] = Value::Null;
        next["heartbeat_ms"] = json!(5000);
        a["segments"].as_array_mut().unwrap().insert(0, next);
        let expected: Value = serde_json::from_str(RESTART).unwrap();
        assert_eq!(run(&data), expected);
        data["attempts"][0]["segments"][0]["rebound_from"] = json!(1);
        assert!(export(true, &data.to_string()).is_err());
    }

    #[test]
    fn only_explicit_confirmations_and_acceptance() {
        let mut data = input();
        data["kind"] = json!("observed");
        let result = run(&data);
        assert_eq!(result["agents"][0]["confirmed_model"], "fixture-model");
        assert!(!result.to_string().contains("never-export"));
        data["attempts"][0]["segments"][0]["confirmed_model"] = Value::Null;
        data["acceptance"]["status"] = json!("failed");
        assert!(run(&data)["runs"][0]["status"].is_null());
        data["acceptance"]["status"] = json!("verified");
        data["acceptance"]["escapes"] = Value::Null;
        let result = run(&data);
        assert_eq!(result["agents"], json!([]));
        assert!(result["runs"][0]["status"].is_null());
        data["acceptance"] = Value::Null;
        data["terminal"]["outcome"] = json!("failed");
        assert_eq!(run(&data)["runs"][0]["status"], "failed");
        data["terminal"]["generation"] = json!(3);
        assert!(export(true, &data.to_string()).is_err());
    }

    #[test]
    fn ordinal_is_not_dispatch_or_monitor_generation() {
        let mut data = input();
        let mut second = data["attempts"][0].clone();
        second["ordinal"] = json!(1);
        second["attempt"] = json!(12);
        second["generation"] = json!(4);
        second["segments"][0]["attempt"] = json!(12);
        second["segments"][0]["generation"] = json!(4);
        data["attempts"].as_array_mut().unwrap().insert(0, second);
        assert!(export(true, &data.to_string()).is_err());
        for event in ["terminal","acceptance"] {
            data[event]["generation"] = json!(4);
            data[event]["attempt"] = json!(12);
        }
        let result = run(&data);
        assert_eq!(result["runs"][0]["retries"], 1);
        assert_eq!(result["roster"][0]["meters"][1]["dispatch_attempt"], 12);
    }

    #[test]
    fn authorization_bounds_and_linkage() {
        assert!(export(false, "{}").is_err());
        assert!(export(true, &" ".repeat(65537)).is_err());
        let mut data = input();
        data["acceptance"]["revision"] = json!("b".repeat(64));
        assert!(export(true, &data.to_string()).is_err());
    }
}
