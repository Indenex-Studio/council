//! Each model's track record, per project and task type, for live routing.
//!
//! When a worker reaches Council's `done`, its run is recorded once: the
//! model and effort it actually ran with, how long the first pass took (from
//! start to its first recorded review, or to done when nobody reviewed it) and
//! how many reviews failed before acceptance. `history` turns the fresh records
//! for one request into `policy::route` history rows, so the policy predicts
//! `pass + corrections × pass` and a model or effort that needs fewer
//! corrections reaches acceptance sooner and ranks higher.
//!
//! Records are scoped to the project and provider, never the account, so a
//! second account with the same models shares what the first one learned.
//! Account capacity stays with the usage windows the router already reads.
//! Runs on a CLI default with no known model cannot be attributed and are
//! skipped. A route with fewer than `MIN_SAMPLES` fresh records for a model,
//! effort and speed gets none of them, so one lucky or unlucky task never
//! moves a decision, and the policy keeps its cold-start estimates.

use crate::store::Thread;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const DAY: i64 = 86_400_000;
/// Older records stop counting: models, prompts and the project change.
pub(crate) const FRESH_MS: i64 = 30 * DAY;
/// Matches the policy's own minimum before history may raise an effort.
pub(crate) const MIN_SAMPLES: usize = 3;
/// Newest records kept per model, effort and speed, so old habits fade.
const RECENT: usize = 20;

pub fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS orchestration_outcomes(
            id TEXT PRIMARY KEY, project TEXT NOT NULL, account TEXT, provider TEXT NOT NULL,
            model TEXT NOT NULL, effort TEXT, speed TEXT NOT NULL, task_kind TEXT NOT NULL,
            stage TEXT NOT NULL, first_pass_ms INTEGER NOT NULL, corrections INTEGER NOT NULL,
            finished_at INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS orchestration_outcomes_route
            ON orchestration_outcomes(project, provider, task_kind, stage, finished_at);",
    )?;
    Ok(())
}

/// Record a worker that has just been accepted. Call inside the transaction
/// that marks it done, with the thread as it was before. Idempotent per thread.
pub(crate) fn record_in(c: &Connection, before: &Thread, now: i64) -> Result<()> {
    if before.kind != "worker" || before.status == "done" {
        return Ok(());
    }
    record(c, &before.id, &before.project_id, before.started_at, now)
}

fn record(c: &Connection, id: &str, project: &str, started: Option<i64>, now: i64) -> Result<()> {
    let Some(started) = started.filter(|t| *t > 0 && *t <= now) else {
        return Ok(());
    };
    let run: Option<(Option<String>, String, String)> = c
        .query_row(
            "SELECT account, provider, body FROM orchestration_runs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((account, provider, body)) = run else {
        return Ok(());
    };
    let body: Value = serde_json::from_str(&body).unwrap_or_default();
    let model = body["confirmed_model"]
        .as_str()
        .or(body["requested_model"].as_str())
        .filter(|m| !m.is_empty());
    let Some(model) = model else {
        return Ok(());
    };
    if body["mixed"] == true || body["provider"].as_str().is_some_and(|p| p != provider) {
        return Ok(());
    }
    let facts: Value = c
        .query_row(
            "SELECT body FROM orchestration_tasks WHERE id=?1",
            [id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|b| serde_json::from_str(&b).ok())
        .unwrap_or_default();
    let text = |k: &str| facts[k].as_str().unwrap_or_default().to_owned();
    let (failed, first_review): (i64, Option<i64>) = c.query_row(
        "SELECT count(CASE WHEN json_extract(data,'$.passed')=0 THEN 1 END),
                min(CASE WHEN created_at>=?2 THEN created_at END)
         FROM thread_items WHERE thread_id=?1 AND kind='review'",
        params![id, started],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let first_pass = first_review.unwrap_or(now) - started;
    if !(1..=DAY).contains(&first_pass) {
        return Ok(());
    }
    c.execute(
        "INSERT OR REPLACE INTO orchestration_outcomes
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            id,
            project,
            account,
            provider,
            model,
            // What the provider reported beats what was asked; unknown stays unknown.
            body["confirmed_effort"].as_str().or(body["effort"].as_str()),
            body["speed"].as_str().unwrap_or("standard"),
            text("task_kind"),
            text("stage"),
            first_pass,
            failed.min(100),
            now
        ],
    )?;
    Ok(())
}

/// `policy::route` history rows for one request. Empty when there is too
/// little fresh evidence; the policy then keeps its cold-start estimates.
pub(crate) fn history(c: &Connection, project: &str, input: &Value, now: i64) -> Result<Value> {
    let provider = input["provider"].as_str().unwrap_or_default();
    let kind = input["task_kind"].as_str().unwrap_or_default();
    let stage = input["stage"].as_str().unwrap_or_default();
    let mut q = c.prepare(
        "SELECT model, effort, speed, first_pass_ms, corrections FROM orchestration_outcomes
         WHERE project=?1 AND provider=?2 AND task_kind=?3 AND stage=?4 AND finished_at>=?5
           AND finished_at<=?6
         ORDER BY finished_at DESC, id",
    )?;
    let mut groups: BTreeMap<(String, Option<String>, String), Vec<(i64, i64)>> = BTreeMap::new();
    let rows = q.query_map(
        params![project, provider, kind, stage, now - FRESH_MS, now],
        |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), (r.get(3)?, r.get(4)?))),
    )?;
    for row in rows {
        let (key, sample) = row?;
        let group = groups.entry(key).or_default();
        if group.len() < RECENT {
            group.push(sample);
        }
    }
    let mut out = Vec::new();
    for ((model, effort, speed), samples) in groups {
        // The policy would count a run of unknown effort as evidence for every
        // effort, so it could neither rank nor raise one fairly. Leave it out.
        let Some(effort) = effort else { continue };
        if samples.len() < MIN_SAMPLES {
            continue;
        }
        for (first_pass, corrections) in samples {
            out.push(json!({"provider":provider, "model":model, "task_kind":kind,
                "effort":effort, "speed":speed, "elapsed_ms":first_pass,
                "corrections":corrections, "accepted":true}));
        }
    }
    Ok(Value::Array(out))
}

