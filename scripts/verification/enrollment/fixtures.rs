// run.py inserts the source slices at the PIN markers, in memory only.
use anyhow::Result;
use serde_json::json;
use store::{Item, Store};
use tickets::Draft;

mod backends {
    pub mod codex {
        // The store references history parsing. These local fixtures must never reach it.
        pub fn rejected_busy(_: &str) -> bool {
            unreachable!()
        }
        pub fn stream_error(_: &str) -> bool {
            unreachable!()
        }
    }
}

mod store {
    use anyhow::Result;
    use rusqlite::Connection;
    use std::sync::{Mutex, MutexGuard};
    pub mod schema {
        // PIN: schema
        pub fn base_22(db: &Connection) -> Result<()> {
            for sql in &MIGRATIONS[..22] {
                db.execute_batch(sql)?;
            }
            Ok(())
        }
    }
    mod projects {
        // PIN: projects
    }
    mod signoff {
        // PIN: signoff
    }
    pub use projects::{Decision, Item, Thread};
    pub struct Store(pub Mutex<Connection>);
    pub struct Account {
        pub kind: String,
    }
    fn now_ms() -> i64 {
        100
    }
    impl Store {
        pub fn conn(&self) -> MutexGuard<'_, Connection> {
            self.0.lock().unwrap()
        }
        pub fn account(&self, id: &str) -> Result<Account> {
            Ok(self
                .conn()
                .query_row("SELECT kind FROM accounts WHERE id=?", [id], |r| {
                    Ok(Account { kind: r.get(0)? })
                })?)
        }
    }
}

mod tickets {
    // PIN: tickets
}

mod votes {
    use super::store::{Store, Thread};
    use anyhow::{ensure, Context, Result};
    use rusqlite::OptionalExtension;
    use serde_json::Value;
    // Exercise the strict policy without running the planner or loading user policy.
    fn review_mode(_: &Store, _: &Thread) -> Result<String> {
        Ok("require".into())
    }
    // PIN: votes
}

const REPO: &str = "org/demo";
const URL: &str = "https://github.com/org/demo/pull/7";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BRANCH: &str = "codex/topic";

mod remote {
    use super::*;
    use anyhow::ensure;
    use serde_json::Value;
    // PIN: target
    pub fn check(branch: &str, oid: &str, advertised: &str) -> Result<()> {
        let target = Target {
            repo: REPO,
            url: URL,
            branch: BRANCH,
            base: "main",
            sha: SHA,
        };
        target.verify(&json!({
            "url": URL, "state": "OPEN", "isCrossRepository": false,
            "headRepository": {"nameWithOwner": REPO}, "baseRepository": {"nameWithOwner": REPO},
            "headRefName": branch, "baseRefName": "main", "headRefOid": advertised,
            "headRef": {"target": {"oid": oid}}
        }))
    }
}

fn worker() -> Result<Store> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    store::schema::migrate(&db)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        24
    );
    assert!(!db.table_exists(None, "auto_merge_draft")?);
    tickets::ensure_schema(&db)?;
    db.execute_batch(
        "
        CREATE TABLE orchestration_tasks(id TEXT PRIMARY KEY, body TEXT);
        INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','fixture','org/demo',1);
        INSERT INTO accounts(id,kind,name,created_at) VALUES('author','codex','author',1);
        INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,
            account_id,branch,base,reserved_repo)
        VALUES('w','p','Worker','test','codex','edit_in_worktree','idle','user',
            'author','codex/topic','main','org/demo');",
    )?;
    for id in ["one", "two", "three"] {
        db.execute(
            "INSERT INTO accounts(id,kind,name,created_at) VALUES(?1,'claude',?1,1)",
            [id],
        )?;
        db.execute("INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,account_id)
            VALUES(?1,'p','Review','test','claude','read_only','idle','user',?1)",[id])?;
    }
    Ok(Store(std::sync::Mutex::new(db)))
}

fn vote(s: &Store, reviewer: &str) -> Result<Item> {
    s.add_item(
        "w",
        "review",
        "Reviewer",
        "ok",
        Some(&json!({
            "by_thread":reviewer,"by_account":reviewer,"by_backend":"claude",
            "commit":SHA,"expected_sha":SHA,"branch":BRANCH,"passed":true
        })),
        Some("passed"),
        None,
    )
}

fn critical(s: &Store) -> Result<()> {
    votes::critical_verdicts(s, &s.thread("w")?, SHA)
}

fn checkpoint(s: &Store, latest: &Item, publish: bool) -> Result<()> {
    s.publication_checkpoint(
        &s.thread("w")?,
        REPO,
        latest,
        None,
        publish.then_some((URL, "synthetic draft")),
    )?;
    Ok(())
}

fn draft<'a>(epoch: &'a str, latest: &'a Item) -> Draft<'a> {
    Draft {
        epoch,
        url: URL,
        sha: SHA,
        review: &latest.id,
        signoff: None,
    }
}

fn confirmed(s: &Store) -> Result<(Item, Item, String)> {
    tickets::configure(&s.conn(), "p", REPO, "main", true)?;
    let epoch = tickets::consent(&s.conn(), "p")?.unwrap();
    let earlier = vote(s, "one")?;
    let latest = vote(s, "two")?;
    critical(s)?;
    checkpoint(s, &latest, true)?;
    let ticket = draft(&epoch, &latest);
    ticket.record(&s.conn(), "w", true)?;
    assert!(ticket.matches_pending(&s.conn(), "w")?);
    Ok((earlier, latest, epoch))
}

fn stale(s: &Store, item: Item) -> Result<()> {
    let mut data = item.data.unwrap();
    data["invalidated"] = json!(true);
    s.update_item(&item.id, None, Some(&data), Some("stale"))?;
    Ok(())
}

