//! The design model: the parts of the game as a tree, and which cards and docs belong to each. It is kept in
//! Council, because GitHub's board has no place for it.
use super::*;
use std::collections::BTreeMap;

/// The names are the ones in src/lib/design/plan.ts.
pub const KINDS: [&str; 7] = ["Chapter", "System", "World", "Character", "Story", "Item", "Folder"];
const MOST: usize = 500;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Part {
    pub id: String,
    pub parent: Option<String>,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub by: String,
    pub updated_at: i64,
}

pub fn all(st: &AppState, project: &str) -> Result<Vec<Part>> {
    let c = st.store.conn();
    let mut q = c.prepare("SELECT id, parent, kind, title, summary, by_name, updated_at FROM plan_parts WHERE project_id=?1 ORDER BY place, rowid")?;
    let v = q.query_map([project], |r| Ok(Part { id: r.get(0)?, parent: r.get(1)?, kind: r.get(2)?, title: r.get(3)?, summary: r.get(4)?, by: r.get(5)?, updated_at: r.get(6)? }))?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

/// A part by its ID, or by its title when only one has it.
pub fn find(parts: &[Part], name: &str) -> Result<String> {
    if let Some(p) = parts.iter().find(|p| p.id == name) {
        return Ok(p.id.clone());
    }
    let named: Vec<&Part> = parts.iter().filter(|p| p.title.trim().eq_ignore_ascii_case(name.trim())).collect();
    match named[..] {
        [p] => Ok(p.id.clone()),
        [] => bail!("The design model has no part {name:?}. It has: {}", if parts.is_empty() { "nothing yet".into() } else { parts.iter().map(|p| p.title.as_str()).collect::<Vec<_>>().join(", ") }),
        _ => bail!("Several parts are called {name:?}. Use the ID"),
    }
}

/// What to change. None leaves it as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Change {
    pub id: Option<String>,
    pub title: Option<String>,
    pub kind: Option<String>,
    pub summary: Option<String>,
    /// An ID or a title. Empty: at the top.
    pub parent: Option<String>,
}

/// Add a part, or change one. Returns its ID.
pub fn save(st: &AppState, project: &str, w: Change, by: &str) -> Result<String> {
    st.store.project(project)?;
    let parts = all(st, project)?;
    let old = w.id.as_deref().filter(|i| !i.is_empty()).map(|i| find(&parts, i)).transpose()?.and_then(|id| parts.iter().find(|p| p.id == id).cloned());
    let title = w.title.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).or(old.as_ref().map(|o| o.title.clone())).filter(|t| !t.is_empty()).context("A part needs a title")?;
    ensure!(title.chars().count() <= 120, "Keep the title under 120 characters");
    let kind = w.kind.or(old.as_ref().map(|o| o.kind.clone())).unwrap_or_else(|| "System".into());
    let kind = KINDS.into_iter().find(|k| k.eq_ignore_ascii_case(kind.trim())).with_context(|| format!("No kind {kind:?}. Use one of {}", KINDS.join(", ")))?;
    let summary = w.summary.map(|s| s.trim().to_string()).or(old.as_ref().map(|o| o.summary.clone())).unwrap_or_default();
    ensure!(summary.chars().count() <= 2_000, "Keep the summary short, and put the rest in a design doc");
    let parent = match w.parent.as_deref().map(str::trim) {
        None => old.as_ref().and_then(|o| o.parent.clone()),
        Some("") => None,
        Some(p) => Some(find(&parts, p)?),
    };
    ensure!(!parts.iter().any(|p| p.parent == parent && p.title.eq_ignore_ascii_case(&title) && old.as_ref().is_none_or(|o| o.id != p.id)), "There is already a part called {title:?} there");
    let above: HashMap<&str, Option<&str>> = parts.iter().map(|p| (p.id.as_str(), p.parent.as_deref())).collect();
    let mut up = parent.as_deref();
    let mut steps = 0;
    while let Some(p) = up {
        ensure!(old.as_ref().is_none_or(|o| o.id != p), "A part can't go inside itself");
        steps += 1;
        ensure!(steps <= 12, "The tree would get too deep");
        up = above.get(p).copied().flatten();
    }
    let now = now_ms();
    let id = match old {
        Some(o) => {
            // Moved somewhere else, it goes last there.
            let place = if o.parent == parent { None } else { Some(now) };
            st.store.conn().execute("UPDATE plan_parts SET parent=?2, kind=?3, title=?4, summary=?5, by_name=?6, updated_at=?7, place=coalesce(?8, place) WHERE id=?1", params![o.id, parent, kind, title, summary, by, now, place])?;
            o.id
        }
        None => {
            ensure!(parts.len() < MOST, "The design model has {MOST} parts already");
            let id = uuid::Uuid::new_v4().to_string();
            st.store.conn().execute("INSERT INTO plan_parts(id,project_id,parent,kind,title,summary,by_name,place,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)", params![id, project, parent, kind, title, summary, by, now])?;
            id
        }
    };
    changed(st, project);
    Ok(id)
}