/// Per model and effort: tasks accepted, mean first pass and mean corrections,
/// over the fresh window. For the dashboard and the coordinator.
pub(crate) fn summary(c: &Connection, project: &str, now: i64) -> Result<Value> {
    let mut q = c.prepare(
        "SELECT provider, model, effort, task_kind, count(*), avg(first_pass_ms), avg(corrections)
         FROM orchestration_outcomes WHERE project=?1 AND finished_at>=?2
         GROUP BY provider, model, effort, task_kind ORDER BY task_kind, provider, model, effort",
    )?;
    let rows = q.query_map(params![project, now - FRESH_MS], |r| {
        Ok(json!({"provider":r.get::<_,String>(0)?, "model":r.get::<_,String>(1)?,
            "effort":r.get::<_,Option<String>>(2)?, "task_kind":r.get::<_,String>(3)?,
            "tasks":r.get::<_,i64>(4)?, "mean_first_pass_ms":r.get::<_,f64>(5)?.round() as i64,
            "mean_corrections":r.get::<_,f64>(6)?}))
    })?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
}

#[cfg(test)]
mod tests {
    use super::super::policy;
    use super::*;

    const NOW: i64 = 1_795_000_000_000;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE orchestration_runs (id TEXT PRIMARY KEY, generation INTEGER, project TEXT, account TEXT, provider TEXT, body TEXT);
             CREATE TABLE orchestration_tasks (id TEXT PRIMARY KEY, body TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE thread_items(id TEXT PRIMARY KEY, thread_id TEXT, kind TEXT, data TEXT, created_at INTEGER);",
        )
        .unwrap();
        init(&c).unwrap();
        c
    }

    /// One accepted worker run: model, effort, first pass in ms, failed reviews.
    fn finish(c: &Connection, id: &str, model: &str, effort: &str, pass: i64, failed: usize) {
        let body = json!({"provider":"codex","confirmed_model":model,"effort":effort,"speed":"standard"});
        c.execute("INSERT INTO orchestration_runs VALUES(?1,1,'p','acct','codex',?2)",
            params![id, body.to_string()]).unwrap();
        c.execute("INSERT INTO orchestration_tasks(id,body) VALUES(?1,'{\"task_kind\":\"coding\"}')",
            [id]).unwrap();
        let start = NOW - 100_000;
        for i in 0..=failed {
            let passed = i == failed;
            c.execute("INSERT INTO thread_items VALUES(?1,?2,'review',?3,?4)",
                params![format!("{id}-{i}"), id, json!({"passed":passed}).to_string(),
                    start + pass + i as i64]).unwrap();
        }
        record(c, id, "p", Some(NOW - 100_000), NOW).unwrap();
    }

    fn model(id: &str) -> Value {
        json!({"id":id, "provider":"codex", "available":true, "efforts":["medium","high"],
            "speeds":["standard"], "context_window":128000, "capabilities":["coding"]})
    }

    fn request(c: &Connection) -> Value {
        let mut input = json!({"provider":"codex","task_kind":"coding","risk":"low",
            "models":[model("a"), model("b")], "now_ms":NOW});
        input["history"] = history(c, "p", &input, NOW).unwrap();
        input
    }

    #[test]
    fn records_first_pass_and_failed_reviews() {
        let c = db();
        finish(&c, "w", "a", "medium", 40_000, 2);
        let row: (String, Option<String>, String, i64, i64) = c.query_row(
            "SELECT model, effort, task_kind, first_pass_ms, corrections FROM orchestration_outcomes",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap();
        assert_eq!(row, ("a".into(), Some("medium".into()), "coding".into(), 40_000, 2));
        // A run with no known model cannot be attributed.
        c.execute("DELETE FROM orchestration_outcomes", []).unwrap();
        c.execute("UPDATE orchestration_runs SET body='{\"provider\":\"codex\"}'", []).unwrap();
        record(&c, "w", "p", Some(NOW - 100_000), NOW).unwrap();
        // Neither can one with no start, or one longer than a day.
        record(&c, "x", "p", None, NOW).unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM orchestration_outcomes", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn switched_runs_are_skipped_and_confirmed_effort_wins() {
        let c = db();
        let run = |body: Value| {
            c.execute("INSERT OR REPLACE INTO orchestration_runs VALUES('w',1,'p','acct','codex',?1)",
                [body.to_string()]).unwrap();
            c.execute("DELETE FROM orchestration_outcomes", []).unwrap();
            record(&c, "w", "p", Some(NOW - 100_000), NOW).unwrap();
            c.query_row("SELECT effort FROM orchestration_outcomes", [], |r| r.get::<_, Option<String>>(0))
                .optional().unwrap()
        };
        let body = json!({"provider":"codex","requested_model":"a","effort":null,
            "confirmed_effort":"high"});
        assert_eq!(run(body.clone()), Some(Some("high".into())));
        let mut mixed = body;
        mixed["mixed"] = json!(true);
        assert_eq!(run(mixed), None);
        // Unknown effort is recorded but never offered to the policy.
        assert_eq!(run(json!({"provider":"codex","requested_model":"a"})), Some(None));
        for i in 0..3 {
            c.execute("INSERT INTO orchestration_outcomes VALUES(?1,'p','acct','codex','a',NULL,
                'standard','coding','',1000,0,?2)", params![format!("u{i}"), NOW]).unwrap();
        }
        assert_eq!(request(&c)["history"], json!([]));
    }

    #[test]
    fn without_a_review_the_whole_run_is_the_first_pass() {
        let c = db();
        let body = json!({"provider":"codex","requested_model":"a","effort":null});
        c.execute("INSERT INTO orchestration_runs VALUES('w',1,'p','acct','codex',?1)",
            [body.to_string()]).unwrap();
        record(&c, "w", "p", Some(NOW - 100_000), NOW).unwrap();
        let (pass, kind): (i64, String) = c.query_row(
            "SELECT first_pass_ms, task_kind FROM orchestration_outcomes", [],
            |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((pass, kind.as_str()), (100_000, ""));
    }

    #[test]
    fn fewer_corrections_win_once_there_is_enough_evidence() {
        let c = db();
        // Cold start: equal estimates, so the lexical tie-break picks a.
        assert_eq!(policy::route(&request(&c))["model"], "a");
        // a passes fast but needs two corrections each time; b is slower and clean.
        for i in 0..2 {
            finish(&c, &format!("a{i}"), "a", "medium", 30_000, 2);
            finish(&c, &format!("b{i}"), "b", "medium", 50_000, 0);
        }
        assert_eq!(request(&c)["history"], json!([]), "two samples are not a track record");
        assert_eq!(policy::route(&request(&c))["model"], "a");
        finish(&c, "a2", "a", "medium", 30_000, 2);
        finish(&c, "b2", "b", "medium", 50_000, 0);
        let out = policy::route(&request(&c));
        assert_eq!(out["model"], "b", "{out}");
        assert_eq!(out["trace"]["candidates"][0]["samples"], 3);
    }

    #[test]
    fn history_can_raise_an_automatic_effort() {
        let c = db();
        for i in 0..3 {
            finish(&c, &format!("m{i}"), "a", "medium", 30_000, 3);
            finish(&c, &format!("h{i}"), "a", "high", 50_000, 0);
        }
        let mut input = request(&c);
        input["models"] = json!([model("a")]);
        let out = policy::route(&input);
        assert_eq!((out["model"].as_str(), out["effort"].as_str()), (Some("a"), Some("high")), "{out}");
        // An explicit or pinned effort is never overridden.
        input["effort"] = json!("medium");
        assert_eq!(policy::route(&input)["effort"], "medium");
        // Only one effort measured: the automatic level stands.
        c.execute("DELETE FROM orchestration_outcomes WHERE effort='high'", []).unwrap();
        let mut input = request(&c);
        input["models"] = json!([model("a")]);
        assert_eq!(policy::route(&input)["effort"], "medium");
    }

    #[test]
    fn stale_other_project_and_other_task_records_do_not_count() {
        let c = db();
        for i in 0..3 {
            finish(&c, &format!("b{i}"), "b", "medium", 50_000, 0);
        }
        assert_eq!(request(&c)["history"].as_array().unwrap().len(), 3);
        assert_eq!(history(&c, "q", &request(&c), NOW).unwrap(), json!([]));
        let mut tests = request(&c);
        tests["task_kind"] = json!("testing");
        assert_eq!(history(&c, "p", &tests, NOW).unwrap(), json!([]));
        assert_eq!(history(&c, "p", &request(&c), NOW + FRESH_MS + 1).unwrap(), json!([]));
        let s = summary(&c, "p", NOW).unwrap();
        assert_eq!(s[0]["tasks"], 3);
        assert_eq!(s[0]["mean_corrections"], 0.0);
    }
}
