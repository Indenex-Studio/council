use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde_json::json;
use std::{fs, path::Path, sync::Mutex};
use store::{
    auto_merge,
    projects::enrollment::*,
    proof::{self, Revision},
    schema, Store,
};

mod orchestration {
    use anyhow::{bail, ensure, Context, Result};
    use rusqlite::OptionalExtension;
    use serde_json::{json, Value};
    enum BackendKind {
        Claude,
        Codex,
    }
    impl BackendKind {
        // PIN: parse
    }
    // PIN: orchestration
    mod routing {
        use super::*;
        // PIN: layers
    }
    pub mod planner {
        // PIN: planner
    }
}
const PROJECT_PARTS: &[&str] = &["files", "visuals", "artifacts"];
mod restore {
    // PIN: install
}
struct Export {
    conn: Mutex<Connection>,
}
impl Export {
    // PIN: snapshot
}
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const URL: &str = "https://github.com/org/demo/pull/7";
fn rev() -> Revision {
    Revision {
        project: "p".into(),
        worker: "w".into(),
        repo: "org/demo".into(),
        branch: "topic".into(),
        base: "main".into(),
        sha: SHA.into(),
    }
}
fn vote(c: &Connection, id: &str, by: &str, passed: bool) -> Result<()> {
    let data = json!({"by_account":by,"by_thread":by,"by_backend":"claude","commit":SHA,"expected_sha":SHA,"passed":passed,"branch":"topic"});
    c.execute("INSERT INTO thread_items(id,thread_id,kind,status,data,created_at) VALUES(?,'w','review',?,?,1)",
        params![id,if passed {"passed"} else {"failed"},data.to_string()])?;
    Ok(())
}
fn fixture(opt_in: bool) -> Result<Connection> {
    let c = Connection::open_in_memory()?;
    c.pragma_update(None, "foreign_keys", true)?;
    schema::migrate_with_enrollment(&c)?;
    orchestration::init(&c)?;
    c.execute_batch("INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','demo','org/demo',1);
        INSERT INTO accounts(id,kind,name,created_at) VALUES('w','codex','worker',1),('a','claude','first',1),('b','claude','second',1),('c','claude','third',1);
        INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,created_by)
        SELECT id,'p',name,'task',kind,id,'read_only','idle','user' FROM accounts;
        UPDATE threads SET branch='topic',base='main',reserved_repo='org/demo',profile='edit_in_worktree' WHERE id='w';
        INSERT INTO orchestration_tasks(id,body) VALUES('w',json_object('risk','critical')),('a',json_object('review_of','w'));")?;
    if opt_in {
        auto_merge::configure(&c, "p", "org/demo", "main", true)?;
    }
    vote(&c, "first", "a", true)?;
    vote(&c, "second", "b", true)?;
    Ok(c)
}
fn proposal(c: &Connection) -> Result<Proposal> {
    let tx = c.unchecked_transaction()?;
    let p = propose(&tx, &rev())?.context("expected opt-in")?;
    tx.commit()?;
    Ok(p)
}
fn issue(c: &mut Connection) -> Result<String> {
    let confirmed = simulated_owner(proposal(c)?, true).unwrap();
    record(c, confirmed, URL, "synthetic")?;
    Ok(c.query_row("SELECT proof FROM auto_merge_draft", [], |r| r.get(0))?)
}
fn count(c: &Connection, sql: &str) -> Result<i64> {
    Ok(c.query_row(sql, [], |r| r.get(0))?)
}

#[test]
fn off_keeps_ordinary_publication_and_denial_grants_nothing() -> Result<()> {
    let c = fixture(false)?;
    assert!(propose(&c.unchecked_transaction()?, &rev())?.is_none());
    let s = Store(Mutex::new(c));
    let t = s.thread("w")?;
    let latest = s.items("w", None)?.pop().unwrap();
    s.publication_checkpoint(&t, "org/demo", &latest, None, Some((URL, "ordinary")))?;
    assert_eq!(s.thread("w")?.pr_url.as_deref(), Some(URL));
    assert_eq!(
        count(&s.conn(), "SELECT count(*) FROM auto_merge_draft")?,
        0
    );
    let c = fixture(true)?;
    assert!(simulated_owner(proposal(&c)?, false).is_none());
    assert_eq!(count(&c, "SELECT count(*) FROM auto_merge_draft")?, 0);
    Ok(())
}