#[test]
fn stale_second_critical_vote_is_invisible_to_latest_only_checks() -> Result<()> {
    let s = worker()?;
    let (earlier, latest, epoch) = confirmed(&s)?;
    stale(&s, earlier)?;
    // Characterize the gap in the two separate pins. Neither local match proves quorum.
    checkpoint(&s, &latest, false)?;
    assert!(draft(&epoch, &latest).matches_pending(&s.conn(), "w")?);
    assert!(critical(&s)
        .unwrap_err()
        .to_string()
        .contains("two independent"));
    Ok(())
}

#[test]
fn same_sha_replacement_requires_new_confirmation() -> Result<()> {
    let s = worker()?;
    let (_, latest, epoch) = confirmed(&s)?;
    let replacement = vote(&s, "two")?;
    assert_ne!(latest.id, replacement.id);
    critical(&s)?;
    assert!(checkpoint(&s, &latest, false).is_err());
    checkpoint(&s, &replacement, false)?;
    assert!(!draft(&epoch, &replacement).matches_pending(&s.conn(), "w")?);
    Ok(())
}

#[test]
fn same_sha_fallback_quorum_does_not_prove_the_confirmed_pair() -> Result<()> {
    let s = worker()?;
    vote(&s, "three")?;
    let (earlier, latest, epoch) = confirmed(&s)?;
    stale(&s, earlier)?;
    // A different eligible reviewer can still satisfy the count. The original
    // latest two votes are no longer valid, and neither pin stores that pair.
    critical(&s)?;
    checkpoint(&s, &latest, false)?;
    assert!(draft(&epoch, &latest).matches_pending(&s.conn(), "w")?);
    Ok(())
}

#[test]
fn moved_branch_or_remote_tip_is_rejected() -> Result<()> {
    remote::check(BRANCH, SHA, SHA)?;
    let moved = "b".repeat(40);
    assert!(remote::check("codex/elsewhere", SHA, SHA).is_err());
    assert!(remote::check(BRANCH, &moved, SHA).is_err());
    assert!(remote::check(BRANCH, &moved, &moved).is_err());
    Ok(())
}

#[test]
fn disabled_opt_in_preserves_ordinary_publication_and_revocation() -> Result<()> {
    let s = worker()?;
    vote(&s, "one")?;
    let latest = vote(&s, "two")?;
    critical(&s)?;
    assert!(tickets::consent(&s.conn(), "p")?.is_none());
    checkpoint(&s, &latest, true)?;
    assert_eq!(s.thread("w")?.pr_url.as_deref(), Some(URL));
    assert!(tickets::candidate(&s.conn(), "w", URL)?.is_none());
    let s = worker()?;
    let (_, latest, epoch) = confirmed(&s)?;
    tickets::configure(&s.conn(), "p", REPO, "main", false)?;
    tickets::configure(&s.conn(), "p", REPO, "main", true)?;
    draft(&epoch, &latest).record(&s.conn(), "w", true)?;
    assert!(tickets::pending(&s.conn())?.is_empty());
    Ok(())
}

#[test]
fn restored_pending_backup_cannot_replay_consent() -> Result<()> {
    let s = worker()?;
    let (_, latest, epoch) = confirmed(&s)?;
    // Deliberately copy the unsanitized legacy shape before cancellation.
    let path = std::env::current_dir()?.join("synthetic.db");
    s.conn()
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])?;
    tickets::configure(&s.conn(), "p", REPO, "main", false)?;
    {
        let copy = rusqlite::Connection::open(&path)?;
        assert!(draft(&epoch, &latest).matches_pending(&copy, "w")?);
    }
    tickets::sanitize_snapshot(&path)?;
    let restored = rusqlite::Connection::open(&path)?;
    assert!(tickets::consent(&restored, "p")?.is_none());
    assert!(tickets::pending(&restored)?.is_empty());
    assert_eq!(
        restored.query_row("SELECT pr_url FROM threads WHERE id='w'", [], |r| r
            .get::<_, String>(0))?,
        URL
    );
    tickets::configure(&restored, "p", REPO, "main", true)?;
    draft(&epoch, &latest).record(&restored, "w", true)?;
    assert!(!draft(&epoch, &latest).matches_pending(&restored, "w")?);
    Ok(())
}

#[test]
fn legacy_v23_draft_survives_recovery_as_evidence_not_new_authority() -> Result<()> {
    let db = rusqlite::Connection::open_in_memory()?;
    store::schema::base_22(&db)?;
    tickets::ensure_schema(&db)?;
    db.execute_batch(
        "
        PRAGMA user_version=23;
        INSERT INTO projects(id,name,github_repo,created_at) VALUES('p','fixture','org/demo',1);
        INSERT INTO threads(id,project_id,title,task,backend,profile,status,created_by,
            account_id,branch,base,reserved_repo,cloud,started_at)
        VALUES('w','p','Worker','test','codex','edit_in_worktree','queued','user',
            'author','codex/topic','main','org/demo',1,1);
        INSERT INTO auto_merge_consent VALUES('p','old');
        INSERT INTO auto_merge_draft VALUES('w','old','url','sha','review',NULL,0);",
    )?;
    store::schema::migrate(&db)?;
    tickets::ensure_schema(&db)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        24
    );
    assert!(db.query_row(
        "SELECT status='failed' AND cloud_phase='' FROM threads WHERE id='w'",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    // Characterize the legacy gap. Integration must expire unbound tickets
    // after recovery has seen them and before the background loop runs.
    assert_eq!(tickets::pending(&db)?, ["w"]);
    Ok(())
}
