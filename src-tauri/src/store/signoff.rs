//! A visual decision covers only the requested worker, commit and image IDs.
//! An old request cannot grant approval to the branch that happens to be current.
use super::{now_ms, Decision, Item, Store, Thread};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::collections::HashSet;

const EXPIRED: &str = "Expired visual request. No approval granted. Share the current visuals and request sign-off again.";

pub(super) fn check_request(
    c: &Connection,
    project: &str,
    worker: &str,
    images: &[String],
    sha: &str,
) -> Result<()> {
    ensure!(
        matches!(sha.len(), 40 | 64)
            && sha.bytes().all(|b| b.is_ascii_hexdigit())
            && sha.bytes().any(|b| b != b'0'),
        "Visual approval requires a known full commit SHA"
    );
    ensure!(
        !images.is_empty() && images.iter().collect::<HashSet<_>>().len() == images.len(),
        "Choose distinct images for visual approval"
    );
    for id in images {
        ensure!(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM visuals v JOIN threads t ON t.id=v.thread_id
                WHERE v.id=?1 AND t.id=?2 AND t.kind='worker' AND t.project_id=?3 AND v.project_id=?3)",
            params![id,worker,project], |r| r.get::<_,bool>(0))?,
            "Image {id} must belong to this worker");
    }
    Ok(())
}

fn latest(c: &Connection, worker: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT id FROM decisions WHERE signoff_for=?1 ORDER BY rowid DESC LIMIT 1",
        [worker],
        |r| r.get(0),
    )
    .optional()?)
}

