//! Only the host fixtures supply benchmark authorization and independent
//! meters. T226 fa4cd811 dispatch/queue DDL, T208 a9df37bc run bodies.
use super::*;
use attempts::{Measurements, Pair, Run};

const PROJECT: &str = "private-alpha";
const ACCOUNT: &str = "private-account";
const BASE: &str = "private-worker";
const RECENT: &str = "private-candidate";

fn database() -> Connection {
    let db = binding_tests::database();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS optimization_dispatch (
            id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT NOT NULL, revision TEXT NOT NULL,
            attempt INTEGER NOT NULL, generation INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS optimization_work_queue (
            seq INTEGER PRIMARY KEY,
            project TEXT NOT NULL,
            id TEXT NOT NULL,
            definition TEXT NOT NULL,
            generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
            phase TEXT NOT NULL DEFAULT 'queued',
            starts INTEGER NOT NULL DEFAULT 0 CHECK(starts BETWEEN 0 AND generation),
            UNIQUE(project, id)
        ) STRICT;
        UPDATE threads SET status='done';
        INSERT INTO threads VALUES ('private-candidate','private-alpha',5,'worker','done','private-account','codex');
        INSERT INTO orchestration_runs SELECT 'private-candidate',5,project,account,provider,
            json_set(body,'$.thread_id','private-candidate','$.generation',5)
            FROM orchestration_runs;"
    ).unwrap();
    for (thread, generation) in [(BASE, 4), (RECENT, 5)] {
        let revision = "a".repeat(64);
        db.execute(
            "INSERT INTO optimization_dispatch VALUES (?1,?2,?3,7,?4)",
            params![thread, PROJECT, revision, generation],
        )
        .unwrap();
        db.execute(
            "INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
            VALUES (?1,?2,?3,7,'done',1)",
            params![
                PROJECT,
                thread,
                json!({"project":PROJECT,"id":thread,"owner":ACCOUNT,"input_revision":revision})
                    .to_string()
            ],
        )
        .unwrap();
    }
    db
}

fn clock(end: u64) -> Value {
    json!({"start":{"epoch":1,"ms":0},"end":{"epoch":1,"ms":end}})
}

fn event(candidate: bool) -> Value {
    let worker = if candidate { "1" } else { "2" }.repeat(32);
    let generation = if candidate { 5 } else { 4 };
    let link =
        json!({"thread_id":worker,"attempt":7,"generation":generation,"revision":"a".repeat(64)});
    let mut segment = link.clone();
    segment["timer"] = clock(50);
    // No final model in the input. The desktop must obtain it from the
    // independently matched durable run, never the request or the catalog.
    let mut terminal = link.clone();
    terminal["outcome"] = json!("completed");
    let mut acceptance = link;
    for (k, v) in json!({"status":"verified","tests":3,"passed":3,"escapes":0,"verified_ms":90})
        .as_object()
        .unwrap()
    {
        acceptance[k] = v.clone();
    }
    json!({
        "schema_version":1,"kind":"observed","project":"3".repeat(32),"id":worker,
        "pair_id":"4".repeat(32),"run_id":if candidate {"5"} else {"6"}.repeat(32),
        "side":if candidate {"candidate"} else {"baseline"},"revision":"a".repeat(64),
        "config":"automatic","category":"bug","fixture":"f".repeat(64),"phase":"cold",
        "timer":clock(100),"terminal":terminal,"acceptance":acceptance,
        "attempts":[{"ordinal":0,"attempt":7,"generation":generation,"revision":"a".repeat(64),
            "project":"3".repeat(32),"id":worker,"segments":[segment],
            "busy_intervals":[{"slot":0,"start_ms":2,"end_ms":30}],
            "verification_ms":15,"correction_ids":[]}],
        "message":"private-unused"
    })
}

fn view(
    db: &Connection,
    candidates: &[Value],
    authorized: bool,
    subscription: Option<&str>,
) -> Value {
    let before = event(false).to_string();
    let after: Vec<_> = candidates.iter().map(Value::to_string).collect();
    let snapshots: Vec<_> = after.iter().map(String::as_str).collect();
    let pair = Pair {
        id: &"4".repeat(32),
        baseline: Run {
            thread: BASE,
            worker_token: &"2".repeat(32),
            account: ACCOUNT,
            run_id: &"6".repeat(32),
            subscription: Some("private-plan"),
            snapshots: &[&before],
        },
        candidate: Run {
            thread: RECENT,
            worker_token: &"1".repeat(32),
            account: ACCOUNT,
            run_id: &"5".repeat(32),
            subscription,
            snapshots: &snapshots,
        },
    };
    let batch = Measurements {
        project: PROJECT,
        project_token: &"3".repeat(32),
        authorized,
        baseline_ms: Some(7_200_000),
        candidate_ms: Some(3_600_000),
        pairs: &[pair],
    };
    capture_batches(db, &[batch], 0)
}

