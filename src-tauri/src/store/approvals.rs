//! The process loop owns the live requests. Never persist a remembered
//! permission unless the same open card survived the write to the CLI.
use super::{Item, Store};
use anyhow::{ensure, Result};
use rusqlite::params;

impl Store {
    pub fn expire_request(&self, thread: &str, id: &str) -> Result<Option<Item>> {
        let changed = self.conn().execute(
            "UPDATE thread_items SET status='expired' WHERE thread_id=?1 AND id=?2
                AND kind='approval' AND status='open'",
            params![thread, id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(self.item(id)?))
    }

    pub fn require_open_request(&self, thread: &str, id: &str) -> Result<()> {
        ensure!(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_items i JOIN threads t ON t.id=i.thread_id
             WHERE t.id=?1 AND i.id=?2 AND i.kind='approval' AND i.status='open' AND t.manual_resume=0)",
            params![thread,id], |row|row.get::<_,bool>(0))?, "That request isn't open any more");
        Ok(())
    }

    pub fn finish_request(
        &self,
        thread: &str,
        id: &str,
        allow: bool,
        remember: bool,
        command: Option<&str>,
    ) -> Result<Item> {
        let status = match (allow, remember) {
            (true, true) => "approved_for_thread",
            (true, false) => "approved",
            _ => "denied",
        };
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        ensure!(
            tx.execute(
                "UPDATE thread_items SET status=?3 WHERE thread_id=?1 AND id=?2
              AND kind='approval' AND status='open' AND EXISTS(SELECT 1 FROM threads
              WHERE id=?1 AND manual_resume=0)",
                params![thread, id, status]
            )? == 1,
            "That request isn't open any more"
        );
        if allow && remember {
            if let Some(cmd) =
                command.filter(|c| !c.is_empty() && !c.contains([',', '\n', '(', ')']))
            {
                let raw: String = tx.query_row(
                    "SELECT extra_allow FROM threads WHERE id=?1 AND backend='claude'",
                    [thread],
                    |r| r.get(0),
                )?;
                let mut rules: Vec<String> = serde_json::from_str(&raw)?;
                let rule = format!("Bash({cmd})");
                if !rules.contains(&rule) {
                    rules.push(rule);
                    tx.execute(
                        "UPDATE threads SET extra_allow=?2 WHERE id=?1",
                        params![thread, serde_json::to_string(&rules)?],
                    )?;
                }
            }
        }
        tx.commit()?;
        drop(c);
        self.item(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_or_interrupted_click_never_persists_a_permission() {
        let s = Store::in_memory().unwrap();
        let p = s
            .create_project(&crate::store::ProjectInput {
                name: "Demo".into(),
                short: "dm".into(),
                ..Default::default()
            })
            .unwrap();
        let make = |title| {
            s.create_thread(
                &p.id,
                title,
                title,
                "claude",
                "a",
                None,
                "read_only",
                "user",
            )
            .unwrap()
            .id
        };
        let t = make("Task");
        let other = make("Sibling");
        let card = || {
            s.add_item(&t, "approval", "Bash", "Run?", None, Some("open"), None)
                .unwrap()
                .id
        };
        let (dead, live) = (card(), card());
        s.require_open_request(&t, &dead).unwrap();
        assert!(s.expire_request(&other, &dead).unwrap().is_none());
        assert!(s.expire_request(&t, &dead).unwrap().is_some());
        assert!(s.expire_request(&t, &dead).unwrap().is_none());
        assert!(s.require_open_request(&t, &dead).is_err());
        assert!(s
            .finish_request(&t, &dead, true, true, Some("stale"))
            .is_err());
        s.set_delivery_paused(&t, true).unwrap();
        assert!(s
            .finish_request(&t, &live, true, true, Some("paused"))
            .is_err());
        assert!(s.thread(&t).unwrap().extra_allow.is_empty());
        s.set_delivery_paused(&t, false).unwrap();
        s.require_open_request(&t, &live).unwrap();
        s.finish_request(&t, &live, true, true, Some("current"))
            .unwrap();
        assert!(s
            .finish_request(&t, &live, true, true, Some("duplicate"))
            .is_err());
        assert_eq!(s.thread(&t).unwrap().extra_allow, ["Bash(current)"]);
    }
}