#[test]
fn critical_quorum_and_rewind_barriers() -> Result<()> {
    let c = fixture(true)?;
    proposal(&c)?;
    vote(&c, "failure", "c", false)?;
    vote(&c, "replacement", "a", true)?;
    assert!(proposal(&c).is_err());
    let c = fixture(true)?;
    c.execute_batch("UPDATE thread_items SET data=json_set(data,'$.invalidated',json('true')),status='stale' WHERE id='first'")?;
    assert!(proposal(&c).is_err());
    let c = fixture(true)?;
    c.execute_batch(
        "UPDATE thread_items SET data=json_set(data,'$.commit','different') WHERE id='second'",
    )?;
    vote(&c, "back", "b", true)?;
    assert!(proposal(&c).is_err());
    Ok(())
}

#[test]
fn seal_rechecks_the_non_latest_vote_and_rolls_back_publication() -> Result<()> {
    let mut c = fixture(true)?;
    let owner = simulated_owner(proposal(&c)?, true).unwrap();
    c.execute_batch("UPDATE thread_items SET id='same-head-new-id' WHERE id='first'")?;
    proposal(&c)?; // still a quorum, different identities
    assert!(record(&mut c, owner, URL, "synthetic").is_err());
    assert_eq!(
        count(&c, "SELECT count(*) FROM threads WHERE pr_url IS NOT NULL")?,
        0
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM thread_items WHERE kind='system'")?,
        0
    );
    Ok(())
}

#[test]
fn final_claim_rejects_substitutions_revocation_and_policy_drift() -> Result<()> {
    for sql in [
        "UPDATE thread_items SET status='stale',data=json_set(data,'$.invalidated',json('true')) WHERE id='first'",
        "UPDATE thread_items SET id='same-sha' WHERE id='first'",
        "UPDATE orchestration_tasks SET body=json_object('review_of','elsewhere') WHERE id='a'",
        "UPDATE threads SET generation=generation+1 WHERE id='a'",
        "UPDATE accounts SET kind='codex' WHERE id='a'",
        "UPDATE threads SET account_id='c' WHERE id='a'",
        "UPDATE threads SET branch='topic',reserved_repo='org/demo' WHERE id='c'",
        "INSERT INTO worker_devices VALUES('w','remote','host','repo')",
        "UPDATE projects SET base_branch='other'",
        "UPDATE projects SET github_repo='org/other'",
        "UPDATE orchestration_tasks SET body='{}' WHERE id='w'",
        "INSERT INTO orchestration_policy VALUES(json_array('agent','a',''),json_object('cross_provider_review','require'))",
        "UPDATE auto_merge_draft SET proof=NULL",
        "DELETE FROM auto_merge_consent",
    ] {
        let mut c=fixture(true)?;
        let token=issue(&mut c)?;
        c.execute_batch(sql)?;
        assert!(proof::consume(&mut c,&rev(),URL,&token,&Host).is_err(),"{sql}");
    }
    Ok(())
}

