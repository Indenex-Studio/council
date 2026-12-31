//! Design docs: Markdown artifacts that go with cards. Every save is a new version, so nothing is lost.
use super::*;
use crate::artifacts::NewArtifact;

#[derive(Debug, Clone, Serialize)]
pub struct Doc {
    pub id: String,
    pub title: String,
    pub version: i64,
    pub author: String,
    pub updated_at: i64,
    pub cards: Vec<i64>,
    /// A card that was completed after the doc was last written or checked.
    pub behind: Option<i64>,
    /// The part of the design it belongs to.
    pub part: Option<String>,
}

pub fn all(st: &AppState, project: &str) -> Result<Vec<Doc>> {
    let c = st.store.conn();
    let mut q = c.prepare("SELECT a.id, a.title, v.n, coalesce(v.author, a.author_label), v.created_at, d.behind,
            (SELECT group_concat(number) FROM plan_doc_cards x WHERE x.artifact_id=a.id), d.part_id
        FROM plan_docs d JOIN artifacts a ON a.id=d.artifact_id JOIN artifact_versions v ON v.artifact_id=a.id
        WHERE d.project_id=?1 AND v.n=(SELECT max(n) FROM artifact_versions w WHERE w.artifact_id=a.id) ORDER BY v.created_at DESC")?;
    let v = q.query_map([project], |r| {
        let cards: Option<String> = r.get(6)?;
        let mut cards: Vec<i64> = cards.iter().flat_map(|c| c.split(',')).filter_map(|n| n.parse().ok()).collect();
        cards.sort_unstable();
        Ok(Doc { id: r.get(0)?, title: r.get(1)?, version: r.get(2)?, author: r.get(3)?, updated_at: r.get(4)?, behind: r.get(5)?, cards, part: r.get(7)? })
    })?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

pub struct Write<'a> {
    pub id: Option<&'a str>,
    pub title: Option<&'a str>,
    /// None: it was checked and still holds.
    pub text: Option<&'a str>,
    pub note: Option<&'a str>,
    pub cards: Vec<i64>,
    /// An ID or a title. None: as it was.
    pub part: Option<&'a str>,
    /// claude | codex | user, and the name to show.
    pub backend: &'a str,
    pub by: &'a str,
    pub thread: Option<&'a str>,
}

/// Whether a worker may write to it: a design doc already, or something that the worker made itself.
pub fn open_to(st: &AppState, project: &str, id: &str, thread: &str) -> Result<bool> {
    let a = owned(st, project, id)?;
    Ok((a.source_kind == "thread" && a.source_id.as_deref() == Some(thread)) || st.store.conn().query_row("SELECT 1 FROM plan_docs WHERE artifact_id=?1", [id], |_| Ok(())).optional()?.is_some())
}

/// The project's own Markdown artifact.
fn owned(st: &AppState, project: &str, id: &str) -> Result<crate::artifacts::Artifact> {
    let a = st.artifacts().get(id)?;
    ensure!(a.project_id.as_deref() == Some(project), "No doc {id:?} in this project");
    ensure!(a.kind == "md", "A design doc is a Markdown document");
    Ok(a)
}

/// Write a doc or a new version of one, or say that it was checked. Returns its ID and version.
pub fn write(st: &AppState, project: &str, w: Write) -> Result<(String, i64)> {
    st.store.project(project)?;
    ensure!(w.cards.iter().all(|n| *n > 0), "A card's number is its issue number");
    // Checked first, so that a wrong name doesn't leave a doc behind.
    let part = w.part.filter(|p| !p.trim().is_empty()).map(|p| parts::find(&parts::all(st, project)?, p)).transpose()?;
    let text = w.text.filter(|t| !t.trim().is_empty());
    let title = w.title.map(str::trim).filter(|t| !t.is_empty());
    let (id, version) = match (w.id, text) {
        (None, None) => bail!("A new doc needs a text"),
        (None, Some(text)) => {
            let title = title.context("A new doc needs a title")?;
            let a = st.artifacts().create(NewArtifact { project_id: Some(project), title, kind: "md", lang: None, source_kind: if w.thread.is_some() { "thread" } else { "user" }, source_id: w.thread, chat_id: None, author_backend: Some(w.backend), author_label: w.by }, text)?;
            (a.id, 1)
        }
        (Some(id), text) => {
            let a = owned(st, project, id)?;
            let n = match text { Some(text) => st.artifacts().add_version(id, text, w.note, Some(w.by))?, None => a.latest };
            if let Some(title) = title.filter(|t| *t != a.title) {
                st.artifacts().rename(id, title)?;
            }
            (a.id, n)
        }
    };
    {
        let mut c = st.store.conn();
        let tx = c.transaction()?;
        tx.execute("INSERT INTO plan_docs(artifact_id,project_id,part_id) VALUES(?1,?2,?3) ON CONFLICT(artifact_id) DO UPDATE SET behind=NULL, part_id=coalesce(excluded.part_id, part_id)", params![id, project, part])?;
        for n in &w.cards {
            tx.execute("INSERT OR IGNORE INTO plan_doc_cards(artifact_id,number) VALUES(?1,?2)", params![id, n])?;
        }
        tx.commit()?;
    }
    crate::chats::emit_raw(st, "artifact-changed", serde_json::json!({"id": id, "project_id": project}));
    changed(st, project);
    Ok((id, version))
}

pub fn read(st: &AppState, project: &str, id: &str, version: i64) -> Result<String> {
    owned(st, project, id)?;
    st.artifacts().read(id, version)
}

/// A card was completed: its docs may no longer say what the game does, so the coordinator is asked to check
/// them. Only numbers and IDs, because an issue's title can be a stranger's words.
pub(super) fn completed(st: &AppState, project: &str, number: i64) -> Result<()> {
    let ids: Vec<String> = {
        let c = st.store.conn();
        c.execute("UPDATE plan_docs SET behind=?2 WHERE project_id=?1 AND artifact_id IN (SELECT artifact_id FROM plan_doc_cards WHERE number=?2)", params![project, number])?;
        let mut q = c.prepare("SELECT artifact_id FROM plan_docs WHERE project_id=?1 AND behind=?2 ORDER BY artifact_id")?;
        let v = q.query_map(params![project, number], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        v
    };
    if ids.is_empty() || !auto(st, project) || st.store.seat_thread(project, "coordinator")?.is_none() {
        return Ok(());
    }
    crate::projects::coordinator::hold_plain(st, project, format!(
        "[Council] Card #{number} on the plan board is completed. Check its design docs against what was built ({}). Read each with read_artifact, and save a new version with write_design_doc where it differs. If one still holds, call write_design_doc with its id and unchanged=true.",
        ids.join(", ")
    ));
    Ok(())
}
