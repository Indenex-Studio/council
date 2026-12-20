// Transaction-only adapter. No client entry point, provider or transport.
use super::*;
use crate::orchestration::{planner, review_layers};
use crate::store::{
    auto_merge,
    proof::{self, Mode, Policy, Revision, Visual},
};
use anyhow::ensure;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{json, Value};

struct View<'a>(&'a Connection);
struct Account {
    kind: String,
}
impl View<'_> {
    fn conn(&self) -> &Connection {
        self.0
    }
    fn account(&self, id: &str) -> Result<Account> {
        Ok(self
            .0
            .query_row("SELECT kind FROM accounts WHERE id=?", [id], |row| {
                Ok(Account { kind: row.get(0)? })
            })?)
    }
    // PIN: methods
}

// PIN: policy

fn mode(store: &View<'_>, thread: &Thread) -> Result<Mode> {
    match review_mode(store, thread)?.as_str() {
        "off" => Ok(Mode::Off),
        "prefer" => Ok(Mode::Prefer),
        "require" => Ok(Mode::Require),
        _ => bail!("Unknown review policy"),
    }
}

// T234 publication_checkpoint body, without taking the Store lock or committing.
fn checkpoint(
    tx: &Transaction<'_>,
    t: &Thread,
    repo: &str,
    review: &Item,
    signoff: Option<&Item>,
    finish: Option<(&str, &str)>,
) -> Result<Option<Item>> {
    // PIN: checkpoint
    Ok(item)
}

fn latest(tx: &Transaction<'_>, worker: &str, kind: &str) -> Result<Option<Item>> {
    Ok(tx.query_row(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=? AND kind=? ORDER BY rowid DESC LIMIT 1"),
        params![worker,kind], item_row).optional()?)
}

pub(crate) struct Host;
impl proof::Host for Host {
    fn inspect(&self, tx: &Transaction<'_>, rev: &Revision) -> Result<Policy> {
        let view = View(tx);
        let t = view.thread(&rev.worker)?;
        ensure!(
            !matches!(
                rev.branch.as_str(),
                "main" | "master" | "prod" | "production"
            ) && !rev.repo.ends_with(".git"),
            "Invalid publication destination"
        );
        let review = latest(tx, &t.id, "review")?.context("Missing review")?;
        let signoff = latest(tx, &t.id, "signoff")?;
        checkpoint(tx, &t, &rev.repo, &review, signoff.as_ref(), None)?;
        let worker_mode = mode(&view, &t)?;
        let critical = critical(&view, &t)?;
        let votes = if critical {
            critical_verdicts(&view, &t, &rev.sha)?
        } else {
            let d = review.data.as_ref().context("Missing review")?;
            let r = view.thread(d["by_thread"].as_str().context("Unknown reviewer")?)?;
            vec![(review.id, mode(&view, &r)?)]
        };
        // Device identity isn't in the v1 assignment. Do not silently accept
        // a device-backed worker or reviewer until the proof can bind it.
        for (id, _) in &votes {
            ensure!(!tx.query_row("SELECT EXISTS(SELECT 1 FROM worker_devices WHERE thread_id=?1
                OR thread_id=(SELECT json_extract(data,'$.by_thread') FROM thread_items WHERE id=?2))",
                params![t.id,id],|r|r.get::<_,bool>(0))?, "Unbound device mapping");
        }
        let visual = match signoff {
            None => Visual::NotRequired,
            Some(item) => {
                let data = item.data.context("Missing visual decision")?;
                Visual::Approved {
                    item: item.id,
                    decision: data["decision"]
                        .as_str()
                        .context("Missing decision")?
                        .into(),
                    images: serde_json::from_value(data["images"].clone())?,
                }
            }
        };
        Ok(Policy {
            critical,
            worker_mode,
            votes,
            visual,
        })
    }
}

// Only the synthetic test boundary can construct an owner receipt. Production
// must carry this opaque proposal across the existing owner prompt, never IPC.
pub(crate) struct Proposal {
    rev: Revision,
    snapshot: proof::Snapshot,
    worker: Thread,
    review: Item,
    signoff: Option<Item>,
}
pub(crate) struct Confirmed(Proposal);

pub(crate) fn propose(tx: &Transaction<'_>, rev: &Revision) -> Result<Option<Proposal>> {
    if auto_merge::consent(tx, &rev.project)?.is_none() {
        return Ok(None);
    }
    let worker = View(tx).thread(&rev.worker)?;
    ensure!(
        worker.pr_url.is_none()
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM auto_merge_draft WHERE worker=?)",
                [&rev.worker],
                |r| r.get::<_, bool>(0)
            )?,
        "Only a future new draft is eligible"
    );
    Ok(Some(Proposal {
        rev: rev.clone(),
        snapshot: proof::capture(tx, rev, &Host)?,
        worker,
        review: latest(tx, &rev.worker, "review")?.context("Missing review")?,
        signoff: latest(tx, &rev.worker, "signoff")?,
    }))
}

#[cfg(test)]
pub(crate) fn simulated_owner(proposal: Proposal, approved: bool) -> Option<Confirmed> {
    approved.then_some(Confirmed(proposal))
}

// Atomic local publication receipt for a verified new draft only.
pub(crate) fn record(
    db: &mut Connection,
    Confirmed(p): Confirmed,
    url: &str,
    text: &str,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    checkpoint(
        &tx,
        &p.worker,
        &p.rev.repo,
        &p.review,
        p.signoff.as_ref(),
        Some((url, text)),
    )?;
    let sealed = p.snapshot.seal(&tx, url, &Host)?;
    let epoch = auto_merge::consent(&tx, &p.rev.project)?.context("Consent revoked")?;
    tx.execute("INSERT INTO auto_merge_draft(worker,epoch,url,sha,review,signoff,proof) VALUES(?,?,?,?,?,?,?)",
        params![p.rev.worker,epoch,url,p.rev.sha,p.review.id,p.signoff.map(|s|s.id),sealed])?;
    tx.commit()?;
    Ok(())
}

// PIN: checks

#[derive(Debug, PartialEq)]
pub(crate) enum Gate {
    Hold(Status),
    Eligible,
}

// Read-only evidence classification. Never construct a request or promote a draft.
pub(crate) fn preflight(rev: &Revision, url: &str, data: &Value) -> Result<Gate> {
    let target = Target {
        repo: &rev.repo,
        url,
        branch: &rev.branch,
        base: &rev.base,
        sha: &rev.sha,
    };
    ensure!(
        data.get("errors").is_none(),
        "Incomplete protection response"
    );
    let repo = &data["data"]["repository"];
    let pr = &repo["pullRequest"];
    ensure!(pr["url"] == url, "Unexpected URL");
    if matches!(pr["state"].as_str(), Some("CLOSED" | "MERGED")) {
        return Ok(Gate::Hold(Status::Closed));
    }
    ensure!(pr["state"] == "OPEN", "Unknown PR state");
    if enrolled(pr)? {
        return Ok(Gate::Hold(if target.verify(pr).is_ok() {
            Status::Enrolled
        } else {
            Status::EnrolledChanged
        }));
    }
    target.verify(pr)?;
    if pr["isDraft"] == true {
        return Ok(Gate::Hold(Status::Pending));
    }
    ensure!(
        pr["isDraft"] == false && pr["id"].as_str().is_some_and(|s| !s.is_empty()),
        "Unknown readiness or identity"
    );
    protections(repo, pr)?;
    Ok(Gate::Eligible)
}
