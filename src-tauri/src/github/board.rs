//! A GitHub Projects (v2) board, read with `gh api graphql` and cached in SQLite so it opens instantly
//! and offline. Changes go through `gh project item-edit` / `item-add`.

use super::{enabled, gh};
use crate::state::AppState;
use crate::store::BoardKey;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const QUERY: &str = r#"query($owner: String!, $number: Int!, $cursor: String) {
  repositoryOwner(login: $owner) {
    ... on Organization { projectV2(number: $number) { ...P } }
    ... on User { projectV2(number: $number) { ...P } }
  }
}
fragment P on ProjectV2 {
  id title url
  field(name: "Status") { ... on ProjectV2SingleSelectField { id options { id name } } }
  items(first: 100, after: $cursor) {
    pageInfo { hasNextPage endCursor }
    nodes {
      id type updatedAt
      status: fieldValueByName(name: "Status") { ... on ProjectV2ItemFieldSingleSelectValue { name optionId } }
      content {
        __typename
        ... on Issue { number title state url repository { nameWithOwner } assignees(first: 10) { nodes { login } } labels(first: 20) { nodes { name } } }
        ... on PullRequest { number title state url repository { nameWithOwner } assignees(first: 10) { nodes { login } } labels(first: 20) { nodes { name } } }
        ... on DraftIssue { title }
      }
    }
  }
}"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Column {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Card {
    pub id: String,
    /// issue | pull_request | draft
    pub kind: String,
    pub number: Option<i64>,
    pub title: String,
    pub state: String,
    pub url: Option<String>,
    pub repo: Option<String>,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub status: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Board {
    pub owner: String,
    pub number: u32,
    pub title: String,
    pub url: String,
    pub project_id: String,
    pub status_field_id: Option<String>,
    pub columns: Vec<Column>,
    pub cards: Vec<Card>,
    #[serde(default)]
    pub fetched_at: i64,
}

impl Board {
    pub fn issue_card(&self, repo: &str, number: i64) -> Result<&Card> {
        super::check_repo(repo)?;
        if number <= 0 { bail!("Expected a positive issue number"); }
        let mut matches = self.cards.iter().filter(|c| c.kind == "issue"
            && c.number == Some(number) && c.repo.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(repo)));
        let card = matches.next().with_context(|| format!("Issue {repo}#{number} isn't on the board"))?;
        if matches.next().is_some() || !card.id.starts_with("PVTI_") {
            bail!("No unique board item for {repo}#{number}");
        }
        Ok(card)
    }
}

pub fn parse_ref(board: &str) -> Result<(String, u32)> {
    let (o, n) = board.split_once('/').context("Board must look like owner/number")?;
    Ok((o.to_string(), n.parse().context("Board number must be a number")?))
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v["nodes"].as_array().into_iter().flatten().filter_map(|x| x[key].as_str().map(String::from)).collect()
}

/// One page of the GraphQL answer → (board header, cards, next cursor).
pub fn parse_page(owner: &str, number: u32, v: &Value) -> Result<(Board, Option<String>)> {
    if let Some(e) = v["errors"].as_array().and_then(|e| e.first()) {
        bail!("GitHub: {}", e["message"].as_str().unwrap_or("error"));
    }
    let p = &v["data"]["repositoryOwner"]["projectV2"];
    if p.is_null() {
        bail!("No board {owner}/{number}, or your gh login can't see it (it needs the `project` scope: run `gh auth refresh -s project`)");
    }
    let cards = p["items"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let c = &n["content"];
            let kind = match c["__typename"].as_str() {
                Some("Issue") => "issue",
                Some("PullRequest") => "pull_request",
                _ => "draft",
            };
            Card {
                id: n["id"].as_str().unwrap_or("").into(),
                kind: kind.into(),
                number: c["number"].as_i64(),
                title: c["title"].as_str().unwrap_or("(untitled)").into(),
                state: c["state"].as_str().unwrap_or("").into(),
                url: c["url"].as_str().map(String::from),
                repo: c["repository"]["nameWithOwner"].as_str().map(String::from),
                assignees: names(&c["assignees"], "login"),
                labels: names(&c["labels"], "name"),
                status: n["status"]["name"].as_str().map(String::from),
                updated_at: n["updatedAt"].as_str().unwrap_or("").into(),
            }
        })
        .collect();
    let next = if p["items"]["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) { p["items"]["pageInfo"]["endCursor"].as_str().map(String::from) } else { None };
    Ok((
        Board {
            owner: owner.into(),
            number,
            title: p["title"].as_str().unwrap_or("").into(),
            url: p["url"].as_str().unwrap_or("").into(),
            project_id: p["id"].as_str().unwrap_or("").into(),
            status_field_id: p["field"]["id"].as_str().map(String::from),
            columns: p["field"]["options"].as_array().into_iter().flatten().map(|o| Column { id: o["id"].as_str().unwrap_or("").into(), name: o["name"].as_str().unwrap_or("").into() }).collect(),
            cards,
            fetched_at: 0,
        },
        next,
    ))
}

