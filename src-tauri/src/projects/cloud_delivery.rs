//! The timeline is the durable FIFO. Channels only wake the cloud worker.
//! Reserve before starting the CLI. Ambiguous delivery is never replayed.
use super::worker::{emit,emit_item};
use crate::{chats::Sink, state::AppState, store::{Item,Store,Thread}};
use anyhow::{ensure,Context,Result};
use rusqlite::{params,OptionalExtension};
use serde_json::json;

/// Never expose an intermediate local worker or a cloud worker without
/// evidence that the initial message has not crossed the CLI boundary.
pub(super) fn create(st: &AppState, project: &super::Project, account: &super::Account,
    n: &super::NewThread, model: Option<&str>) -> Result<Thread> {
    ensure!(account.kind==super::BackendKind::Codex,"Cloud workers require a Codex account");
    ensure!(!n.visual,"Graphical work needs a local computer");
    ensure!(n.issue.map_or(true,|i|i>0),"Issue numbers are positive");
    super::cloud::check_cloud_ok(project)?;
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let settings = st.settings();
    let label = if n.created_by=="user" { settings.user_name.as_str() } else { "Coordinator" };
    st.store.create_initialized(&project.id,&n.title,&n.task,account.kind.as_str(),&account.id,
        model,&n.profile,&n.created_by,"worker",|tx,mut t| {
            t.cloud = true;
            t.issue = n.issue;
            t.base = Some(project.base_branch.clone().unwrap_or_else(||"main".into()));
            t.branch = Some(super::git::branch_name(&settings.codex_branch_pattern,&project.short,t.number,t.issue,&t.title));
            let env = project.worker_tools.codex_cloud_env.trim();
            t.cloud_env = (!env.is_empty()).then(||env.to_owned());
            let message = super::cloud::brief(project,&t,&super::house_rules(&settings,&t));
            tx.execute("UPDATE threads SET cloud=1,issue=?,base=?,branch=?,cloud_env=? WHERE id=?",
                params![t.issue,t.base,t.branch,t.cloud_env,t.id])?;
            tx.execute("INSERT INTO cloud_creation(thread_id,item,repo,branch,base,label,message)
                VALUES(?,?,?,?,?,?,?)",params![t.id,uuid::Uuid::new_v4().to_string(),repo,t.branch,t.base,label,message])?;
            Ok(())
        })
}

/// The main DB commits first. Keep its one-use request until the private
/// ticket commits. Reopening in between must match that exact ticket.
pub(super) fn finish_creation(st: &AppState,t: &Thread) -> Result<()> {
    let mut db = st.store.conn();
    let tx = db.transaction()?;
    let row = tx.query_row("SELECT item,repo,branch,base,label,message FROM cloud_creation WHERE thread_id=?",
        [&t.id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
            r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?))).optional()?;
    if let Some((item,repo,branch,base,label,message)) = row {
        ensure!(t.branch.as_ref()==Some(&branch) && t.base.as_ref()==Some(&base)
            && tx.query_row("SELECT EXISTS(SELECT 1 FROM projects WHERE id=? AND github_repo=?)",
                params![t.project_id,repo],|r|r.get::<_,bool>(0))?,"Original cloud target changed");
        crate::mcp::capture::prepare_initial(&st.paths.data,t,&repo,&label,&message,&item)?;
        ensure!(tx.execute("DELETE FROM cloud_creation WHERE thread_id=? AND item=?",
            params![t.id,item])?==1,"Creation request changed");
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn enqueue(st: &AppState, sink: &Sink, thread: &str, label: &str, text: &str, brief: bool) -> Result<()> {
    let data = json!({"cloud_brief":brief});
    let item = st.store.add_item(thread,"user",label,text,Some(&data),Some("queued"),None)?;
    emit_item(sink,&item);
    Ok(())
}

pub(super) fn next(store: &Store, thread: &str) -> Result<Option<Item>> {
    let id: Option<String> = store.conn().query_row(
        "SELECT id FROM thread_items WHERE thread_id=? AND kind='user' AND status='queued' ORDER BY rowid LIMIT 1",
        [thread],|r|r.get(0)).optional()?;
    id.map(|id|store.item(&id)).transpose()
}

pub(super) fn message(st: &AppState, t: &Thread, item: &Item) -> Result<String> {
    if item.data.as_ref().is_some_and(|d| d["cloud_brief"]==true) {
        return Ok(super::cloud::brief(&st.store.project(&t.project_id)?,t,&super::house_rules(&st.settings(),t)));
    }
    Ok(if item.label=="Coordinator" { format!("[Coordinator]: {}",item.text) } else { item.text.clone() })
}

fn changed(store: &Store, sink: &Sink, id: &str) -> Result<()> {
    let item = store.item(id)?;
    emit(sink,&item.thread_id,"item_updated",json!({"item":item}));
    Ok(())
}

pub(super) fn reserve(store: &Store, sink: &Sink, id: &str, ticket: &str) -> Result<()> {
    ensure!(store.conn().execute("UPDATE thread_items SET status='sending',ref=? WHERE id=?
        AND kind='user' AND status='queued'",params![ticket,id])? == 1,"Message already reserved");
    changed(store,sink,id)
}

pub(super) fn finish(store: &Store, sink: &Sink, id: &str, ticket: &str, status: &str) -> Result<()> {
    ensure!(matches!(status,"delivered"|"uncertain"|"queued"),"Invalid delivery state");
    ensure!(store.conn().execute("UPDATE thread_items SET status=? WHERE id=? AND ref=?
        AND kind='user' AND status='sending'",params![status,id,ticket])? == 1,"Message reservation changed");
    changed(store,sink,id)
}

pub(super) fn reconcile(st: &AppState, sink: &Sink, thread: &str) -> Result<()> {
    let t = st.store.thread(thread)?;
    finish_creation(st,&t)?;
    if let Some(c) = crate::mcp::capture::pending(&st.paths.data,&t.project_id,thread)? {
        if let Some((_,Some(id))) = c.prepared()? {
            // The private ticket commits first. A crash before the timeline
            // insert is repaired using its original ID, never a second brief.
            if let Some(label) = c.initial_label()? {
                let added = st.store.conn().execute("INSERT INTO thread_items
                    (id,thread_id,kind,label,text,data,status,created_at)
                    VALUES(?,?,'user',?,?,?,'queued',?) ON CONFLICT(id) DO NOTHING",
                    params![id,thread,label,t.task,json!({"cloud_brief":true}).to_string(),crate::store::now_ms()])?;
                if added==1 { emit_item(sink,&st.store.item(&id)?); }
            }
            let item = st.store.item(&id)?;
            ensure!(item.thread_id==thread && item.kind=="user","Queued work changed");
            if item.status.as_deref()==Some("sending") {
                finish(&st.store,sink,&id,c.ticket(),"queued")?;
            } else {
                ensure!(item.status.as_deref()==Some("queued"),"Prepared work is no longer queued");
            }
        }
    }
    interrupted(&st.store,sink,thread)
}

fn interrupted(store: &Store, sink: &Sink, thread: &str) -> Result<()> {
    let ids = {
        let db = store.conn();
        let mut stmt = db.prepare("SELECT id FROM thread_items WHERE thread_id=? AND kind='user' AND status='sending'")?;
        let rows = stmt.query_map([thread],|r|r.get::<_,String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in ids {
        if store.conn().execute("UPDATE thread_items SET status='uncertain' WHERE id=? AND status='sending'",[&id])? == 1 {
            changed(store,sink,&id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ProjectInput;
    use std::sync::Arc;

    #[test]
    fn retry_exhaustion_and_restart_preserve_fifo_without_duplicate_dispatch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.db");
        let sink: Sink = Arc::new(|_,_|{});
        let store = Store::open(&path)?;
        let p = store.create_project(&ProjectInput {
            name:"Test".into(),short:"tt".into(),instructions:String::new(),repo_path:None,base_branch:None,
            github_repo:None,coordinator_backend:None,coordinator_account_id:None,default_worker_accounts:vec![],
            worker_tools:Default::default(),coordinator_prompt:String::new(),coordinator_rules:String::new(),
            reviewer_account_id:None,both_reply:false,board:None })?;
        let t = store.create_thread(&p.id,"Worker","Test","codex","a",None,"edit_in_worktree","user")?;
        let add = |s: &str| store.add_item(&t.id,"user","Coordinator",s,None,Some("queued"),None);
        let a = add("first")?;
        let b = add("second")?;
        let c = add("third")?;
        store.set_thread_status(&t.id,"failed",Some("capture retries exhausted"))?;
        drop(store);
        let store = Store::open(&path)?;
        assert_eq!(next(&store,&t.id)?.unwrap().id,a.id);
        reserve(&store,&sink,&a.id,"ticket")?;
        assert!(reserve(&store,&sink,&a.id,"other").is_err());
        finish(&store,&sink,&a.id,"ticket","delivered")?;
        reserve(&store,&sink,&b.id,"lost")?;
        drop(store);
        let store = Store::open(&path)?;
        interrupted(&store,&sink,&t.id)?;
        assert_eq!(store.item(&a.id)?.status.as_deref(),Some("delivered"));
        assert_eq!(store.item(&b.id)?.status.as_deref(),Some("uncertain"));
        assert!(reserve(&store,&sink,&b.id,"retry").is_err());
        assert_eq!(next(&store,&t.id)?.unwrap().id,c.id);
        reserve(&store,&sink,&c.id,"busy")?;
        finish(&store,&sink,&c.id,"busy","queued")?;
        assert_eq!(next(&store,&t.id)?.unwrap().id,c.id);
        Ok(())
    }
}
