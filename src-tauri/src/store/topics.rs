//! The index: a one-line summary of each question or topic in every conversation (Ask chats, group
//! chats, the project chat, workers), with a category and tags, pointing at the message it starts at.

use super::{now_ms, Store};
use anyhow::{bail, Result};
use rusqlite::{params, Row};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Topic {
    pub id: String,
    pub project_id: Option<String>,
    /// "thread" or "chat".
    pub source_kind: String,
    pub source_id: String,
    /// The message or item the topic starts at, when known.
    pub item_id: Option<String>,
    pub title: String,
    pub category: String,
    pub tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Default)]
pub struct NewTopic<'a> {
    pub project_id: Option<&'a str>,
    pub source_kind: &'a str,
    pub source_id: &'a str,
    pub item_id: Option<&'a str>,
    pub title: &'a str,
    pub category: &'a str,
    pub tags: Vec<String>,
    /// When the conversation got there (the message's time).
    pub at: i64,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct TopicFilter {
    #[serde(default)]
    pub q: String,
    pub category: Option<String>,
    pub tag: Option<String>,
    pub project_id: Option<String>,
    pub limit: Option<usize>,
}

const COLS: &str = "id, project_id, source_kind, source_id, item_id, title, category, tags, created_at, updated_at";

fn row(r: &Row) -> rusqlite::Result<Topic> {
    let tags: String = r.get(7)?;
    Ok(Topic { id: r.get(0)?, project_id: r.get(1)?, source_kind: r.get(2)?, source_id: r.get(3)?, item_id: r.get(4)?, title: r.get(5)?, category: r.get(6)?, tags: serde_json::from_str(&tags).unwrap_or_default(), created_at: r.get(8)?, updated_at: r.get(9)? })
}

fn norm_tags(tags: Vec<String>) -> Vec<String> {
    let mut v: Vec<String> = tags.into_iter().map(|t| t.trim().trim_start_matches('#').to_lowercase().chars().take(30).collect::<String>()).filter(|t| !t.is_empty()).collect();
    v.dedup();
    v.truncate(6);
    v
}

fn norm_category(c: &str) -> String {
    let c: String = c.trim().chars().take(30).collect();
    if c.is_empty() {
        return "Other".into();
    }
    let mut ch = c.chars();
    ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
}