#[test]
fn both_provider_modes_apply_and_votes_are_one_shot() -> Result<()> {
    for who in ["w", "a"] {
        let c = fixture(true)?;
        c.execute_batch("UPDATE threads SET backend='codex' WHERE id='a'; UPDATE accounts SET kind='codex' WHERE id='a';
          UPDATE thread_items SET data=json_set(data,'$.by_backend','codex') WHERE id='first'")?;
        proposal(&c)?;
        c.execute("INSERT INTO orchestration_policy VALUES(json_array('agent',?1,''),json_object('cross_provider_review','require'))",[who])?;
        assert!(proposal(&c).is_err());
    }
    let mut c = fixture(true)?;
    let token = issue(&mut c)?;
    schema::migrate_with_enrollment(&c)?;
    proof::consume(&mut c, &rev(), URL, &token, &Host)?;
    assert!(proof::consume(&mut c, &rev(), URL, &token, &Host).is_err());
    assert!(proposal(&c).is_err());
    Ok(())
}

#[test]
fn approved_visual_cannot_be_revoked_or_substituted() -> Result<()> {
    let mut c = fixture(true)?;
    c.execute_batch("UPDATE threads SET visual=1 WHERE id='w';
        INSERT INTO visuals(id,project_id,thread_id,kind,file,mime,by_label,by_backend,status,created_at)
        VALUES('v','p','w','final','image','image/png','worker','codex','approved',1)")?;
    assert!(proposal(&c).is_err());
    c.execute("INSERT INTO decisions(id,project_id,chat_id,question,options,answer,ts,images,signoff_for,signoff_sha)
        VALUES('d','p','p','approve?','[]','Approve',1,json_array('v'),'w',?)",[SHA])?;
    c.execute("INSERT INTO thread_items(id,thread_id,kind,status,data,created_at) VALUES('sign','w','signoff','approved',?,2)",
        [json!({"approved":true,"concept_only":false,"decision":"d","images":["v"],"branch":"topic","commit":SHA}).to_string()])?;
    let token = issue(&mut c)?;
    c.execute_batch("UPDATE visuals SET status='changes'")?;
    assert!(proof::consume(&mut c, &rev(), URL, &token, &Host).is_err());
    Ok(())
}

#[test]
fn prior_drafts_veto_recovery_without_authorizing_legacy_rows() -> Result<()> {
    for v in [22, 23] {
        let c = Connection::open_in_memory()?;
        schema::base_22(&c)?;
        auto_merge::ensure_schema(&c)?;
        c.execute_batch("INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','demo','org/demo',1);
          INSERT INTO accounts(id,kind,name,created_at) VALUES('w','codex','worker',1);
          INSERT INTO threads(id,project_id,title,task,backend,account_id,profile,status,created_by,cloud,branch,base,reserved_repo,started_at)
          SELECT value,'p','worker','task','codex','w','edit_in_worktree','queued','user',1,value,'main','org/demo',1 FROM json_each(json_array('spent','pending','control'));
          INSERT INTO auto_merge_consent VALUES('p','old');
          INSERT INTO auto_merge_draft VALUES('spent','old','url','head','review',NULL,1),('pending','old','url','head','review',NULL,0)")?;
        c.pragma_update(None, "user_version", v)?;
        schema::migrate_with_enrollment(&c)?;
        schema::migrate_with_enrollment(&c)?;
        orchestration::init(&c)?;
        assert_eq!(count(&c, "PRAGMA user_version")?, 24);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM auto_merge_draft WHERE proof IS NULL"
            )?,
            2
        );
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM threads WHERE error LIKE 'Prior draft%'"
            )?,
            2
        );
        assert_eq!(count(&c,"SELECT count(*) FROM auto_merge_draft WHERE (worker='spent' AND attempted=1) OR (worker='pending' AND attempted=0)")?,2);
        let s = Store(Mutex::new(c));
        assert!(s.claim_cloud_queue("pending")?.is_none());
        assert!(s.claim_cloud_queue("spent")?.is_none());
        assert!(s.claim_cloud_queue("control")?.is_some());
    }
    Ok(())
}

#[test]
fn staged_restore_quarantines_and_strips_authority_preserving_t234_extensions() -> Result<()> {
    let mut c = fixture(true)?;
    let token = issue(&mut c)?;
    c.execute_batch(
        "INSERT INTO send_routes VALUES('route',X'01');
        INSERT INTO worker_devices VALUES('c','device','host','repo');
        UPDATE threads SET cloud=1,status='queued',cloud_phase='pending' WHERE id='c'",
    )?;
    let dir = tempfile::tempdir_in(".")?;
    let d = dir.path();
    let pending = d.join("restore-pending");
    fs::create_dir(&pending)?;
    let input = pending.join("council.db");
    c.execute("VACUUM INTO ?", [input.to_str().unwrap()])?;
    proof::consume(&mut c, &rev(), URL, &token, &Host)?;
    auto_merge::configure(&c, "p", "", "", false)?;
    let clean = d.join("export.db");
    Export {
        conn: Mutex::new(c),
    }
    .snapshot_to(&clean)?;
    assert_eq!(
        count(
            &Connection::open(clean)?,
            "SELECT count(*) FROM threads WHERE status='queued'"
        )?,
        0
    );
    let install = || {
        restore::install(
            d,
            &pending,
            &d.join("before-sync"),
            &d.join("settings.toml"),
            true,
            (&d.join("state.json"), b"{}"),
            |file| {
                fs::write(file, "synthetic")?;
                Ok(())
            },
        )
    };
    fs::write(d.join("restore-incomplete"), "test")?;
    assert!(install().is_err());
    fs::rename(d.join("restore-incomplete"), d.join("synthetic-marker"))?;
    install()?;
    let mut db = Connection::open(d.join("council.db"))?;
    schema::migrate_with_enrollment(&db)?;
    assert_eq!(count(&db, "PRAGMA user_version")?, 24);
    for table in ["send_routes", "worker_devices"] {
        assert_eq!(count(&db, &format!("SELECT count(*) FROM {table}"))?, 1);
    }
    for table in ["auto_merge_draft", "auto_merge_consent"] {
        assert_eq!(count(&db, &format!("SELECT count(*) FROM {table}"))?, 0);
    }
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM threads WHERE id='c' AND status='failed' AND cloud_phase=''"
        )?,
        1
    );
    auto_merge::configure(&db, "p", "org/demo", "main", true)?;
    assert!(proof::consume(&mut db, &rev(), URL, &token, &Host).is_err());
    Ok(())
}

