#[path = "desktop_attempt_tests.rs"]
mod attempt_tests;
#[path = "desktop_binding_tests.rs"]
mod binding_tests;

use super::*;
use serde_json::json;
use std::cell::Cell;

const NOW: i64 = 1_760_000_000_000;
const RUNNING: &[&str] = &["starting", "working", "waiting_for_you"];

fn catalog() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    // Deliberately omit credentials, message bodies, and most project fields.
    db.execute_batch(
        "CREATE TABLE projects(id TEXT PRIMARY KEY, repo_path TEXT);
         CREATE TABLE threads(project_id TEXT, kind TEXT, status TEXT);
         INSERT INTO projects VALUES ('private-beta','/home/private-beta'),('private-alpha','/home/private-alpha');
         INSERT INTO threads VALUES
           ('private-alpha','worker','working'),('private-alpha','worker','waiting_for_you'),
           ('private-alpha','worker','queued'),('private-alpha','worker','idle'),
           ('private-alpha','coordinator','working'),('private-alpha','reviewer','queued'),
           ('private-beta','worker','cloud_pending'),('private-beta','worker','done'),
           ('private-orphan','worker','queued');"
    ).unwrap();
    db
}

fn render(db: &Connection, sample: impl FnOnce() -> Value) -> Value {
    let result = capture("main", || metadata(db, RUNNING), sample, || NOW).unwrap();
    serde_json::to_value(result).unwrap()
}

#[test]
fn desktop_fixture_is_read_only_redacted_and_sampled_once() {
    let db = catalog();
    let before = db.total_changes();
    db.pragma_update(None, "query_only", true).unwrap();
    let calls = Cell::new(0);
    let result = render(&db, || {
        calls.set(calls.get() + 1);
        json!({
            "sampled_at_ms": NOW, "interval_ms":null, "cpu_percent":null,
            "memory_total_bytes": 4000, "memory_available_bytes": 1000,
            "device":"/home/private-device", "gpu_percent": 23, "secret":"private-token"
        })
    });
    let expected: Value = serde_json::from_str(include_str!("desktop.snapshot.json")).unwrap();
    assert_eq!(result, expected);
    assert!(!result.to_string().contains("private"));
    assert_eq!(calls.get(), 1);
    assert_eq!(db.total_changes(), before);
}

#[test]
fn desktop_delayed_unavailable_sample_does_not_redate_project_counts() {
    let db = catalog();
    for (delay, expected) in [(30_001, "stale"), (30_000, "fresh"), (1, "fresh")] {
        let time = Cell::new(NOW);
        let response = capture(
            "main",
            || {
                time.set(NOW + 1);
                metadata(&db, RUNNING)
            },
            || {
                time.set(NOW + delay);
                json!({"sampled_at_ms": null, "cpu_percent": null})
            },
            || time.get(),
        )
        .unwrap();
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["freshness"], expected, "elapsed {delay} ms");
        assert_eq!(value["captured_at_ms"], NOW);
        assert_eq!(value["devices"][0]["freshness"], "unknown");
        assert!(value["devices"][0]["cpu_used_pct"].is_null());
    }
}

#[test]
fn desktop_delayed_sample_keeps_its_own_valid_timestamp() {
    let db = catalog();
    for (sampled, expected) in [(NOW + 10, "fresh"), (NOW + 21, "unknown")] {
        let time = Cell::new(NOW);
        let response = capture(
            "main",
            || metadata(&db, RUNNING),
            || {
                time.set(NOW + 20);
                json!({"sampled_at_ms":sampled, "interval_ms":500, "cpu_percent":25})
            },
            || time.get(),
        )
        .unwrap();
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["captured_at_ms"], NOW);
        let local = &value["devices"][0];
        assert_eq!(local["freshness"], expected);
        if expected == "fresh" {
            assert_eq!(local["observed_at_ms"], sampled);
            assert_eq!(local["cpu_used_pct"], 25.0);
        } else {
            assert!(local["observed_at_ms"].is_null() && local["cpu_used_pct"].is_null());
        }
    }
}