impl Store {
    /// Add a topic; None if the same one is already indexed for that conversation.
    pub fn add_topic(&self, t: NewTopic) -> Result<Option<Topic>> {
        let title: String = t.title.trim().chars().take(160).collect();
        if title.is_empty() {
            bail!("empty topic");
        }
        let id = uuid::Uuid::new_v4().to_string();
        let dedupe = super::parked::dedupe_key(&title);
        let n = self.conn().execute(
            "INSERT OR IGNORE INTO topics(id, project_id, source_kind, source_id, item_id, title, category, tags, dedupe, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![id, t.project_id, t.source_kind, t.source_id, t.item_id, title, norm_category(t.category), serde_json::to_string(&norm_tags(t.tags))?, dedupe, if t.at > 0 { t.at } else { now_ms() }, now_ms()],
        )?;
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(self.topic(&id)?))
    }

    pub fn topic(&self, id: &str) -> Result<Topic> {
        Ok(self.conn().query_row(&format!("SELECT {COLS} FROM topics WHERE id = ?1"), [id], row)?)
    }

    /// Newest first. `q` matches the title, category or tags (every word must match).
    pub fn topics(&self, f: &TopicFilter) -> Result<Vec<Topic>> {
        let c = self.conn();
        let mut q = c.prepare(&format!(
            "SELECT {COLS} FROM topics WHERE (?1 IS NULL OR category = ?1) AND (?2 IS NULL OR project_id = ?2) AND (?3 IS NULL OR EXISTS (SELECT 1 FROM json_each(topics.tags) WHERE value = ?3)) ORDER BY created_at DESC LIMIT ?4"
        ))?;
        let words: Vec<String> = f.q.split_whitespace().map(|w| w.to_lowercase()).collect();
        let limit = f.limit.unwrap_or(500).min(2000) as i64;
        let scan_limit = if words.is_empty() { limit } else { 20_000 };
        let rows = q.query_map(params![f.category, f.project_id, f.tag, scan_limit], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter(|t| {
                let hay = format!("{} {} {}", t.title, t.category, t.tags.join(" ")).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .take(limit as usize)
            .collect())
    }

    /// Categories with counts, most used first.
    pub fn topic_categories(&self) -> Result<Vec<(String, i64)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT category, COUNT(*) FROM topics GROUP BY category ORDER BY COUNT(*) DESC, category")?;
        let v = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The categories a project's own topics use, most used first.
    pub fn project_categories(&self, project_id: Option<&str>) -> Result<Vec<String>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT category FROM topics WHERE project_id IS ?1 GROUP BY category ORDER BY COUNT(*) DESC, category LIMIT 25")?;
        let v = q.query_map([project_id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The most used tags.
    pub fn topic_tags(&self, limit: usize) -> Result<Vec<(String, i64)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT j.value, COUNT(*) FROM topics, json_each(topics.tags) j GROUP BY j.value ORDER BY COUNT(*) DESC, j.value LIMIT ?1")?;
        let v = q.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn update_topic(&self, id: &str, title: &str, category: &str, tags: Vec<String>) -> Result<Topic> {
        let title: String = title.trim().chars().take(160).collect();
        if title.is_empty() {
            bail!("Give it a title");
        }
        self.conn().execute("UPDATE topics SET title = ?2, category = ?3, tags = ?4, updated_at = ?5 WHERE id = ?1", params![id, title, norm_category(category), serde_json::to_string(&norm_tags(tags))?, now_ms()])?;
        self.topic(id)
    }

    pub fn delete_topic(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM topics WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Titles already indexed for a conversation (so the model doesn't repeat them).
    pub fn topic_titles(&self, source_id: &str, project_id: Option<&str>) -> Result<Vec<String>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT title FROM topics WHERE source_id = ?1 AND project_id IS ?2 ORDER BY created_at DESC LIMIT 40")?;
        let v = q.query_map(params![source_id, project_id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_basics() {
        let s = Store::in_memory().unwrap();
        let add = |title: &str, cat: &str, tags: &[&str], at: i64| s.add_topic(NewTopic { source_kind: "chat", source_id: "c1", title, category: cat, tags: tags.iter().map(|t| t.to_string()).collect(), at, ..Default::default() }).unwrap();
        assert!(add("How should loot rarity roll?", "gameplay", &["loot", "#Economy"], 10).is_some());
        assert!(add("how should loot rarity roll", "Gameplay", &[], 11).is_none(), "same topic twice in a conversation");
        add("Shader for water", "Art", &["shaders", "water"], 20);
        let all = s.topics(&TopicFilter::default()).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].title, "Shader for water", "newest first");
        assert_eq!(all[1].category, "Gameplay");
        assert_eq!(all[1].tags, ["loot", "economy"]);
        assert_eq!(s.topics(&TopicFilter { q: "LOOT econ".into(), ..Default::default() }).unwrap().len(), 1);
        assert_eq!(s.topics(&TopicFilter { tag: Some("water".into()), ..Default::default() }).unwrap().len(), 1);
        assert_eq!(s.topics(&TopicFilter { category: Some("Art".into()), ..Default::default() }).unwrap().len(), 1);
        assert_eq!(s.topic_categories().unwrap().len(), 2);
        assert_eq!(s.topic_tags(10).unwrap().len(), 4);
        let t = s.update_topic(&all[0].id, "Water shader", "art", vec!["water".into()]).unwrap();
        assert_eq!((t.title.as_str(), t.category.as_str()), ("Water shader", "Art"));
        s.delete_topic(&t.id).unwrap();
        assert_eq!(s.topics(&TopicFilter::default()).unwrap().len(), 1);
    }
}
