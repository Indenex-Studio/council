//! Synthetic main-window path. The three orchestration tables use the DDL
//! from Studio T208 a9df37bc431aa19351099d81f505859add44f72c, orchestration::init.
//! Keep the T191 host tables minimal so reads of private columns fail.
use super::*;

pub(super) fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE projects(id TEXT PRIMARY KEY);
         CREATE TABLE accounts(id TEXT PRIMARY KEY, kind TEXT);
         CREATE TABLE threads(id TEXT PRIMARY KEY, project_id TEXT, generation INTEGER,
             kind TEXT, status TEXT, account_id TEXT, backend TEXT);
         CREATE TABLE IF NOT EXISTS orchestration_runs (id TEXT PRIMARY KEY, generation INTEGER, project TEXT, account TEXT, provider TEXT, body TEXT);
         CREATE TABLE IF NOT EXISTS orchestration_models (account TEXT, model TEXT, body TEXT, PRIMARY KEY(account,model));
         CREATE TABLE IF NOT EXISTS orchestration_usage (account TEXT, body TEXT);
         INSERT INTO projects VALUES ('private-alpha'), ('private-beta');
         INSERT INTO accounts VALUES ('private-account','codex');
         INSERT INTO threads VALUES ('private-worker','private-alpha',4,'worker','working','private-account','codex');"
    ).unwrap();
    let run = json!({
        "thread_id":"private-worker","project_id":"private-alpha","generation":4,
        "account_id":"private-account","provider":"codex","requested_model":"private-request",
        "confirmed_model":"fixture-codex","reason":"private-reason","provider_thread_id":"private-session"
    });
    let model = json!({
        "account_id":"private-account","provider":"codex","id":"fixture-codex",
        "source":"codex:model/list","verified":true,"account_available":true,
        "billing":"unknown","available":false,"observed_at_ms":NOW-50000
    });
    let quota = json!({
        "account_id":"private-account","provider":"codex","thread_id":"private-worker","generation":4,
        "remaining_pct":75,"observed_at_ms":NOW-2000,"reset_at_ms":NOW+350,
        "weekly_remaining_pct":5,"input_tokens":null,"output_tokens":null
    });
    db.execute("INSERT INTO orchestration_runs VALUES ('private-worker',4,'private-alpha','private-account','codex',?1)",[run.to_string()]).unwrap();
    db.execute(
        "INSERT INTO orchestration_models VALUES ('private-account','fixture-codex',?1)",
        [model.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO orchestration_usage VALUES ('private-account',?1)",
        [quota.to_string()],
    )
    .unwrap();
    db
}

fn observe(db: &Connection) -> Value {
    render(db, || Value::Null)
}

#[test]
fn main_window_joins_current_worker_with_independent_id_and_reset_without_writes() {
    let db = database();
    db.pragma_update(None, "query_only", true).unwrap();
    let before = db.total_changes();
    let v = observe(&db);
    assert_eq!(db.total_changes(), before);
    assert!(db.is_autocommit());
    assert_eq!(v["projects"][0]["running"], 1);
    assert_eq!(v["projects"][1]["running"], 0);
    assert_eq!(v["providers"].as_array().unwrap().len(), 1);
    let provider = &v["providers"][0];
    assert_eq!(provider["provider"], "Codex");
    assert!(provider["account"]
        .as_str()
        .unwrap()
        .starts_with("Account "));
    assert_eq!(provider["confirmed_model"], "fixture-codex");
    assert_eq!(
        provider["observed_quota"],
        json!({"used_pct":25.0,"observed_at_ms":NOW-2000,"freshness":"fresh"})
    );
    assert_eq!(v["provider_expires_at_ms"], NOW + 350);
    assert!(!v.to_string().contains("private-"));
    assert!(v.get("scheduling").is_none());
    assert!(v["projects"][0]["recommendations"].is_null());
}

#[test]
fn revoked_scope_and_obsolete_generations_cannot_reuse_a_run() {
    let db = database();
    let initial = observe(&db);
    for change in [
        "DELETE FROM projects WHERE id='private-alpha'",
        "DELETE FROM accounts",
        "UPDATE accounts SET kind='claude'",
        "UPDATE threads SET generation=5",
        "UPDATE threads SET status='done'",
        "UPDATE threads SET kind='reviewer'",
        "UPDATE threads SET project_id='private-beta'",
        "UPDATE orchestration_runs SET account='private-stale'",
        "UPDATE orchestration_runs SET body=json_set(body,'$.generation',3)",
        "UPDATE orchestration_runs SET body=json_set(body,'$.project_id','private-beta')",
    ] {
        db.execute_batch("BEGIN").unwrap();
        db.execute(change, []).unwrap();
        let denied = observe(&db);
        assert_eq!(denied["providers"], json!([]), "{change}");
        assert!(!denied.to_string().contains("fixture-codex"));
        db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(observe(&db), initial);
    }
}

