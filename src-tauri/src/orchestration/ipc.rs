//! The desktop handlers pass only the caller's input object and Council state.
use super::*;
use crate::state::AppState;

// New-worker pickers send the effective destination explicitly. A project
// policy preview without a toggle uses the persisted Codex worker default.
// Seats and existing workers never inherit a new-worker default.
fn destination(st: &AppState, mut input: Value) -> Result<Value> {
    if let Some(cloud) = input.get("cloud") {
        ensure!(cloud.is_boolean(), "Expected boolean cloud");
    }
    if input["scope"] == "project" {
        if input["task"]["visual"] == true {
            input["cloud"] = json!(false);
        } else if input.get("cloud").is_none() {
            let project = st
                .store
                .project(input["project_id"].as_str().context("Missing project")?)?;
            input["cloud"] = json!(
                (if input["provider"]=="claude" {project.worker_tools.claude_cloud_default} else {project.worker_tools.cloud_default})
                    && project
                        .github_repo
                        .is_some_and(|repo| !repo.trim().is_empty())
            );
        }
    } else if input["scope"] == "agent" {
        let id = input["thread_id"].as_str().context("Missing agent")?;
        input["cloud"] = json!(st.store.thread(id).is_ok_and(|t| t.cloud));
    }
    Ok(input)
}

pub fn get_state(st: &AppState, input: Value) -> Result<Value> {
    get(&st.store, &destination(st, input)?)
}

pub fn set_state(st: &AppState, input: Value) -> Result<Value> {
    save(&st.store, &destination(st, input)?)
}

pub fn preview_state(st: &AppState, input: Value) -> Result<Value> {
    preview(&st.store, &st.settings(), &destination(st, input)?)
}

/// Artifact pop-outs share the app's invoke handler, so check the calling
/// window here. Only the project ID comes from the caller.
pub fn migration_preview_state(st: &AppState, window: &str, project_id: &str) -> Result<Value> {
    ensure!(window == "main", "Migration preview is only available in the main window");
    migration_preview::preview(st, project_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_preview_is_main_window_only_and_read_only() -> Result<()> {
        let store = Store::in_memory()?;
        let p = store.create_project(&crate::store::ProjectInput {
            name: "Offline".into(),
            short: "of".into(),
            ..Default::default()
        })?;
        let root = std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = AppState::new(crate::paths::Paths::under(root), store, Settings::default());
        st.store.conn().execute_batch("PRAGMA query_only = ON")?;
        let before = st.store.change_count();
        for window in ["popout-0123456789ab", "", "main2"] {
            assert!(migration_preview_state(&st, window, &p.id).is_err());
        }
        let report = migration_preview_state(&st, "main", &p.id)?;
        assert_eq!(report["status"], "preview");
        assert_eq!(report["project_id"], p.id);
        assert_eq!(migration_preview_state(&st, "main", "gone")?["status"], "unknown");
        assert_eq!(before, st.store.change_count());
        Ok(())
    }
}