/// Take a part out. What was in it moves up to where it was.
pub fn remove(st: &AppState, project: &str, id: &str) -> Result<()> {
    let parts = all(st, project)?;
    let id = find(&parts, id)?;
    let parent = parts.into_iter().find(|p| p.id == id).and_then(|p| p.parent);
    let mut c = st.store.conn();
    let tx = c.transaction()?;
    for sql in ["UPDATE plan_parts SET parent=?2 WHERE parent=?1", "UPDATE plan_cards SET part_id=?2 WHERE part_id=?1", "UPDATE plan_docs SET part_id=?2 WHERE part_id=?1"] {
        tx.execute(sql, params![id, parent])?;
    }
    tx.execute("DELETE FROM plan_parts WHERE id=?1", [&id])?;
    tx.commit()?;
    drop(c);
    changed(st, project);
    Ok(())
}

/// Say which part a card belongs to. `part` is an ID or a title. Empty: none.
pub fn file_card(st: &AppState, project: &str, number: i64, part: &str) -> Result<()> {
    let part = Some(part).filter(|p| !p.trim().is_empty()).map(|p| find(&all(st, project)?, p)).transpose()?;
    let p = place(st, project)?;
    let title = known(st, &p)?.and_then(|b| b.cards.into_iter().find(|c| c.number == Some(number) && in_repo(c, &p.repo))).map(|c| c.title);
    if title.is_none() && !rows(st, project, &p.repo)?.iter().any(|r| r.number == Some(number)) {
        bail!("#{number} isn't on the board");
    }
    let row = row_of(st, project, &p.repo, number, title.as_deref().unwrap_or(""))?;
    st.store.conn().execute("UPDATE plan_cards SET part_id=?2 WHERE id=?1", params![row.id, part])?;
    changed(st, project);
    Ok(())
}

pub fn file_doc(st: &AppState, project: &str, id: &str, part: &str) -> Result<()> {
    let part = Some(part).filter(|p| !p.trim().is_empty()).map(|p| find(&all(st, project)?, p)).transpose()?;
    ensure!(st.store.conn().execute("UPDATE plan_docs SET part_id=?3 WHERE artifact_id=?1 AND project_id=?2", params![id, project, part])? == 1, "No such design doc");
    changed(st, project);
    Ok(())
}

/// The tree for the coordinator: each part with its place, its cards and its docs.
pub fn view(parts: &[Part], cards: &[PlanCard], docs: &[docs::Doc]) -> serde_json::Value {
    let titles: BTreeMap<&str, &str> = parts.iter().map(|p| (p.id.as_str(), p.title.as_str())).collect();
    parts.iter().map(|p| serde_json::json!({"id": p.id, "title": p.title, "kind": p.kind, "summary": p.summary, "inside": p.parent.as_deref().and_then(|x| titles.get(x)),
        "cards": cards.iter().filter(|c| c.part.as_deref() == Some(p.id.as_str())).filter_map(|c| c.number).collect::<Vec<_>>(),
        "docs": docs.iter().filter(|d| d.part.as_deref() == Some(p.id.as_str())).map(|d| &d.title).collect::<Vec<_>>()})).collect()
}