#[test]
fn invalidated_replacement_cannot_resurrect_earlier_pass() -> Result<()> {
    for (status, invalidated) in [("stale", true), ("passed", true), ("stale", false)] {
        let c = fixture(true)?;
        vote(&c, "replace-b", "b", true)?;
        c.execute("UPDATE thread_items SET status=?,data=json_set(data,'$.invalidated',json(?)) WHERE id='replace-b'",
            params![status,invalidated.to_string()])?;
        vote(&c, "repeat-a", "a", true)?;
        assert!(proposal(&c).is_err());
        vote(&c, "fresh-b", "b", true)?;
        proposal(&c)?;
    }
    Ok(())
}

#[test]
fn disable_and_reenable_does_not_refresh_confirmation() -> Result<()> {
    let mut c = fixture(true)?;
    let confirm = simulated_owner(proposal(&c)?, true).unwrap();
    auto_merge::configure(&c, "p", "", "", false)?;
    auto_merge::configure(&c, "p", "org/demo", "main", true)?;
    assert!(record(&mut c, confirm, URL, "synthetic").is_err());
    assert_eq!(count(&c, "SELECT count(*) FROM auto_merge_draft")?, 0);
    Ok(())
}

#[test]
fn bare_t234_migration_and_image_preview_survive_extension() -> Result<()> {
    let c = Connection::open_in_memory()?;
    schema::migrate(&c)?;
    assert!(!c.table_exists(None, "auto_merge_draft")?);
    c.execute_batch("INSERT INTO chats(id,kind,created_at) VALUES('chat','ask',1);
        INSERT INTO messages(id,chat_id,speaker,text,created_at,images,prompt_id) VALUES('m','chat','user','test',1,'[1]','prompt');")?;
    schema::migrate_with_enrollment(&c)?;
    schema::migrate_with_enrollment(&c)?;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM messages WHERE images='[1]' AND prompt_id='prompt'"
        )?,
        1
    );
    assert_eq!(count(&c, "PRAGMA user_version")?, 24);
    Ok(())
}

#[test]
fn simulated_preflight_is_read_only_until_ready_and_protected() -> Result<()> {
    use serde_json::Value;
    // PIN: response
    let mut c = fixture(true)?;
    let token = issue(&mut c)?;
    let mut data = fixture_response();
    let check = |data: &Value| preflight(&rev(), URL, data);
    let pr = &mut data["data"]["repository"]["pullRequest"];
    pr["headRefName"] = json!("topic");
    pr["isDraft"] = json!(true);
    assert_eq!(check(&data)?, Gate::Hold(Status::Pending));
    data["data"]["repository"]["pullRequest"]["isDraft"] = json!(false);
    for (path, value) in [
        ("/mergeStateStatus", json!("CLEAN")),
        ("/headRefOid", json!("new")),
        ("/headRef/target/oid", json!("new")),
        ("/baseRefName", json!("other")),
        ("/headRefName", json!("other")),
        (
            "/baseRef/branchProtectionRule/bypassForcePushAllowances/totalCount",
            json!(1),
        ),
        (
            "/baseRef/branchProtectionRule/dismissesStaleReviews",
            json!(false),
        ),
        (
            "/baseRef/branchProtectionRule/requiresStrictStatusChecks",
            json!(false),
        ),
    ] {
        let mut changed = data.clone();
        *changed["data"]["repository"]["pullRequest"]
            .pointer_mut(path)
            .unwrap() = value;
        assert!(check(&changed).is_err(), "{path}");
    }
    assert_eq!(count(&c, "SELECT attempted FROM auto_merge_draft")?, 0);
    assert_eq!(check(&data)?, Gate::Eligible);
    proof::consume(&mut c, &rev(), URL, &token, &Host)?;
    Ok(())
}