pub fn key(st: &AppState, project: &str) -> Result<BoardKey> {
    let p = st.store.project(project)?;
    Ok(BoardKey { project: p.id, board: p.board.context("No project board")?, revision: p.updated_at })
}

/// Fetch the whole board (all pages, up to 2,000 items) and cache it.
pub async fn fetch(st: &AppState, key: &BoardKey) -> Result<Board> {
    enabled(st)?;
    let (owner, number) = parse_ref(&key.board)?;
    let mut cursor: Option<String> = None;
    let mut board: Option<Board> = None;
    for _ in 0..20 {
        key.current(&st.store.conn())?;
        let mut args: Vec<String> = vec!["api".into(), "graphql".into(), "-f".into(), format!("query={QUERY}"), "-f".into(), format!("owner={owner}"), "-F".into(), format!("number={number}")];
        if let Some(c) = &cursor {
            args.extend(["-f".into(), format!("cursor={c}")]);
        }
        let v: Value = serde_json::from_str(&gh(st, &args).await?)?;
        let (page, next) = parse_page(&owner, number, &v)?;
        match &mut board {
            None => board = Some(page),
            Some(b) if b.project_id == page.project_id => b.cards.extend(page.cards),
            Some(_) => bail!("Board identity changed during pagination"),
        }
        cursor = next;
        if cursor.is_none() {
            break;
        }
    }
    let mut b = board.context("empty board")?;
    b.fetched_at = crate::store::now_ms();
    let data = serde_json::to_string(&b)?;
    key.finish(&st.store.conn(), &data, b.fetched_at)?;
    Ok(b)
}

pub fn cached(st: &AppState, key: &BoardKey) -> Result<Option<Board>> {
    let (owner, number) = parse_ref(&key.board)?;
    let data = key.read(&st.store.conn())?;
    Ok(data.and_then(|d| serde_json::from_str::<Board>(&d).ok())
        .filter(|b| b.owner == owner && b.number == number))
}

