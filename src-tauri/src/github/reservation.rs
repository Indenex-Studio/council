//! A repository rename is evidence for one existing worker session only.
//! Never infer an old identity from a redirected HTTP response or a Git URL.

use super::{check_repo, enabled, gh};
use crate::state::AppState;
use crate::store::{Store, Thread};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;

// Ask GitHub itself to resolve the *reserved* coordinates. The destination
// lookup must be direct. A missing original, even with a valid current ID,
// leaves a legacy reservation unverified.
const QUERY: &str = r#"query($old: String!, $new: String!, $name: String!) {
  original: repository(owner: $old, name: $name, followRenames: true) { id databaseId nameWithOwner isFork }
  current: repository(owner: $new, name: $name, followRenames: false) { id databaseId nameWithOwner isFork }
}"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    id: String,
    /// REST calls this number `id`, so publication can compare the two lookups.
    database_id: u64,
    name_with_owner: String,
    is_fork: bool,
}

#[derive(Deserialize)]
struct Identities {
    original: Repository,
    current: Repository,
}

#[derive(Deserialize)]
struct Response {
    data: Identities,
    #[serde(default)]
    errors: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VerifiedRename {
    original: String,
    current: String,
    repository: u64,
    worker: String,
    account: String,
    session: String,
}

impl VerifiedRename {
    pub(crate) fn original_for(&self, t: &Thread, current: &str) -> Option<&str> {
        (self.worker == t.id && t.account_id.as_ref() == Some(&self.account)
            && t.session_id.as_ref() == Some(&self.session)
            && self.current.eq_ignore_ascii_case(current))
            .then_some(self.original.as_str())
    }