#[test]
fn desktop_guard_denies_other_windows_before_reading_or_sampling() {
    for caller in ["", "remote", "popout-123", "main-other"] {
        assert!(capture(
            caller,
            || panic!("unexpected read"),
            || panic!("unexpected sample"),
            || panic!("unexpected clock")
        )
        .is_err());
    }
    assert!(!include_str!("../remote/dispatch.rs").contains("optimization_snapshot"));
}

#[test]
fn desktop_missing_metadata_or_telemetry_does_not_invent_availability() {
    let empty = Connection::open_in_memory().unwrap();
    let error = capture(
        "main",
        || metadata(&empty, RUNNING),
        || panic!("unexpected sample"),
        || NOW,
    )
    .err()
    .unwrap();
    assert_eq!(error, "Project observations unavailable.");

    let db = catalog();
    db.execute_batch(
        "DELETE FROM threads;
         INSERT INTO threads VALUES ('private-alpha','worker','starting'),
           ('private-beta','worker','new-unknown-status');",
    )
    .unwrap();
    let result = render(&db, || Value::Null);
    assert!(result["devices"].is_null() && result["providers"].is_null());
    assert_eq!(result["projects"][0]["running"], 1);
    assert_eq!(result["projects"][0]["queued"], 0);
    assert!(result["projects"][1]["running"].is_null());
    assert!(result["projects"][1]["queued"].is_null());
    assert!(result.get("scheduling").is_none() && result.get("verification").is_none());

    db.execute("DELETE FROM threads", []).unwrap();
    let no_workers = render(
        &db,
        || json!({"sampled_at_ms":NOW-30_001, "cpu_percent":50, "interval_ms":1000}),
    );
    assert_eq!(no_workers["projects"][0]["running"], 0);
    assert_eq!(no_workers["devices"][0]["freshness"], "stale");
    assert!(no_workers["devices"][0]["cpu_used_pct"].is_null());
    db.execute("DELETE FROM projects", []).unwrap();
    assert_eq!(render(&db, || Value::Null)["projects"], json!([]));
}

#[test]
fn desktop_refresh_and_rollback_do_not_cache_project_state() {
    let db = catalog();
    let original = render(&db, || Value::Null);
    db.execute_batch(
        "BEGIN;
         INSERT INTO projects VALUES ('private-aaa','/private');
         UPDATE threads SET status='done' WHERE project_id='private-alpha';",
    )
    .unwrap();
    let refreshed = render(&db, || Value::Null);
    assert_eq!(
        refreshed["projects"][1]["project_id"],
        original["projects"][0]["project_id"]
    );
    assert_eq!(refreshed["projects"][1]["running"], 0);
    assert_eq!(refreshed["projects"][2], original["projects"][1]);
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(render(&db, || Value::Null), original);
}

#[test]
fn desktop_overflow_never_reports_partial_totals() {
    let db = catalog();
    db.execute_batch("DELETE FROM threads;").unwrap();
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < ?1)
        INSERT INTO threads SELECT 'private-alpha','worker','queued' FROM n",
        [MAX_THREADS],
    )
    .unwrap();
    assert_eq!(
        render(&db, || Value::Null)["projects"][0]["queued"],
        MAX_THREADS
    );
    db.execute(
        "INSERT INTO threads VALUES ('private-beta','worker','starting')",
        [],
    )
    .unwrap();
    let over = render(&db, || Value::Null);
    assert!(over["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["running"].is_null() && p["queued"].is_null()));
    for i in 2..=MAX_PROJECTS {
        db.execute("INSERT INTO projects(id) VALUES(?1)", [i])
            .unwrap();
    }
    assert!(render(&db, || panic!("unexpected sample")).is_null());
}