fn capture_batches(db: &Connection, batches: &[Measurements<'_>], elapsed: i64) -> Value {
    let time = Cell::new(NOW);
    let snapshot = capture(
        "main",
        || metadata_with_attempts(db, RUNNING, batches),
        || {
            time.set(NOW + elapsed);
            Value::Null
        },
        || time.get(),
    )
    .unwrap();
    serde_json::to_value(snapshot).unwrap()
}

fn render_runs(db: &Connection, runs: &[Value]) -> Value {
    view(db, runs, true, Some("private-plan"))
}

fn unknown(view: &Value) {
    let p = &view["projects"][0];
    assert!(p["recent"].is_null() && p["cohort"].is_null(), "{p}");
}

#[test]
fn replayed_terminal_is_one_observation_with_the_original_full_windows() {
    let db = database();
    db.pragma_update(None, "query_only", true).unwrap();
    let writes = db.total_changes();
    let v = render_runs(&db, &[event(true), event(true)]);
    assert_eq!(v, render_runs(&db, &[event(true)]));
    assert_eq!(
        v["projects"][0]["recent"],
        json!({
        "label":"Observed acceptances · recent (60 min)","completed":1,"tasks_per_hour":1.0})
    );
    assert_eq!(v["projects"][0]["cohort"]["tasks_per_hour"], 0.5);
    assert!(v["projects"][1]["recent"].is_null());
    assert!(!v.to_string().contains("private-"));
    assert!(v.get("scheduling").is_none());
    let mut failed = event(true);
    failed["terminal"]["outcome"] = json!("failed");
    failed["acceptance"] = Value::Null;
    unknown(&render_runs(&db, &[event(true), failed.clone()]));
    let rejected = render_runs(&db, &[failed]);
    assert_eq!(rejected["projects"][0]["recent"]["completed"], 0);
    assert_eq!(db.total_changes(), writes);
}

#[test]
fn reconnect_needs_a_committed_predecessor_and_its_own_model_evidence() {
    let db = database();
    let mut data = event(true);
    let attempt = &mut data["attempts"][0];
    attempt["generation"] = json!(2);
    let mut previous = attempt["segments"][0].clone();
    previous["generation"] = json!(2);
    previous["provider"] = json!("codex");
    previous["confirmed_model"] = json!("fixture-codex");
    attempt["segments"].as_array_mut().unwrap().push(previous);
    unknown(&render_runs(&db, &[data.clone()]));
    data["attempts"][0]["segments"][0]["rebound_from"] = json!(2);
    assert_eq!(
        render_runs(&db, &[data.clone()])["projects"][0]["recent"]["completed"],
        1
    );
    data["attempts"][0]["segments"][1]["confirmed_model"] = Value::Null;
    unknown(&render_runs(&db, &[data.clone()]));
    data["attempts"][0]["segments"][1]["confirmed_model"] = json!("different");
    unknown(&render_runs(&db, &[data]));
    db.execute("UPDATE threads SET generation=6 WHERE id=?1", [RECENT])
        .unwrap();
    unknown(&render_runs(&db, &[event(true)]));
}

#[test]
fn correction_must_match_both_confirmed_starts_and_the_final_checker() {
    let db = database();
    let mut data = event(true);
    let mut first = data["attempts"][0].clone();
    first["attempt"] = json!(6);
    first["generation"] = json!(3);
    first["segments"][0]["attempt"] = json!(6);
    first["segments"][0]["generation"] = json!(3);
    first["segments"][0]["provider"] = json!("codex");
    first["segments"][0]["confirmed_model"] = json!("fixture-codex");
    data["attempts"][0]["ordinal"] = json!(1);
    data["attempts"][0]["correction_ids"] = json!(["a".repeat(32), "a".repeat(32)]);
    data["attempts"].as_array_mut().unwrap().push(first);
    unknown(&render_runs(&db, &[data.clone()]));
    db.execute(
        "UPDATE optimization_work_queue SET starts=2 WHERE id=?1",
        [RECENT],
    )
    .unwrap();
    assert_eq!(
        render_runs(&db, &[data.clone()])["projects"][0]["recent"]["completed"],
        1
    );
    data["acceptance"]["attempt"] = json!(6);
    unknown(&render_runs(&db, &[data]));
}

#[test]
fn fresh_authorization_and_durable_links_are_required_on_every_capture() {
    let db = database();
    unknown(&render(&db, || Value::Null)); // T191 has no benchmark authorization feed.
    let events = [event(true)];
    unknown(&view(&db, &events, false, Some("private-plan")));
    unknown(&view(&db, &events, true, None));
    unknown(&view(&db, &events, true, Some("different")));
    let original = render_runs(&db, &events);
    for sql in [
        "DELETE FROM accounts",
        "DELETE FROM projects WHERE id='private-alpha'",
        "UPDATE threads SET project_id='private-beta' WHERE id='private-candidate'",
        "UPDATE optimization_work_queue SET phase='uncertain'",
        "UPDATE optimization_work_queue SET definition=json_set(definition,'$.owner','private-other')",
        "UPDATE optimization_dispatch SET revision=lower(hex(zeroblob(32)))",
        "UPDATE orchestration_runs SET body=json_set(body,'$.confirmed_model',NULL)",
        "DROP TABLE optimization_dispatch",
    ] {
        db.execute_batch("BEGIN").unwrap();
        db.execute(sql, []).unwrap();
        unknown(&render_runs(&db, &events));
        db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(render_runs(&db, &events), original);
    }
}

#[test]
fn aggregate_the_whole_project_once_and_reject_ambiguous_or_stale_rosters() {
    let db = database();
    for (source, copy) in [(BASE, "private-b2"), (RECENT, "private-c2")] {
        db.execute(
            "INSERT INTO threads SELECT ?2,project_id,generation,kind,status,account_id,backend
            FROM threads WHERE id=?1",
            [source, copy],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_runs SELECT ?2,generation,project,account,provider,
            json_set(body,'$.thread_id',?2) FROM orchestration_runs WHERE id=?1",
            [source, copy],
        )
        .unwrap();
        db.execute(
            "INSERT INTO optimization_dispatch SELECT ?2,project,revision,attempt,generation
            FROM optimization_dispatch WHERE id=?1",
            [source, copy],
        )
        .unwrap();
        db.execute(
            "INSERT INTO optimization_work_queue(project,id,definition,generation,phase,starts)
            SELECT project,?2,json_set(definition,'$.id',?2),generation,phase,starts
            FROM optimization_work_queue WHERE id=?1",
            [source, copy],
        )
        .unwrap();
    }
    let second = |candidate| {
        let mut data = event(candidate);
        data["pair_id"] = json!("b".repeat(32));
        data["run_id"] = json!(if candidate { "7" } else { "8" }.repeat(32));
        let worker = json!(if candidate { "9" } else { "0" }.repeat(32));
        for path in [
            "/id",
            "/attempts/0/id",
            "/attempts/0/segments/0/thread_id",
            "/terminal/thread_id",
            "/acceptance/thread_id",
        ] {
            *data.pointer_mut(path).unwrap() = worker.clone();
        }
        data.to_string()
    };
    let events = [
        event(false).to_string(),
        event(true).to_string(),
        second(false),
        second(true),
    ];
    let snapshots = events.each_ref().map(|s| [s.as_str()]);
    let workers = ["2", "1", "0", "9"].map(|v| v.repeat(32));
    let runs = ["6", "5", "8", "7"].map(|v| v.repeat(32));
    let run = |thread, i: usize| Run {
        thread,
        worker_token: &workers[i],
        run_id: &runs[i],
        snapshots: &snapshots[i],
        account: ACCOUNT,
        subscription: Some("private-plan"),
    };
    let pairs = [
        Pair {
            id: &"4".repeat(32),
            baseline: run(BASE, 0),
            candidate: run(RECENT, 1),
        },
        Pair {
            id: &"b".repeat(32),
            baseline: run("private-b2", 2),
            candidate: run("private-c2", 3),
        },
    ];
    let project_token = "3".repeat(32);
    let batch = |project| Measurements {
        project,
        project_token: &project_token,
        authorized: true,
        baseline_ms: Some(7_200_000),
        candidate_ms: Some(3_600_000),
        pairs: &pairs,
    };
    let capture_at = |elapsed| capture_batches(&db, &[batch(PROJECT)], elapsed);
    let full = capture_at(30_000);
    assert_eq!(full["projects"][0]["recent"]["tasks_per_hour"], 2.0);
    assert_eq!(full["projects"][0]["cohort"]["tasks_per_hour"], 1.0);
    unknown(&capture_at(30_001));
    unknown(&capture_batches(
        &db,
        &[batch(PROJECT), batch("private-beta")],
        0,
    ));
    // One missing member must not leave a smaller, better-looking cohort.
    db.execute(
        "DELETE FROM optimization_dispatch WHERE id='private-b2'",
        [],
    )
    .unwrap();
    unknown(&capture_at(0));
}

#[test]
fn missing_independent_measurements_never_turn_into_acceptances_or_zeroes() {
    let db = database();
    for path in [
        "/timer/end",
        "/attempts/0/segments/0/timer/start",
        "/attempts/0/verification_ms",
        "/attempts/0/busy_intervals",
        "/attempts/0/correction_ids",
        "/acceptance",
        "/acceptance/verified_ms",
        "/terminal",
    ] {
        let mut data = event(true);
        *data.pointer_mut(path).unwrap() = Value::Null;
        data["attempts"][0]["worker_compute_ms"] = json!(45);
        unknown(&render_runs(&db, &[data]));
    }
    let mut simulated = event(true);
    simulated["kind"] = json!("simulated");
    unknown(&render_runs(&db, &[simulated]));
    let mut oversized = event(true);
    oversized["message"] = json!("x".repeat(65536));
    unknown(&render_runs(&db, &[oversized]));
}
