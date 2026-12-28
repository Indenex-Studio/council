//! Every change to the saved settings while Council runs. Each one holds the settings' write lock from
//! reading them until the file and then memory are replaced, so none can undo what another just changed.
//! What a window sends may be based on an old copy: see `patch` and `save_edits`.
//! docs/ui131-settings-patch.md describes both.

use crate::projects;
use crate::settings::Settings;
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

pub type Json = serde_json::Map<String, Value>;

/// All that `patch` can change. Approvals, limits and the rest can't be sent through it.
pub const APPEARANCE: [&str; 7] = ["theme", "theme_light", "theme_dark", "font", "text_size", "ui_zoom", "ui_preferences"];

/// Never taken from `save_edits`, whatever it is sent: these have commands of their own (`remote_set`,
/// `backup_configure`, `devices_set`, `preferences_patch`), some of them desktop only.
const KEPT: [&str; 11] = [
    "remote_enabled", "remote_port", "remote_public_host", "backup_repo", "backup_hours", "backup_media", "sync", "device_name", "devices",
    "ui_preferences", "settings_version",
];

/// What a window from before `base` existed may still change. Everything else decides what may run, where
/// or how much, and such a window can't show that its copy isn't an old one.
const WITHOUT_BASE: [&str; 9] = ["theme", "theme_light", "theme_dark", "font", "text_size", "ui_zoom", "user_name", "notifications", "chunked_replies"];

/// `settings` are the current ones, whether or not the patch was applied.
#[derive(Debug, Serialize)]
pub struct PatchAnswer {
    pub applied: bool,
    pub settings: Settings,
}

/// Change the current settings in one step: validated, then saved, and only then used. After an error the
/// settings in memory are as they were. Returns the settings before and after. `change` runs under the
/// lock, so it must not read `st.settings` itself.
pub fn update(st: &AppState, change: impl FnOnce(&mut Settings) -> Result<()>) -> Result<(Settings, Settings)> {
    let mut current = st.settings.write().unwrap_or_else(|p| p.into_inner());
    let mut next = current.clone();
    change(&mut next)?;
    next.validate()?;
    next.save(&st.paths.settings_file())?;
    let before = std::mem::replace(&mut *current, next.clone());
    Ok((before, next))
}

/// Change only appearance, and only while every value is still the one the caller last read. It approves
/// nothing and starts nothing.
pub fn patch(st: &AppState, expected: &Json, changes: &Json) -> Result<PatchAnswer> {
    if let Some(key) = changes.keys().chain(expected.keys()).find(|k| !APPEARANCE.contains(&k.as_str())) {
        bail!("{key:?} isn't an appearance setting");
    }
    if changes.is_empty() || changes.len() != expected.len() || !changes.keys().all(|k| expected.contains_key(k)) {
        bail!("An appearance change needs the last known value of exactly the settings it changes");
    }
    let mut stale = false;
    let done = update(st, |s| {
        let now = to_json(s)?;
        for (key, value) in expected {
            if !same(&as_received(&now[key])?, value) {
                stale = true;
                bail!("changed meanwhile");
            }
        }
        let wanted = from_json(now, changes.clone())?;
        (s.theme, s.theme_light, s.theme_dark) = (wanted.theme, wanted.theme_light, wanted.theme_dark);
        (s.font, s.text_size, s.ui_zoom, s.ui_preferences) = (wanted.font, wanted.text_size, wanted.ui_zoom, wanted.ui_preferences);
        Ok(())
    });
    match done {
        Ok((_, settings)) => Ok(PatchAnswer { applied: true, settings }),
        Err(_) if stale => Ok(PatchAnswer { applied: false, settings: st.settings() }),
        Err(e) => Err(e),
    }
}

/// Save a whole Settings form. Only what differs from `base`, the copy the form was opened with, counts as
/// edited; the rest stays as it is now, even where the form still shows an old value. When an edited value
/// was changed elsewhere meanwhile, nothing is saved. Returns the settings before and after.
pub fn save_edits(st: &AppState, sent: Json, base: Option<&Json>) -> Result<(Settings, Settings)> {
    update(st, |s| {
        let now = to_json(s)?;
        let mut edits = Json::new();
        let mut refused = vec![];
        for (key, value) in sent {
            // A key this version doesn't know is ignored, and one that is missing stays as it is.
            let Some(current) = now.get(&key) else { continue };
            if KEPT.contains(&key.as_str()) || same(&value, current) {
                continue;
            }
            let allowed = match base.map(|b| b.get(&key)) {
                Some(Some(was)) if same(was, &value) => continue,
                Some(was) => was.is_some_and(|was| same(was, current)),
                None => WITHOUT_BASE.contains(&key.as_str()),
            };
            if allowed {
                edits.insert(key, value);
            } else {
                refused.push(key.replace('_', " "));
            }
        }
        if !refused.is_empty() {
            let names = refused.join(", ");
            if base.is_some() {
                bail!("Nothing was saved, because these settings were changed elsewhere meanwhile: {names}. Discard your changes to see the current settings, then change them again");
            }
            bail!("Nothing was saved. This page is from an older Council and may show old values of: {names}. Reload it, then change them again");
        }
        let commands = edits.contains_key("command_allowlist");
        *s = from_json(now, edits)?;
        // A list that wasn't edited stays exactly as it is.
        if commands {
            s.command_allowlist = s.command_allowlist.iter().map(|c| c.trim().to_string()).collect();
        }
        for p in [&s.claude_path, &s.codex_path] {
            if !p.trim().is_empty() {
                crate::paths::validate_executable(p, &st.paths.home)?;
            }
        }
        Ok(())
    })
}

/// `save_edits`, and then what a changed setting has to start or stop.
pub fn save_form(st: &Arc<AppState>, sent: Json, base: Option<&Json>) -> Result<Settings> {
    let (before, after) = save_edits(st, sent, base)?;
    let notices = crate::optimization::notices::configure(&st.store, st.settings().heartbeat_minutes > 0);
    // Handoffs apply only to workers started from now on (or since they were last turned on).
    projects::autopilot::sync_enabled(st);
    // Just switched to "Everything": answer the requests already waiting too, unless it was turned off again.
    if after.auto_approve == "all" && before.auto_approve != "all" {
        let st = st.clone();
        tauri::async_runtime::spawn(async move {
            if st.settings().auto_approve == "all" {
                projects::approve_waiting(&st).await
            }
        });
    }
    notices.context("Your settings were saved, but worker notices couldn't be set up")?;
    Ok(after)
}

fn to_json(s: &Settings) -> Result<Json> {
    match serde_json::to_value(s)? {
        Value::Object(o) => Ok(o),
        _ => bail!("Council's settings could not be read"),
    }
}

fn from_json(mut now: Json, changes: Json) -> Result<Settings> {
    now.extend(changes);
    serde_json::from_value(Value::Object(now)).context("These settings can't be saved")
}

/// A value as it looks after a trip to the front end: reading a long fraction can change its last digit.
fn as_received(v: &Value) -> Result<Value> {
    Ok(serde_json::from_str(&v.to_string())?)
}

/// Equal as JavaScript sees it: the order of keys doesn't matter, and 1.0 is 1.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || (a.is_f64() || b.is_f64()) && a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}

#[cfg(test)]
#[path = "settings_patch_tests.rs"]
mod tests;
