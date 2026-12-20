//! Private, caller-owned T200 catalog passes. No scanning or persistence.
//! Keep the last completed cursor while preparing the requested profiles.
//! A page owns only keys and cursor data, never the states seen at planning.

use super::{bridge::MAX_PROJECTS, discovery, DiscoveryReplay, Project, Refresh};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub enum Availability {
    Active,
    Inactive,
    Offline,
}

pub struct Row<'a> {
    pub project: &'a Project<'a>,
    pub replay: DiscoveryReplay<'a>,
    pub availability: Availability,
}

#[derive(Clone)]
pub struct Cursor {
    members: Vec<String>,
    token: Value,
}

pub struct Page {
    start: Cursor,
    requests: Vec<String>,
    visited: usize,
    next: Value,
}

pub struct Progress {
    pub changed: Vec<String>,
    pub next: Option<Cursor>,
}

/// Start with None. Reordering rows is harmless. Adding, removing or replacing
/// a key restarts the pass. T200 counts all visited projects against its cap
/// of 16, including offline, inactive, current and rollback-held projects.
pub fn page(rows: &[Row<'_>], cursor: Option<&Cursor>) -> Option<Page> {
    if rows.len() > MAX_PROJECTS {
        return None;
    }
    let mut ordered = BTreeMap::new();
    for row in rows {
        let key = row.project.key;
        let event = match row.availability {
            Availability::Active => Refresh::Catalog,
            Availability::Inactive => Refresh::Inactive,
            Availability::Offline => Refresh::Offline,
        };
        if row.replay.key != key || ordered.insert(key, (row.replay.state(), event)).is_some() {
            return None;
        }
    }
    let members: Vec<_> = ordered.keys().map(|&k| k.to_owned()).collect();
    let token = cursor
        .filter(|c| c.members == members)
        .map_or(Value::Null, |c| c.token.clone());
    let entries: Vec<_> = ordered.into_values().collect();
    let mut result = discovery::refresh_page(&entries, &token, usize::MAX);
    let decisions = result["decisions"].as_array()?;
    let mut requests = Vec::new();
    for decision in decisions {
        if decision["action"] == "discover" {
            let index = usize::try_from(decision["index"].as_u64()?).ok()?;
            requests.push(members.get(index)?.clone());
        }
    }
    Some(Page {
        start: Cursor { members, token },
        requests,
        visited: decisions.len(),
        next: result["next"].take(),
    })
}

impl Page {
    pub fn requests(&self) -> &[String] {
        &self.requests
    }

    pub fn visited(&self) -> usize {
        self.visited
    }

    /// Supply a result for each still-needed request, keyed by project. Use a
    /// null result for failed discovery. Recheck against the latest replays
    /// and eligibility so edits, concurrent upgrades and rollback holds win.
    /// None leaves all rows untouched. Replan with the last completed cursor.
    pub fn finish(&self, rows: &mut [Row<'_>], profiles: &[(&str, &Value)]) -> Option<Progress> {
        if profiles.len() > self.requests.len() {
            return None;
        }
        let mut supplied = BTreeMap::new();
        for &(key, profile) in profiles {
            if !self.requests.iter().any(|k| k == key) || supplied.insert(key, profile).is_some() {
                return None;
            }
        }
        let latest = page(rows, Some(&self.start))?;
        if latest.start.members != self.start.members {
            return None;
        }
        let mut pending = BTreeMap::new();
        for row in rows {
            let key = row.project.key;
            if self.requests.iter().any(|k| k == key) && latest.requests.iter().any(|k| k == key) {
                pending.insert(key, (row, *supplied.get(key)?));
            }
        }
        // Membership and result coverage were checked before any mutation.
        let mut changed = Vec::new();
        for (key, (row, profile)) in pending {
            if row
                .replay
                .observe(row.project, Refresh::Active(Some(profile)))
            {
                changed.push(key.to_owned());
            }
        }
        Some(Progress {
            changed,
            next: (!latest.next.is_null()).then_some(Cursor {
                members: latest.start.members,
                token: latest.next,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(key: &str) -> Project<'_> {
        Project {
            key,
            ..Default::default()
        }
    }

    fn row<'a>(project: &'a Project<'a>) -> Row<'a> {
        Row {
            project,
            replay: DiscoveryReplay::new(project, &Value::Null).unwrap(),
            availability: Availability::Active,
        }
    }

    fn profile(digit: &str) -> Value {
        json!({
            "version": 1, "catalog_version": discovery::CATALOG_VERSION,
            "fingerprint": digit.repeat(64), "complete": true
        })
    }

    #[test]
    fn skips_count_toward_the_page_and_membership_changes_restart_it() {
        let keys: Vec<_> = (0..18).map(|i| format!("p{i:02}")).collect();
        let projects: Vec<_> = keys.iter().map(|k| project(k)).collect();
        let mut rows: Vec<_> = projects.iter().map(row).collect();
        rows[0].availability = Availability::Inactive;
        rows[1].availability = Availability::Offline;
        let current = profile("a");
        for r in &mut rows[2..16] {
            assert!(r.replay.observe(r.project, Refresh::Active(Some(&current))));
        }
        rows.reverse();
        let first = page(&rows, None).unwrap();
        assert_eq!(first.visited(), 16);
        assert!(first.requests().is_empty());
        let cursor = first.finish(&mut rows, &[]).unwrap().next.unwrap();
        rows.reverse();
        let last = page(&rows, Some(&cursor)).unwrap();
        assert_eq!(last.visited(), 2);
        assert_eq!(last.requests(), ["p16", "p17"]);
        let results = [("p17", &current), ("p16", &current)];
        assert!(last.finish(&mut rows[..17], &results).is_none());
        assert!(rows[16].replay.state().is_null());
        let restarted = page(&rows[1..], Some(&cursor)).unwrap();
        assert_eq!(restarted.visited(), 16);
        assert_eq!(restarted.requests(), ["p16"]);
        let done = last.finish(&mut rows, &results).unwrap();
        assert!(done.next.is_none());
        assert_eq!(done.changed, ["p16", "p17"]);
        assert!(last.finish(&mut rows, &results).unwrap().changed.is_empty());
        rows[0].availability = Availability::Active;
        assert_eq!(page(&rows, None).unwrap().requests(), ["p00"]);
    }

    #[test]
    fn recheck_latest_overrides_availability_and_concurrent_upgrades() {
        let projects = ["a", "b", "c"].map(project);
        let mut rows = projects.each_ref().map(row);
        let mut legacy = profile("a");
        legacy.as_object_mut().unwrap().remove("catalog_version");
        let mut saved = json!({"profile":legacy, "overrides":{"build":"before"}});
        rows[0].replay = DiscoveryReplay::new(&projects[0], &saved).unwrap();
        let plan = page(&rows, None).unwrap();
        assert_eq!(plan.requests(), ["a", "b", "c"]);

        saved["overrides"]["build"] = json!("edited");
        rows[0].replay = DiscoveryReplay::new(&projects[0], &saved).unwrap();
        rows[1].availability = Availability::Offline;
        let concurrent = profile("c");
        assert!(rows[2]
            .replay
            .observe(&projects[2], Refresh::Active(Some(&concurrent))));
        let current = profile("a");
        let supplied = [("a", &current), ("b", &current), ("c", &current)];
        rows.reverse();
        assert_eq!(plan.finish(&mut rows, &supplied).unwrap().changed, ["a"]);
        assert_eq!(rows[0].replay.state()["profile"], concurrent);
        assert!(rows[1].replay.state().is_null());
        let updated = rows[2].replay.state();
        assert_eq!(updated["overrides"], saved["overrides"]);
        assert_eq!(updated["profile"], current);
        assert_eq!(updated["previous"], legacy);
        assert!(rows[2].replay.observe(&projects[0], Refresh::Rollback));
        assert!(plan
            .finish(&mut rows, &supplied)
            .unwrap()
            .changed
            .is_empty());
        assert_eq!(rows[2].replay.state()["profile"], legacy);
        assert!(page(&rows, None).unwrap().requests().is_empty());
    }

    #[test]
    fn invalid_joins_and_partial_results_cannot_apply_a_partial_page() {
        let projects = ["a", "b"].map(project);
        assert!(page(&[row(&projects[0]), row(&projects[0])], None).is_none());
        let mut rows = projects.each_ref().map(row);
        let plan = page(&rows, None).unwrap();
        let candidate = profile("b");
        let a = ("a", &candidate);
        assert!(plan.finish(&mut rows, &[a, a]).is_none());
        assert!(plan.finish(&mut rows, &[a]).is_none());
        assert!(plan.finish(&mut rows, &[a, ("x", &candidate)]).is_none());
        rows[0].replay = DiscoveryReplay::new(&projects[1], &Value::Null).unwrap();
        assert!(page(&rows, None).is_none());
        assert!(rows.iter().all(|r| r.replay.state().is_null()));
    }
}
