//! Scope a scan before queueing it, then validate again at dispatch and commit.
use super::{now_ms, NewParked, NewTopic, Store};
use crate::backends::{Account, BackendKind};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ScanTarget {
    pub kind: String,
    pub id: String,
    pub project: Option<String>,
    pub account: Account,
    generation: i64,
    coordinator_generation: i64,
}

impl ScanTarget {
    fn read(db: &Connection, kind: &str, id: &str) -> Result<Self> {
        let (project, generation, coordinator_generation, account_id, backend, name, folder) = db.query_row(
            "SELECT project_id,generation,coordinator_generation,account_id,backend,name,folder
             FROM scan_targets WHERE kind=?1 AND id=?2",
            params![kind, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?, r.get(5)?, r.get::<_, Option<String>>(6)?)),
        )?;
        Ok(Self {
            kind: kind.into(), id: id.into(), project, generation, coordinator_generation,
            account: Account { id: account_id, kind: BackendKind::parse(&backend)?, name, folder: folder.map(Into::into) },
        })
    }

    fn check(&self, db: &Connection) -> Result<()> {
        ensure!(&Self::read(db, &self.kind, &self.id)? == self, "Conversation or scan account changed");
        Ok(())
    }
}

impl Store {
    pub(crate) fn scan_target(&self, project: Option<&str>, kind: &str, id: &str) -> Result<ScanTarget> {
        let target = ScanTarget::read(&self.conn(), kind, id)?;
        ensure!(target.project.as_deref() == project, "Conversation changed projects");
        Ok(target)
    }

    pub(crate) fn check_scan(&self, target: &ScanTarget) -> Result<()> {
        target.check(&self.conn())
    }

    pub(crate) fn commit_scan(&self, target: &ScanTarget, title: Option<&str>, topics: Vec<NewTopic<'_>>,
        ideas: Vec<NewParked<'_>>, last_at: i64) -> Result<(usize, usize)> {
        let mut db = self.conn();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        target.check(&tx)?;
        if let Some(title) = title {
            tx.execute("UPDATE chats SET title=?1 WHERE id=?2 AND kind='ask'", params![title, target.id])?;
        }
        let mut added = 0;
        for topic in topics {
            ensure!(topic.source_kind == target.kind && topic.source_id == target.id && topic.project_id == target.project.as_deref(), "Wrong topic source");
            added += Self::insert_topic(&tx, topic)?.is_some() as usize;
        }
        let mut parked = 0;
        for idea in ideas {
            ensure!(idea.source_kind == Some(target.kind.as_str()) && idea.source_id == Some(target.id.as_str())
                && Some(idea.project_id) == target.project.as_deref(), "Wrong parking source");
            parked += Self::insert_parked(&tx, idea)?.is_some() as usize;
        }
        tx.execute("INSERT INTO park_scans(source_id, scanned_to, scanned_at) VALUES (?1, ?2, ?3)
            ON CONFLICT(source_id) DO UPDATE SET scanned_to=?2, scanned_at=?3", params![target.id, last_at, now_ms()])?;
        tx.commit()?;
        Ok((added, parked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_scan_neither_dispatches_nor_commits_after_relink_or_account_change() {
        let s = Store::in_memory().unwrap();
        s.conn().execute_batch("
            INSERT INTO accounts(id,kind,name,created_at) VALUES ('one','codex','First',1),('two','claude','Second',2);
            INSERT INTO projects(id,name,coordinator_account_id,created_at) VALUES ('a','A','one',1),('b','B','two',1);
        ").unwrap();
        let id = s.create_chat("group", "Chat").unwrap().id;
        s.add_seat(&id, "two", "claude", "Second", "group").unwrap();
        s.set_chat_project(&id, "a").unwrap();
        let capture = || s.scan_target(Some("a"), "chat", &id).unwrap();
        let original = capture();
        let card = || NewParked {
            project_id: "a", title: "Private", source_kind: Some("chat"), source_id: Some(&id), ..Default::default()
        };
        let topic = || NewTopic {
            project_id: Some("a"), title: "Topic", source_kind: "chat", source_id: &id, ..Default::default()
        };
        let reject = |old: &ScanTarget| {
            assert!(s.check_scan(old).is_err());
            assert!(s.commit_scan(old, None, vec![topic()], vec![card()], 42).is_err());
            assert!(s.parked("a").unwrap().is_empty());
            assert!(s.topic_titles(&id).unwrap().is_empty());
            assert!(s.park_scan(&id).unwrap().is_none());
        };
        assert_eq!(original.account.id, "one");
        s.set_chat_project_opt(&id, Some("b")).unwrap();
        assert!(s.scan_target(Some("a"), "chat", &id).is_err());
        reject(&original);
        s.set_chat_project_opt(&id, None).unwrap();
        assert_eq!(s.scan_target(None, "chat", &id).unwrap().account.id, "two");
        assert!(s.add_parked(card()).is_err());
        reject(&original);
        s.set_chat_project_opt(&id, Some("a")).unwrap();
        reject(&original);
        let relinked = capture();
        for account in ["two", "one"] {
            s.conn().execute("UPDATE projects SET coordinator_account_id=?1 WHERE id='a'", [account]).unwrap();
            reject(&relinked);
        }
        let current = capture();
        // A rejected card also rolls back topics inserted earlier in the batch.
        let invalid = NewParked { project_id: "b", ..card() };
        assert!(s.commit_scan(&current, None, vec![topic()], vec![invalid], 42).is_err());
        assert!(s.topic_titles(&id).unwrap().is_empty());
        assert_eq!(s.commit_scan(&current, None, vec![topic()], vec![card()], 42).unwrap(), (1, 1));
        assert_eq!(s.park_scan(&id).unwrap().unwrap().0, 42);
        s.remove_account("one").unwrap();
        assert!(s.check_scan(&current).is_err(), "no fallback to the other account");
    }
}