    pub(crate) fn repository(&self) -> u64 {
        self.repository
    }
}

fn coordinates(repo: &str) -> Result<(&str, &str)> {
    check_repo(repo)?;
    let (owner, name) = repo.split_once('/').context("Invalid repository")?;
    ensure!(owner.len() <= 39 && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-') && !owner.ends_with('-')
        && name.len() <= 100 && !matches!(name, "." | ".."), "Invalid repository");
    Ok((owner, name))
}

fn lookup(original: &str, current: &str) -> Result<Vec<String>> {
    let (old, name) = coordinates(original)?;
    let (new, destination) = coordinates(current)?;
    ensure!(!old.eq_ignore_ascii_case(new) && name.eq_ignore_ascii_case(destination),
        "Worker reservation no longer matches this destination");
    Ok(super::a(&["api", "graphql", "--hostname", "github.com", "-f", &format!("query={QUERY}"),
        "-f", &format!("old={old}"), "-f", &format!("new={new}"), "-f", &format!("name={name}")]))
}

fn verified(t: &Thread, original: String, current: String, response: &str) -> Result<VerifiedRename> {
    let Response { data, errors } = serde_json::from_str(response)?;
    let (old, new) = (data.original, data.current);
    ensure!(errors.is_empty() && !old.is_fork && !new.is_fork
        && !old.id.trim().is_empty() && old.id == new.id
        && old.database_id > 0 && old.database_id == new.database_id
        && old.name_with_owner.eq_ignore_ascii_case(&current)
        && new.name_with_owner.eq_ignore_ascii_case(&current),
        "Cannot verify the original and current GitHub repository");
    Ok(VerifiedRename {
        original, current, repository: new.database_id, worker: t.id.clone(),
        account: t.account_id.clone().context("Missing worker account")?,
        session: t.session_id.clone().context("Missing worker session")?,
    })
}

/// Run outside the worker registry and database locks. Callers recheck the
/// reservation against SQLite at handoff, including after any awaits.
pub(crate) async fn verify(st: &AppState, t: &mut Thread) -> Result<()> {
    verify_with(&st.store, t, |args| async move {
        enabled(st)?;
        gh(st, &args).await.map_err(|_| anyhow::anyhow!("Cannot verify the original GitHub repository"))
    }).await
}

/// Repeat the lookup after a wait, such as the user's confirmation. `t` keeps its
/// snapshot, so a changed worker, project setting or repository ID fails here.
pub(crate) async fn reverify(st: &AppState, t: &Thread) -> Result<()> {
    let mut now = t.clone();
    verify(st, &mut now).await?;
    ensure!(now.owner_rename == t.owner_rename,
        "The worker's repository transfer changed after approval. Confirm the destination again.");
    Ok(())
}

async fn verify_with<F: std::future::Future<Output = Result<String>>>(
    store: &Store, t: &mut Thread, read: impl FnOnce(Vec<String>) -> F,
) -> Result<()> {
    t.owner_rename = None;
    let Some((original, current)) = store.worker_owner_change(t)? else { return Ok(()) };
    let response = read(lookup(&original, &current)?).await?;
    t.owner_rename = Some(verified(t, original, current, &response)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ProjectInput;
    use serde_json::{json, Value};

    const OLD: &str = "Indenex/council";
    const NEW: &str = "Indenex-Studio/council";
    const BRANCH: &str = "codex/t252";

    fn fixture(cloud: bool) -> (Store, Thread) {
        let store = Store::in_memory().unwrap();
        let mut input = ProjectInput {
            name: "Fixture".into(), short: "fx".into(), github_repo: Some(OLD.into()),
            repo_path: (!cloud).then(|| "/fixture".into()), ..Default::default()
        };
        let p = store.create_project(&input).unwrap();
        let t = store.insert_thread(&p.id, "Task", "task", "codex", "account", None,
            "edit_in_worktree", "user", "worker", cloud).unwrap();
        store.reserve_branch(&t.id, &p, BRANCH, "main").unwrap();
        store.conn().execute("UPDATE threads SET status='idle', generation=2, session_id='saved',
            started_at=1, cloud_phase=CASE WHEN cloud=1 THEN 'sent' ELSE '' END WHERE id=?1", [&t.id]).unwrap();
        let t = store.thread(&t.id).unwrap();
        store.check_worker_target(&t, None).unwrap();
        if cloud { store.require_cloud_session(&t).unwrap(); }
        input.github_repo = Some(NEW.into());
        store.update_project(&p.id, &input).unwrap();
        assert_eq!(store.check_worker_target(&t, None).unwrap_err().to_string(),
            "Worker reservation no longer matches this destination");
        (store, t)
    }

    fn response() -> Value {
        let repo = json!({"id":"R_fixture", "databaseId":123, "nameWithOwner":NEW, "isFork":false});
        json!({"data":{"original":repo, "current":repo}})
    }

    async fn verify_fixture(store: &Store, t: &mut Thread, reply: Value) -> Result<()> {
        verify_with(store, t, |args| async move {
            assert!(args.starts_with(&crate::github::a(&["api", "graphql", "--hostname", "github.com"])));
            assert!(args.contains(&"old=Indenex".to_string()));
            assert!(args.contains(&"new=Indenex-Studio".to_string()));
            assert!(args.contains(&"name=council".to_string()));
            Ok(reply.to_string())
        }).await
    }

    #[tokio::test]
    async fn owner_rename_continues_only_the_original_session_without_rebinding() {
        for cloud in [false, true] {
            let (store, mut t) = fixture(cloud);
            let before = store.change_count();
            verify_fixture(&store, &mut t, response()).await.unwrap();
            store.check_worker_target(&t, None).unwrap();
            if cloud {
                store.require_cloud_session(&t).unwrap();
                assert!(store.check_cloud_turn(&t, true).is_err());
            }
            assert!(store.check_worker_target(&t, Some(NEW)).is_err());
            assert!(serde_json::to_value(&t).unwrap().get("owner_rename").is_none());
            let saved = store.thread(&t.id).unwrap();
            assert!(store.check_worker_target(&saved, None).is_err());
            assert_eq!(store.worker_owner_change(&saved).unwrap(), Some((OLD.into(), NEW.into())));
            assert_eq!(store.change_count(), before);
        }
    }

    #[tokio::test]
    async fn owner_rename_requires_both_identities_and_a_direct_non_fork_destination() {
        let (store, mut t) = fixture(true);
        let before = store.change_count();
        for (field, bad) in [
            ("/data/original", Value::Null), ("/data/current", Value::Null),
            ("/data/original/id", json!("")), ("/data/current/id", json!("R_different")),
            ("/data/original/databaseId", Value::Null), ("/data/current/databaseId", json!(124)),
            ("/data/original/isFork", json!(true)), ("/data/current/isFork", json!(true)),
            ("/data/original/nameWithOwner", json!("reused/council")),
            ("/data/current/nameWithOwner", json!("third/council")),
        ] {
            let mut reply = response();
            *reply.pointer_mut(field).unwrap() = bad;
            assert!(verify_fixture(&store, &mut t, reply).await.is_err(), "{field}");
            assert!(store.require_cloud_session(&t).is_err());
        }
        let mut partial = response();
        partial["errors"] = json!([{"message":"unavailable"}]);
        assert!(verify_fixture(&store, &mut t, partial).await.is_err());
        verify_fixture(&store, &mut t, response()).await.unwrap();
        assert!(verify_with(&store, &mut t, |_| async { anyhow::bail!("offline") }).await.is_err());
        assert!(store.require_cloud_session(&t).is_err());
        assert!(lookup(OLD, "Indenex-Studio/another").is_err());
        assert_eq!(store.change_count(), before);
    }

    #[tokio::test]
    async fn owner_rename_never_authorizes_a_replacement_account_during_lookup() {
        let (store, mut t) = fixture(true);
        let id = t.id.clone();
        verify_with(&store, &mut t, |_| async {
            store.conn().execute("UPDATE threads SET account_id='other' WHERE id=?1", [&id])?;
            Ok(response().to_string())
        }).await.unwrap();
        assert!(store.require_cloud_session(&t).is_err());
        t.account_id = Some("other".into());
        assert!(store.require_cloud_session(&t).is_err());
    }

    #[tokio::test]
    async fn owner_rename_rechecks_worker_and_both_branch_claims_after_lookup() {
        let (store, mut t) = fixture(true);
        verify_fixture(&store, &mut t, response()).await.unwrap();
        for change in ["branch", "base", "account", "session", "generation", "environment"] {
            let mut stale = t.clone();
            match change {
                "branch" => stale.branch = Some("another".into()),
                "base" => stale.base = Some("develop".into()),
                "account" => stale.account_id = Some("other".into()),
                "session" => stale.session_id = Some("other".into()),
                "generation" => stale.generation += 1,
                _ => stale.cloud_env = Some("other".into()),
            }
            assert!(store.require_cloud_session(&stale).is_err(), "{change}");
        }
        for name in [NEW, OLD] {
            let (store, mut t) = fixture(true);
            verify_fixture(&store, &mut t, response()).await.unwrap();
            let other = store.create_thread(&t.project_id, "Other", "task", "codex", "b", None,
                "edit_in_worktree", "user").unwrap();
            store.conn().execute("UPDATE threads SET branch=?1, reserved_repo=?2 WHERE id=?3",
                rusqlite::params![BRANCH, name, other.id]).unwrap();
            assert!(store.require_cloud_session(&t).is_err());
        }
        assert!(store.conn().execute("UPDATE threads SET reserved_repo=?1 WHERE id=?2",
            rusqlite::params![NEW, t.id]).is_err());
    }
}