impl Store {
    pub fn request_signoff(
        &self,
        project: &str,
        requester: &str,
        label: &str,
        question: &str,
        images: &[String],
        worker: &str,
        head: &str,
    ) -> Result<Decision> {
        let c = self.conn();
        check_request(&c, project, worker, images, head)?;
        let id = uuid::Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO decisions(id,chat_id,project_id,thread_id,asked_by,question,options,recommended,ts,images,signoff_for,signoff_sha)
             VALUES(?1,?2,?2,?3,?4,?5,?6,0,?7,?8,?9,?10)",
            params![id,project,requester,label,question,json!(["Approve","Request changes"]).to_string(),
                now_ms(),serde_json::to_string(images)?,worker,head],
        )?;
        drop(c);
        self.decision(&id)
    }

    /// Commit the effective answer, image statuses and timeline evidence together.
    pub fn resolve_signoff(
        &self,
        id: &str,
        answer: &str,
        current: Option<&str>,
    ) -> Result<(Decision, Option<Item>)> {
        let d = self.decision(id)?;
        let worker = d.signoff_for.as_deref().context("Not a visual sign-off")?;
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let valid = d.signoff_sha.as_deref().is_some_and(|sha| {
            Some(sha) == current
                && check_request(&tx, &d.project_id, worker, &d.images, sha).is_ok()
        }) && latest(&tx, worker)?.as_deref() == Some(id);
        let effective = if valid { answer } else { EXPIRED };
        ensure!(
            tx.execute(
                "UPDATE decisions SET answer=?2 WHERE id=?1 AND answer IS NULL",
                params![id, effective]
            )? == 1,
            "That question was already answered"
        );
        let item_id = if valid {
            let approved = answer == "Approve";
            let status = if approved { "approved" } else { "changes" };
            let feedback = (!approved && answer != "Request changes").then_some(answer);
            for image in &d.images {
                tx.execute(
                    "UPDATE visuals SET status=?1,feedback=?2 WHERE id=?3",
                    params![status, feedback, image],
                )?;
            }
            let text = if approved {
                "You approved the visuals.".to_string()
            } else {
                format!("You requested changes. {answer}")
            };
            let branch: Option<String> =
                tx.query_row("SELECT branch FROM threads WHERE id=?1", [worker], |r| {
                    r.get(0)
                })?;
            let data = json!({"branch":branch,"approved":approved,"commit":d.signoff_sha,"images":d.images,"decision":id});
            let item = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO thread_items(id,thread_id,kind,label,text,data,status,created_at)
                VALUES(?1,?2,'signoff','You',?3,?4,?5,?6)",
                params![item, worker, text, data.to_string(), status, now_ms()],
            )?;
            Some(item)
        } else {
            None
        };
        tx.commit()?;
        drop(c);
        Ok((
            self.decision(id)?,
            item_id.map(|i| self.item(&i)).transpose()?,
        ))
    }

    pub fn require_visual_approval(&self, t: &Thread, head: &str) -> Result<()> {
        let id = latest(&self.conn(), &t.id)?
            .context("The user hasn't signed off the visuals yet. Share the final images and request sign-off")?;
        let d = self.decision(&id)?;
        if let Some(answer) = d
            .answer
            .as_deref()
            .filter(|a| *a != "Approve" && *a != EXPIRED)
        {
            anyhow::bail!("The user asked for changes to the visuals: {answer}");
        }
        ensure!(
            d.answer.as_deref() == Some("Approve")
                && d.project_id == t.project_id
                && d.signoff_sha.as_deref() == Some(head),
            "The current commit needs a fresh visual approval"
        );
        let item = self
            .items(&t.id, None)?
            .into_iter()
            .rev()
            .find(|i| i.kind == "signoff")
            .context("Missing visual approval")?;
        let data = item.data.context("Missing visual approval details")?;
        ensure!(
            data["approved"] == true
                && data["decision"] == id
                && data["commit"] == head
                && data["images"] == json!(d.images),
            "The approval does not cover these visuals and commit"
        );
        let c = self.conn();
        check_request(&c, &t.project_id, &t.id, &d.images, head)?;
        // Only images on this exact decision count. A previously approved
        // final elsewhere on the worker cannot upgrade a later concept card.
        let mut has_final = false;
        for image in &d.images {
            let (approved, is_final) = c.query_row(
                "SELECT status='approved', kind='final' FROM visuals WHERE id=?1",
                [image],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
            )?;
            ensure!(approved, "These visuals require a fresh approval");
            has_final |= is_final;
        }
        ensure!(
            has_final,
            "Publication requires owner approval of a final visual on this commit"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewVisual, ProjectInput};
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn fixture(s: &Store) -> (Thread, Thread) {
        let p = s
            .create_project(&ProjectInput {
                name: "Demo".into(),
                short: "demo".into(),
                ..Default::default()
            })
            .unwrap();
        let make = |name: &str| {
            s.create_thread(&p.id, name, name, "claude", "a", None, "read_only", "user")
                .unwrap()
        };
        let t = make("Art");
        let other = make("Other");
        s.set_thread_visual(&t.id, true).unwrap();
        for (id, owner) in [("first", &t), ("second", &t), ("foreign", &other)] {
            s.add_visual(NewVisual {
                id,
                project_id: &p.id,
                thread_id: Some(&owner.id),
                kind: "final",
                caption: id,
                file: id,
                mime: "image/png",
                by_label: "Worker",
                by_backend: "claude",
            })
            .unwrap();
        }
        (s.thread(&t.id).unwrap(), other)
    }

    fn ask(s: &Store, t: &Thread, requester: &Thread, sha: &str, ids: &[&str]) -> Result<Decision> {
        let images: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
        s.request_signoff(
            &t.project_id,
            &requester.id,
            "Worker",
            "Approve visuals?",
            &images,
            &t.id,
            sha,
        )
    }

    #[test]
    fn only_the_latest_approved_set_with_a_final_covers_publication() {
        let s = Store::in_memory().unwrap();
        let (t, requester) = fixture(&s);
        for kind in ["concept", "progress"] {
            s.add_visual(NewVisual {
                id: kind,
                project_id: &t.project_id,
                thread_id: Some(&t.id),
                kind,
                caption: kind,
                file: kind,
                mime: "image/png",
                by_label: "Worker",
                by_backend: "claude",
            })
            .unwrap();
        }
        let approve = |ids: &[&str]| {
            let card = ask(&s, &t, &requester, A, ids).unwrap();
            let (_, item) = s.resolve_signoff(&card.id, "Approve", Some(A)).unwrap();
            assert_eq!(item.unwrap().status.as_deref(), Some("approved"));
        };
        approve(&["first"]);
        s.require_visual_approval(&t, A).unwrap();
        for ids in [
            &["concept"][..],
            &["progress"][..],
            &["concept", "progress"][..],
        ] {
            approve(ids);
            assert!(s
                .require_visual_approval(&t, A)
                .unwrap_err()
                .to_string()
                .contains("final visual"));
        }
        approve(&["concept", "second"]);
        s.require_visual_approval(&t, A).unwrap();
        assert!(s.require_visual_approval(&t, B).is_err());
    }

    #[test]
    fn deleted_target_expires_without_approval_or_project_hold() {
        let s = Store::in_memory().unwrap();
        let (worker, requester) = fixture(&s);
        let d = ask(&s, &worker, &requester, A, &["first"]).unwrap();
        s.delete_thread(&worker.id).unwrap();
        let (resolved, item) = s.resolve_signoff(&d.id, "Approve", None).unwrap();
        assert_eq!(resolved.answer.as_deref(), Some(EXPIRED));
        assert!(item.is_none());
        assert!(s.require_visual_approval(&worker, A).is_err());
        assert!(s.open_decisions().unwrap().is_empty());
    }

    #[test]
    fn deferred_signoff_rejects_moved_head_then_accepts_fresh_request_after_restart() {
        // Hold an in-memory SQLite database across independent store connections.
        let path = std::path::PathBuf::from(format!(
            "file:{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        ));
        let _keep_alive = Connection::open(&path).unwrap();
        let s = Store::open(&path).unwrap();
        let (t, requester) = fixture(&s);
        let old = ask(&s, &t, &requester, A, &["first"]).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(s.decision(&old.id).unwrap().signoff_sha.as_deref(), Some(A));
        assert_eq!(s.open_decisions().unwrap().len(), 1);
        assert!(s.answer_decision(&old.id, "Approve").is_err());
        let (expired, item) = s.resolve_signoff(&old.id, "Approve", Some(B)).unwrap();
        assert_eq!(expired.answer.as_deref(), Some(EXPIRED));
        assert!(item.is_none());
        assert_eq!(s.visual("first").unwrap().status, "new");
        assert!(s.require_visual_approval(&t, B).is_err());
        assert!(s.require_visual_approval(&t, A).is_err());
        let fresh = ask(&s, &t, &requester, B, &["first"]).unwrap();
        assert_ne!(old.id, fresh.id);
        let (_, item) = s.resolve_signoff(&fresh.id, "Approve", Some(B)).unwrap();
        let data = item.unwrap().data.unwrap();
        assert_eq!(data["commit"], B);
        assert_eq!(data["images"], json!(["first"]));
        assert!(s.resolve_signoff(&fresh.id, "Approve", Some(B)).is_err());
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(s.open_decisions().unwrap().is_empty());
        s.require_visual_approval(&t, B).unwrap();
        assert!(s.require_visual_approval(&t, A).is_err());
        assert_eq!(s.visual("second").unwrap().status, "new");
        let next = ask(&s, &t, &requester, B, &["second"]).unwrap();
        assert!(s.require_visual_approval(&t, B).is_err());
        s.resolve_signoff(&next.id, "Approve", Some(B)).unwrap();
        s.require_visual_approval(&t, B).unwrap();
        s.delete_visual("second").unwrap();
        assert!(s.require_visual_approval(&t, B).is_err());
    }

    #[test]
    fn unknown_commit_and_changed_image_set_fail_closed_across_restart() {
        // Hold an in-memory SQLite database across independent store connections.
        let path = std::path::PathBuf::from(format!(
            "file:{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        ));
        let _keep_alive = Connection::open(&path).unwrap();
        let s = Store::open(&path).unwrap();
        let (t, _) = fixture(&s);
        for sha in ["", "HEAD", "1234", &"0".repeat(40)] {
            assert!(ask(&s, &t, &t, sha, &["first"]).is_err());
        }
        for ids in [
            vec![],
            vec!["foreign"],
            vec!["first", "first"],
            vec!["missing"],
        ] {
            assert!(ask(&s, &t, &t, A, &ids).is_err());
        }
        let legacy = ask(&s, &t, &t, A, &["first"]).unwrap();
        s.conn()
            .execute(
                "UPDATE decisions SET signoff_sha=NULL WHERE id=?1",
                [&legacy.id],
            )
            .unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(s
            .resolve_signoff(&legacy.id, "Approve", Some(A))
            .unwrap()
            .1
            .is_none());
        let unknown = ask(&s, &t, &t, A, &["first"]).unwrap();
        assert!(s
            .resolve_signoff(&unknown.id, "Approve", None)
            .unwrap()
            .1
            .is_none());
        let first = ask(&s, &t, &t, A, &["first"]).unwrap();
        let second = ask(&s, &t, &t, A, &["second"]).unwrap();
        assert_ne!(first.id, second.id);
        assert!(s
            .resolve_signoff(&first.id, "Approve", Some(A))
            .unwrap()
            .1
            .is_none());
        s.delete_visual("second").unwrap();
        assert!(s
            .resolve_signoff(&second.id, "Approve", Some(A))
            .unwrap()
            .1
            .is_none());
        assert!(s.require_visual_approval(&t, A).is_err());
        assert!(s
            .items(&t.id, None)
            .unwrap()
            .iter()
            .all(|it| it.kind != "signoff"));
        assert!(s.open_decisions().unwrap().is_empty());
    }
}