#[test]
fn model_requires_a_separate_visible_matching_registry_id() {
    let db = database();
    for change in [
        "UPDATE orchestration_models SET body=json_set(body,'$.source','codex:thread')",
        "UPDATE orchestration_models SET body=json_set(body,'$.account_id','private-other')",
        "UPDATE orchestration_models SET body=json_set(body,'$.id','private-other')",
        "UPDATE orchestration_models SET body=json_set(body,'$.account_available',json('false'))",
        "UPDATE orchestration_models SET body=json_set(body,'$.verified',json('false'))",
        "UPDATE orchestration_models SET body=json_set(body,'$.observed_at_ms',1760000000001)",
        "UPDATE orchestration_runs SET body=json_set(body,'$.confirmed_model','private-model')",
        "UPDATE orchestration_runs SET body=json_set(body,'$.requested_model','fixture-codex','$.confirmed_model',NULL)",
        "DROP TABLE orchestration_models",
    ] {
        db.execute_batch("BEGIN").unwrap();
        db.execute(change,[]).unwrap();
        let view = observe(&db);
        let p = &view["providers"][0];
        assert!(p["confirmed_model"].is_null(),"{change}");
        assert_eq!(p["observed_quota"]["used_pct"],25.0);
        assert!(!view.to_string().contains("private-"));
        db.execute_batch("ROLLBACK").unwrap();
    }
    // Session init can populate Claude's cache. It is still one observation.
    db.execute_batch(
        "UPDATE accounts SET kind='claude';
         UPDATE threads SET backend='claude';
         UPDATE orchestration_runs SET provider='claude',body=json_set(body,'$.provider','claude','$.confirmed_model','fixture-claude');
         UPDATE orchestration_models SET model='fixture-claude',body=json_set(body,'$.id','fixture-claude','$.provider','claude','$.source','claude:init');
         UPDATE orchestration_usage SET body=json_set(body,'$.provider','claude');"
    ).unwrap();
    let view = observe(&db);
    let p = &view["providers"][0];
    assert_eq!(p["provider"], "Claude");
    assert!(p["confirmed_model"].is_null());
    assert_eq!(p["observed_quota"]["used_pct"], 25.0);
}

#[test]
fn shared_account_only_uses_current_authorized_workers_and_scopes_its_alias() {
    let db = database();
    let initial = observe(&db);
    db.execute_batch(
        "INSERT INTO threads VALUES ('private-other','private-beta',5,'worker','working','private-account','codex');
         INSERT INTO orchestration_runs SELECT 'private-other',5,'private-beta',account,provider,
             json_set(body,'$.thread_id','private-other','$.generation',5,'$.project_id','private-beta','$.confirmed_model',NULL)
             FROM orchestration_runs;
         INSERT INTO orchestration_usage SELECT account,
             json_set(body,'$.thread_id','private-other','$.generation',5,'$.remaining_pct',10,'$.observed_at_ms',1760000000000)
             FROM orchestration_usage;"
    ).unwrap();
    let shared = observe(&db);
    let p = &shared["providers"][0];
    assert_ne!(p["account"], initial["providers"][0]["account"]);
    assert!(p["confirmed_model"].is_null());
    assert_eq!(p["observed_quota"]["used_pct"], 90.0);
    db.execute("DELETE FROM projects WHERE id='private-beta'", [])
        .unwrap();
    let single = observe(&db);
    assert_eq!(single["providers"], initial["providers"]);
    assert_eq!(single["projects"].as_array().unwrap().len(), 1);
}

#[test]
fn quota_cannot_cross_the_account_column_or_the_read_and_reset_boundaries() {
    let db = database();
    for change in [
        "UPDATE orchestration_usage SET account='private-other'",
        "UPDATE orchestration_usage SET body=json_set(body,'$.generation',3)",
        "UPDATE orchestration_usage SET body=json_remove(body,'$.thread_id','$.generation')",
        "UPDATE orchestration_usage SET body=json_set(body,'$.observed_at_ms',1760000000001)",
        "DROP TABLE orchestration_usage",
    ] {
        db.execute_batch("BEGIN").unwrap();
        db.execute(change, []).unwrap();
        let view = delayed(&db, 20);
        assert!(view["providers"][0]["observed_quota"].is_null(), "{change}");
        assert_eq!(view["providers"][0]["confirmed_model"], "fixture-codex");
        db.execute_batch("ROLLBACK").unwrap();
    }
    assert_eq!(
        delayed(&db, 349)["providers"][0]["observed_quota"]["used_pct"],
        25.0
    );
    assert!(delayed(&db, 350)["providers"][0]["observed_quota"].is_null());
    assert_eq!(
        delayed(&db, 30000)["providers"][0]["confirmed_model"],
        "fixture-codex"
    );
    let expired = delayed(&db, 30001);
    assert!(expired["providers"].is_null());
    assert_eq!(expired["freshness"], "stale");
}

#[test]
fn a_short_reset_without_a_percentage_invalidates_the_previous_balance() {
    let db = database();
    db.execute(
        "INSERT INTO orchestration_usage SELECT account,
          json_set(body,'$.observed_at_ms',?1,'$.remaining_pct',NULL,'$.reset_at_ms',?1)
          FROM orchestration_usage",
        [NOW],
    )
    .unwrap();
    let view = observe(&db);
    assert!(view["providers"][0]["observed_quota"].is_null());
    assert_eq!(view["providers"][0]["confirmed_model"], "fixture-codex");
}

#[test]
fn excess_usage_and_incomplete_worker_inventories_fail_closed_independently() {
    let db = database();
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<256)
         INSERT INTO orchestration_usage SELECT account,body FROM orchestration_usage,n;",
    )
    .unwrap();
    let view = observe(&db);
    assert!(view["providers"][0]["observed_quota"].is_null());
    assert_eq!(view["providers"][0]["confirmed_model"], "fixture-codex");
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<256)
         INSERT INTO threads SELECT 'private-'||i,'private-alpha',1,'worker','working','private-account','codex' FROM n;"
    ).unwrap();
    let view = observe(&db);
    assert!(view["providers"].is_null());
    assert_eq!(view["projects"][0]["running"], 257);
}

fn delayed(db: &Connection, delay: i64) -> Value {
    let time = Cell::new(NOW);
    serde_json::to_value(
        capture(
            "main",
            || metadata(db, RUNNING),
            || {
                time.set(NOW + delay);
                json!({"sampled_at_ms":time.get()})
            },
            || time.get(),
        )
        .unwrap(),
    )
    .unwrap()
}
