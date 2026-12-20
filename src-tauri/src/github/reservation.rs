//! A repository rename is evidence for one existing worker session only.
//! Never infer an old identity from a redirected HTTP response or a Git URL.

use super::{check_repo, enabled, gh};
use crate::{state::AppState, store::Thread};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;

// Ask GitHub itself to resolve the *reserved* coordinates. The destination
// lookup must be direct. A missing original, even with a valid current ID,
// leaves a legacy reservation unverified.
const QUERY: &str = r#"query($old: String!, $new: String!, $name: String!) {
  original: repository(owner: $old, name: $name, followRenames: true) { id nameWithOwner isFork }
  current: repository(owner: $new, name: $name, followRenames: false) { id nameWithOwner isFork }
}"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    id: String,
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
        && old.name_with_owner.eq_ignore_ascii_case(&current)
        && new.name_with_owner.eq_ignore_ascii_case(&current),
        "Cannot verify the original and current GitHub repository");
    Ok(VerifiedRename {
        original, current, worker: t.id.clone(),
        account: t.account_id.clone().context("Missing worker account")?,
        session: t.session_id.clone().context("Missing worker session")?,
    })
}

/// Run outside the worker registry and database locks. Callers recheck the
/// reservation against SQLite at handoff, including after any awaits.
pub(crate) async fn verify(st: &AppState, t: &mut Thread) -> Result<()> {
    let Some((original, current)) = st.store.worker_owner_change(t)? else { return Ok(()) };
    let args = lookup(&original, &current)?;
    enabled(st)?;
    let response = gh(st, &args).await.map_err(|_| anyhow::anyhow!("Cannot verify the original GitHub repository"))?;
    t.owner_rename = Some(verified(t, original, current, &response)?);
    Ok(())
}