/// The caller captures this project before any confirmation or GitHub call.
/// Never pick up a newly configured board after an issue has been created.
pub async fn create_project_issue(
    st: &AppState, project: &crate::store::Project, title: &str, body: &str, status: Option<&str>,
    authorize: impl Fn() -> Result<()>,
) -> Result<String> {
    let repo = project.github_repo.as_deref().context("Set the project's GitHub repo first (Project → Settings)")?;
    let board = project.board.as_ref().map(|board| BoardKey {
        project: project.id.clone(), board: board.clone(), revision: project.updated_at,
    });
    let check = || -> Result<()> {
        authorize()?;
        let now = st.store.project(&project.id)?;
        if now.updated_at != project.updated_at || now.board != project.board || now.github_repo != project.github_repo {
            bail!("Project repository or board settings changed. Reload the project.");
        }
        Ok(())
    };
    check()?;
    let url = super::create_issue(st, repo, title, body).await?;
    if let Some(key) = board {
        let place = async {
            check()?;
            let b = match cached(st, &key)? {
                Some(b) if crate::store::now_ms() - b.fetched_at < 120_000 => b,
                _ => fetch(st, &key).await?,
            };
            check()?;
            let item = add(st, &b, &url).await?;
            if let Some(column) = status.filter(|s| !s.is_empty()) {
                check()?;
                set_status(st, &b, &item, column).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        place.await.with_context(|| format!("Created {url}. Board update incomplete. Check the issue before retrying."))?;
    }
    Ok(url)
}

/// Move a card to a Status column.
pub async fn set_status(st: &AppState, board: &Board, item_id: &str, column: &str) -> Result<()> {
    enabled(st)?;
    let field = board.status_field_id.as_deref().context("This board has no Status field")?;
    let col = board.columns.iter().find(|c| c.name.eq_ignore_ascii_case(column) || c.id == column).with_context(|| format!("No column {column:?} (columns: {})", board.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))?;
    if !item_id.starts_with("PVTI_") {
        bail!("Not a board item id");
    }
    gh(st, &["project".into(), "item-edit".into(), "--id".into(), item_id.into(), "--project-id".into(), board.project_id.clone(), "--field-id".into(), field.into(), "--single-select-option-id".into(), col.id.clone()]).await?;
    Ok(())
}

/// Put an issue or PR on the board; returns the new item id.
pub async fn add(st: &AppState, board: &Board, url: &str) -> Result<String> {
    enabled(st)?;
    if !url.starts_with("https://github.com/") {
        bail!("Not a GitHub link");
    }
    let out = gh(st, &["project".into(), "item-add".into(), board.number.to_string(), "--owner".into(), board.owner.clone(), "--url".into(), url.into(), "--format".into(), "json".into()]).await?;
    let v: Value = serde_json::from_str(&out)?;
    Ok(v["id"].as_str().unwrap_or("").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"{"data":{"repositoryOwner":{"projectV2":{"id":"PVT_1","title":"Team board","url":"https://github.com/orgs/X/projects/1",
      "field":{"id":"F1","options":[{"id":"o1","name":"Todo"},{"id":"o2","name":"In Progress"},{"id":"o3","name":"Done"}]},
      "items":{"pageInfo":{"hasNextPage":true,"endCursor":"c1"},"nodes":[
        {"id":"PVTI_a","type":"ISSUE","updatedAt":"2026-12-17T00:00:00Z","status":{"name":"Todo","optionId":"o1"},
         "content":{"__typename":"Issue","number":5671,"title":"Weapon grip","state":"OPEN","url":"https://github.com/X/H/issues/5671","repository":{"nameWithOwner":"X/H"},"assignees":{"nodes":[{"login":"Indenex"}]},"labels":{"nodes":[{"name":"art"}]}}},
        {"id":"PVTI_b","type":"DRAFT_ISSUE","updatedAt":"","status":null,"content":{"__typename":"DraftIssue","title":"Idea"}}]}}}}}"#;

    #[test]
    fn parses_a_page() {
        let (b, next) = parse_page("X", 1, &serde_json::from_str(PAGE).unwrap()).unwrap();
        assert_eq!(next.as_deref(), Some("c1"));
        assert_eq!(b.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Todo", "In Progress", "Done"]);
        assert_eq!(b.cards[0].number, Some(5671));
        assert_eq!(b.cards[0].status.as_deref(), Some("Todo"));
        assert_eq!(b.cards[0].labels, ["art"]);
        assert_eq!(b.cards[1].kind, "draft");
        assert!(b.cards[1].status.is_none());
    }

    #[test]
    fn status_requires_one_issue_in_the_configured_repository() {
        let (mut board, _) = parse_page("X", 1, &serde_json::from_str(PAGE).unwrap()).unwrap();
        let issue = board.cards.remove(0);
        for (kind, repo) in [("issue", Some("Other/H")), ("issue", None), ("pull_request", Some("X/H"))] {
            board.cards.push(Card { id: "PVTI_other".into(), kind: kind.into(), repo: repo.map(String::from), ..issue.clone() });
        }
        assert!(board.issue_card("X/H", 5671).is_err());
        board.cards.push(issue.clone());
        assert_eq!(board.issue_card("x/h", 5671).unwrap().id, "PVTI_a");
        assert!(board.issue_card("X/H", 12).is_err());
        board.cards.push(Card { id: "PVTI_duplicate".into(), ..issue });
        assert!(board.issue_card("X/H", 5671).is_err());
    }

    #[test]
    fn errors_and_refs() {
        let e = parse_page("X", 9, &serde_json::from_str(r#"{"data":{"repositoryOwner":{"projectV2":null}}}"#).unwrap()).unwrap_err();
        assert!(e.to_string().contains("project` scope"));
        assert!(parse_page("X", 1, &serde_json::from_str(r#"{"errors":[{"message":"nope"}]}"#).unwrap()).is_err());
        assert_eq!(parse_ref("Indenex-Studio/1").unwrap(), ("Indenex-Studio".into(), 1));
        assert!(parse_ref("nope").is_err());
    }
}

/// Real, read-only: fetch the user's board. `cargo test real_board -- --ignored --nocapture`
#[cfg(test)]
mod real {
    #[tokio::test]
    #[ignore]
    async fn real_board() {
        let t = tempfile::tempdir().unwrap();
        let p = crate::paths::Paths::under(t.path());
        p.ensure().unwrap();
        let mut s = crate::settings::Settings::default();
        s.github_enabled = true;
        let st = crate::state::AppState::new(p, crate::store::Store::in_memory().unwrap(), s);
        let started = std::time::Instant::now();
        let p = st.store.create_project(&crate::store::ProjectInput { name: "Fixture".into(), short: "fx".into(), board: Some("Indenex-Studio/1".into()), ..Default::default() }).unwrap();
        let b = super::fetch(&st, &super::key(&st, &p.id).unwrap()).await.unwrap();
        println!("BOARD {:?} {} cards in {:?}", b.title, b.cards.len(), started.elapsed());
        for c in &b.columns {
            println!("  {}: {}", c.name, b.cards.iter().filter(|x| x.status.as_deref() == Some(&c.name)).count());
        }
        println!("  no status: {}", b.cards.iter().filter(|x| x.status.is_none()).count());
        println!("  kinds: {:?}", b.cards.iter().fold(std::collections::BTreeMap::new(), |mut m, c| { *m.entry(c.kind.clone()).or_insert(0) += 1; m }));
        assert!(super::cached(&st, &super::key(&st, &p.id).unwrap()).unwrap().is_some());
    }
}
