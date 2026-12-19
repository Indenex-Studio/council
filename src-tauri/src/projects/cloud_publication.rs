//! T20 publication checkpoints for private Codex captures. A confirmation
//! refers to a particular review item and SHA, never "whatever is current".
use super::{emit,note,review_gate};
use crate::{chats::Sink,github,mcp::review,state::AppState,store::{Item,Thread}};
use anyhow::{ensure,Context,Result};
use rusqlite::params;
use serde_json::json;

struct Approval {
    worker: Thread,
    repo: String,
    branch: String,
    base: String,
    commit: String,
    verdict: Item,
    confirm_writes: bool,
    existing: Option<String>,
}

fn latest(st: &AppState, t: &Thread) -> Result<Item> {
    st.store.items(&t.id,None)?.into_iter().rev().find(|i|i.kind=="review").context("Missing review")
}

/// The native dialog is the only confirmation point for every caller.
/// Freeze the payload and verdict before showing it, including for MCP.
pub(crate) async fn publish(st: &AppState,sink: &Sink,t: &Thread,title: &str,closes: bool) -> Result<String> {
    let title = if title.trim().is_empty() { t.title.as_str() } else { title.trim() };
    let summary = st.store.items(&t.id,None)?.into_iter().rev()
        .find(|i|i.kind=="assistant").map(|i|i.text).unwrap_or_default();
    let body = github::pr_body(&t.backend,t.issue,closes,&summary);
    let mut approved = Approval::capture(st,t)?;
    let prompt = approved.prompt(title,closes);
    let confirm = st.confirm_cloud_draft.get().cloned().context("Desktop owner confirmation required")?;
    ensure!(tokio::task::spawn_blocking(move || confirm(prompt)).await?, "Owner declined cloud publication");
    approved.check(st)?;
    review_gate(st,t).await?;
    approved.resolve_existing(st).await?;
    approved.publish(st,sink,title,&body).await
}

impl Approval {
    fn capture(st: &AppState,t: &Thread) -> Result<Self> {
        github::enabled(st)?;
        let repo = st.store.project(&t.project_id)?.github_repo.context("Missing repository")?;
        github::check_repo(&repo)?;
        ensure!(t.cloud && !t.visual && !repo.ends_with(".git")
            && repo.split('/').all(|s|!matches!(s,"."|"..") && !s.starts_with('-')),"Invalid cloud target");
        let branch = t.branch.clone().context("Missing worker branch")?;
        let base = t.base.clone().context("Missing launch branch")?;
        ensure!(branch!=base && !matches!(branch.as_str(),"main"|"master"|"prod"|"production"),
            "Only worker branches may be published");
        let verdict = latest(st,t)?;
        let commit = verdict.data.as_ref().and_then(|d|d["commit"].as_str()).context("Missing reviewed SHA")?.to_owned();
        let approved = Self { worker:t.clone(),repo,branch,base,commit,verdict,existing:None,
            confirm_writes:st.settings().github_confirm_writes };
        approved.check(st)?;
        Ok(approved)
    }

    async fn resolve_existing(&mut self,st: &AppState) -> Result<()> {
        if let Some(url) = self.worker.pr_url.as_deref() {
            github::check_pr_url(&self.repo,url)?;
            let state = github::pr_state(st,url).await?;
            ensure!(state.url==url && matches!(state.state.as_str(),"OPEN"|"CLOSED"|"MERGED"),"Unverified PR state");
            if state.state=="OPEN" { self.existing=Some(url.into()); }
        }
        self.check(st)
    }

    fn prompt(&self,title: &str,closes: bool) -> String {
        let issue = self.worker.issue.map(|n|format!("{} #{n}",if closes {"Closes"} else {"Part of"})).unwrap_or_default();
        format!("Authorize a GitHub draft for {}?\n{} → {}\nCommit {}\nPassed review {}\n\nCouncil will verify an existing draft or create one with the worker summary and lane label. Recheck its head before marking ready.\n\n{}\n{}",
            self.repo,self.branch,self.base,self.commit,self.verdict.id,issue,title)
    }

    fn check(&self,st: &AppState) -> Result<()> {
        github::enabled(st)?;
        ensure!(st.settings().github_confirm_writes==self.confirm_writes,"GitHub authorization changed");
        let t = &self.worker;
        review::check_target(st,t,&self.repo)?;
        let current = st.store.thread(&t.id)?;
        let data = self.verdict.data.as_ref().context("Missing review data")?;
        ensure!(current.pr_url==t.pr_url && current.backend==t.backend && current.account_id==t.account_id
            && current.issue==t.issue && current.profile==t.profile && current.title==t.title
            && st.store.project(&t.project_id)?.github_repo.as_ref()==Some(&self.repo)
            && current.visual==t.visual && latest(st,t)?==self.verdict
            && self.verdict.status.as_deref()==Some("passed") && data["invalidated"]!=true,
            "Publication approval changed. Review again.");
        review::publication(st,t,data,&self.commit)
    }

    async fn publish(&self,st: &AppState,sink: &Sink,title: &str,body: &str) -> Result<String> {
        let t = &self.worker;
        let check = || self.check(st);
        let result: Result<String> = async {
            check()?;
            let url = if let Some(url) = &self.existing {
                github::verify_pr(st,&self.repo,&self.branch,&self.base,url,Some(&self.commit),true).await?;
                url.clone()
            } else {
                if let Some(old) = &t.pr_url {
                    let state = github::pr_state(st,old).await?;
                    ensure!(state.url==*old && matches!(state.state.as_str(),"MERGED"|"CLOSED"),
                        "Previous pull request state changed");
                }
                github::open_pr_for_pushed(st,&self.repo,&self.branch,&self.base,title,body,
                    &t.backend,&self.commit,&check).await?
            };
            github::require_head(github::branch_head(st,&self.repo,&self.branch).await?.as_deref(),&self.commit)?;
            check()?;
            ensure!(st.store.conn().execute("UPDATE threads SET pr_url=?1 WHERE id=?2 AND project_id=?3
                AND branch=?4 AND base=?5 AND session_id=?6 AND pr_url IS ?7 AND cloud=1
                AND EXISTS(SELECT 1 FROM projects WHERE id=?3 AND github_repo=?8)
                AND (SELECT id FROM thread_items WHERE thread_id=?2 AND kind='review'
                    ORDER BY rowid DESC LIMIT 1)=?9
                AND EXISTS(SELECT 1 FROM thread_items WHERE id=?9 AND status='passed' AND data=?10)",
                params![url,t.id,t.project_id,self.branch,self.base,t.session_id,t.pr_url,self.repo,
                    self.verdict.id,self.verdict.data.as_ref().map(|v|v.to_string())])? == 1,
                "Publication changed before recording the verified draft");
            note(st,sink,&t.id,&format!("Verified draft {url} at {}. Recheck its head before marking ready.",self.commit));
            emit(sink,&t.id,"status",json!({"status":t.status}));
            Ok(url)
        }.await;
        if let Err(e) = &result {
            let mut data = self.verdict.data.clone().unwrap_or_default();
            data["invalidated"] = json!(true);
            let item = st.store.update_item(&self.verdict.id,None,Some(&data),Some("stale"))?;
            emit(sink,&t.id,"item_updated",json!({"item":item}));
            note(st,sink,&t.id,&format!("Publication unverified. Inspect GitHub before retrying. {e:#}"));
        }
        result
    }
}
