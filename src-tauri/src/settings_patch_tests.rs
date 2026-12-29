use super::*;
use crate::mcp::{tools, Grant, Owner};
use crate::projects::worker::{Cmd, Registration};
use crate::store::{ProjectInput, Store};
use serde_json::json;
use std::sync::{mpsc, Arc};
use std::time::Duration;

struct Home {
    st: Arc<AppState>,
    _dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::under(dir.path());
        paths.ensure().unwrap();
        let settings = Settings { auto_approve: "all".into(), max_workers: 3, ..Default::default() };
        settings.save(&paths.settings_file()).unwrap();
        Home { st: Arc::new(AppState::new(paths, Store::in_memory().unwrap(), settings)), _dir: dir }
    }
    /// The settings, which must be the same in memory and in the file.
    fn now(&self) -> Settings {
        let memory = self.st.settings();
        assert_eq!(Settings::load(&self.st.paths.settings_file()).unwrap(), memory);
        memory
    }
    fn json(&self) -> Json {
        to_json(&self.now()).unwrap()
    }
    fn set(&self, change: impl FnOnce(&mut Settings)) {
        update(&self.st, |s| { change(s); Ok(()) }).unwrap();
    }
    fn patch(&self, expected: Value, changes: Value) -> Result<PatchAnswer> {
        patch(&self.st, &obj(expected), &obj(changes))
    }
    /// No file can be written from here on.
    fn break_saving(&self) {
        std::fs::create_dir(self.st.paths.settings_file().with_extension("toml.tmp")).unwrap();
    }
    fn project(&self) -> String {
        self.st.store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), instructions: String::new(), repo_path: None, base_branch: None, github_repo: None, coordinator_backend: None, coordinator_account_id: None, default_worker_accounts: vec![], worker_tools: Default::default(), coordinator_prompt: String::new(), coordinator_rules: String::new(), reviewer_account_id: None, both_reply: false, board: None }).unwrap().id
    }
    fn coordinator(&self) -> Grant {
        let p = self.project();
        let c = self.st.store.create_thread_kind(&p, "Coordinator", "-", "claude", "a", None, "read_only", "user", "coordinator").unwrap();
        Grant { owner: Owner::Coordinator, project_id: p, thread_id: c.id }
    }
    /// A running worker whose request waits for the user, and what Council tells that worker.
    async fn waiting(&self) -> tokio::sync::mpsc::UnboundedReceiver<Cmd> {
        let t = self.st.store.create_thread(&self.project(), "task", "-", "claude", "a", None, "read_only", "user").unwrap();
        self.st.store.add_item(&t.id, "approval", "Bash", "rm -r x", None, Some("open"), None).unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.st.workers.lock().await.insert(t.id, Registration::fixture(t.generation, tx));
        rx
    }
    /// `change_settings` with `args`; `meanwhile` happens while its card waits, then the user answers.
    async fn draft(&self, args: Value, answer: &str, meanwhile: impl FnOnce(&Home)) -> Result<String> {
        let g = self.coordinator();
        let (st, grant) = (self.st.clone(), g.clone());
        let call = tokio::spawn(async move { tools::call(&st, &grant, "change_settings", &args).await });
        let mut card = None;
        for _ in 0..500 {
            card = self.st.store.decisions(&g.project_id).unwrap().into_iter().find(|d| d.answer.is_none());
            if card.is_some() { break }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        meanwhile(self);
        crate::projects::coordinator::answer_decision(self.st.clone(), self.st.sink(), &card.expect("no card").id, answer).await.unwrap();
        call.await.unwrap()
    }
}

fn obj(v: Value) -> Json {
    serde_json::from_value(v).unwrap()
}

fn with(form: &Json, changes: Value) -> Json {
    let mut form = form.clone();
    form.extend(obj(changes));
    form
}

#[test]
fn a_patch_changes_only_the_appearance_it_names() {
    let h = Home::new();
    let before = h.now();
    let record = json!({"version": 1, "preset": "open", "projects": {"p1": {"theme": "navy"}}});
    let changes = json!({"theme": "driftwood", "theme_light": "linen-cream", "theme_dark": "ink", "font": "lexend", "text_size": 17, "ui_zoom": 110, "ui_preferences": record});
    let expected = json!({"theme": "system", "theme_light": "paper", "theme_dark": "navy", "font": "inter", "text_size": 15, "ui_zoom": 100, "ui_preferences": {}});
    let answer = h.patch(expected, changes.clone()).unwrap();
    assert!(answer.applied);
    assert_eq!(answer.settings, h.now());
    let mut wanted = to_json(&before).unwrap();
    wanted.extend(obj(changes));
    assert_eq!(h.json(), wanted);
    // What the front end gets.
    let sent = serde_json::to_value(&answer).unwrap();
    assert_eq!(sent.as_object().unwrap().keys().collect::<Vec<_>>(), ["applied", "settings"]);
}

#[test]
fn a_patch_refuses_other_settings_and_uneven_keys() {
    let h = Home::new();
    let before = h.json();
    for (expected, changes) in [
        (json!({}), json!({})),
        (json!({}), json!({"theme": "navy"})),
        (json!({"theme": "system"}), json!({})),
        (json!({"theme": "system"}), json!({"theme_dark": "ink"})),
        (json!({"theme": "system", "font": "inter"}), json!({"theme": "navy"})),
        (json!({"theme": "system"}), json!({"theme": "navy", "font": "lexend"})),
        (json!({"theme": "system", "auto_approve": "all"}), json!({"theme": "navy"})),
        (json!({"accent": null}), json!({"accent": "pine"})),
    ] {
        assert!(h.patch(expected.clone(), changes.clone()).is_err(), "{expected} {changes}");
    }
    // Every setting that isn't appearance, also beside one that is.
    let mut others = 0;
    for (key, value) in before.iter().filter(|(k, _)| !APPEARANCE.contains(&k.as_str())) {
        for extra in [json!({}), json!({"theme": "system"})] {
            let sent = Value::Object(with(&obj(extra), json!({key.as_str(): value})));
            assert!(h.patch(sent.clone(), sent).unwrap_err().to_string().contains("isn't an appearance setting"), "{key}");
        }
        others += 1;
    }
    assert!(others > 40, "{others}");
    // Values that can't be kept.
    for (key, old, new) in [
        ("theme", json!("system"), json!(null)), ("theme", json!("system"), json!("../x")), ("text_size", json!(15), json!(99)), ("text_size", json!(15), json!("16")),
        ("ui_zoom", json!(100), json!(5)), ("ui_preferences", json!({}), json!({"a": null})), ("ui_preferences", json!({}), json!([])), ("ui_preferences", json!({}), json!({"n": 1e300})),
    ] {
        assert!(h.patch(json!({key: old}), json!({key: new})).is_err(), "{key} {new}");
    }
    assert_eq!(h.json(), before);
}

#[test]
fn an_outdated_patch_changes_nothing_and_answers_with_the_current_settings() {
    let h = Home::new();
    h.set(|s| { s.theme = "ink".into(); s.auto_approve = "off".into(); s.max_workers = 1 });
    let before = h.json();
    // One outdated value is enough.
    let answer = h.patch(json!({"theme": "system", "font": "inter"}), json!({"theme": "navy", "font": "lexend"})).unwrap();
    assert!(!answer.applied);
    assert_eq!((to_json(&answer.settings).unwrap(), h.json()), (before.clone(), before));
}

#[test]
fn values_are_compared_as_json() {
    let h = Home::new();
    let record: toml::Table = toml::from_str("version = 1\nwhole = 2.0\nlist = [1, 2.5]\n[projects.a]\ntheme = \"ink\"\nweight = 500\n").unwrap();
    h.set(|s| s.ui_preferences = record);
    // Other key order, and 2 for 2.0, as JavaScript sends it.
    let expected: Value = serde_json::from_str(r#"{"ui_preferences": {"projects": {"a": {"weight": 500, "theme": "ink"}}, "list": [1, 2.5], "whole": 2, "version": 1}}"#).unwrap();
    for wrong in [json!({"version": 1}), json!(null), json!("x")] {
        assert!(!h.patch(json!({"ui_preferences": wrong}), json!({"ui_preferences": {}})).unwrap().applied);
    }
    assert!(h.patch(expected, json!({"ui_preferences": {"version": 1}})).unwrap().applied);
    assert_eq!(h.json()["ui_preferences"], json!({"version": 1}));
    // Fractions as JavaScript prints them. Reading them here can change the last digit.
    let fractions: Vec<f64> = (1..500).map(|i| f64::from(i) / 7e3).collect();
    let text = format!("[{}]", fractions.iter().map(f64::to_string).collect::<Vec<_>>().join(","));
    h.set(|s| { s.ui_preferences.insert("f".into(), fractions.into()); });
    let expected = json!({"ui_preferences": {"version": 1, "f": serde_json::from_str::<Value>(&text).unwrap()}});
    assert!(h.patch(expected, json!({"ui_preferences": {}})).unwrap().applied);
    assert!(!same(&json!([1, 2]), &json!([2, 1])) && !same(&json!(1), &json!("1")) && !same(&json!({"a": 1}), &json!({"b": 1})));
}

/// Another save is between reading and writing when the patch arrives, and the reverse.
#[test]
fn saves_wait_for_each_other_instead_of_undoing_each_other() {
    type Job = fn(&AppState) -> Result<()>;
    let limits: Job = |st| update(st, |s| { s.auto_approve = "off".into(); s.max_workers = 1; Ok(()) }).map(|_| ());
    let theme: Job = |st| {
        anyhow::ensure!(patch(st, &obj(json!({"theme": "system"})), &obj(json!({"theme": "ink"})))?.applied);
        Ok(())
    };
    let form: Job = |st| {
        let base = to_json(&Settings { auto_approve: "all".into(), ..Default::default() })?;
        save_edits(st, with(&base, json!({"user_name": "Ada"})), Some(&base)).map(|_| ())
    };
    for later in [limits, theme, form] {
        let h = Home::new();
        let (inside, started) = mpsc::channel();
        let (finish, wait) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                update(&h.st, move |s| {
                    inside.send(()).unwrap();
                    wait.recv().unwrap();
                    s.github_confirm_writes = true;
                    Ok(())
                })
                .unwrap();
            });
            started.recv().unwrap();
            let second = scope.spawn(|| later(&h.st).unwrap());
            std::thread::sleep(Duration::from_millis(50));
            assert!(!second.is_finished(), "it didn't wait");
            finish.send(()).unwrap();
            first.join().unwrap();
            second.join().unwrap();
        });
        let s = h.now();
        assert!(s.github_confirm_writes);
        assert!(s.max_workers == 1 || s.theme == "ink" || s.user_name == "Ada");
    }
}

#[test]
fn many_writers_at_once_lose_nothing() {
    let h = Home::new();
    let opened = h.json();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for i in 0..60 {
                // As the front end does: again on the current settings when outdated.
                let mut now = h.st.settings();
                while { let a = h.patch(json!({"text_size": now.text_size}), json!({"text_size": 12 + i % 11})).unwrap(); now = a.settings; !a.applied } {}
            }
        });
        scope.spawn(|| for n in 1..=60 { h.set(|s| { s.max_workers = n; s.auto_approve = if n == 60 { "off" } else { "reads" }.into() }) });
        // A form that has been open since before all of that.
        scope.spawn(|| for i in 0..60 {
            let base = with(&opened, json!({"user_name": h.st.settings().user_name}));
            save_edits(&h.st, with(&base, json!({"user_name": format!("n{i}")})), Some(&base)).unwrap();
        });
        scope.spawn(|| for i in 0..60 { h.set(|s| s.allowed_sites.push(format!("s{i}.example.com"))) });
    });
    let s = h.now();
    assert_eq!((s.max_workers, s.auto_approve.as_str(), s.text_size, s.user_name.as_str(), s.allowed_sites.len()), (60, "off", 12 + 59 % 11, "n59", 60));
}

#[test]
fn an_old_form_doesnt_bring_back_approvals_or_limits() {
    let h = Home::new();
    let base = h.json();
    h.set(|s| { s.auto_approve = "off".into(); s.max_workers = 1; s.allowed_sites = vec!["example.com".into()]; s.theme = "ink".into() });
    let (before, after) = save_edits(&h.st, with(&base, json!({"user_name": "Ada", "worker_rules": "Test."})), Some(&base)).unwrap();
    assert_eq!(after, Settings { user_name: "Ada".into(), worker_rules: "Test.".into(), ..before.clone() });
    assert_eq!(h.now(), after);
    // Not a switch to Everything, so nothing waiting gets approved (see commands::settings_set).
    assert_eq!((before.auto_approve.as_str(), after.auto_approve.as_str()), ("off", "off"));

    // Edited here and changed there: nothing is saved, not even the other edit.
    let e = save_edits(&h.st, with(&base, json!({"reviewer_rules": "Read.", "max_workers": 9})), Some(&base)).unwrap_err().to_string();
    assert!(e.contains("max workers") && !e.contains("reviewer rules"), "{e}");
    assert_eq!(h.now(), after);
    // Edited to what it already is.
    save_edits(&h.st, with(&base, json!({"max_workers": 1})), Some(&base)).unwrap();
    assert_eq!(h.now(), after);
    // On the current settings every choice can be made again.
    let base = h.json();
    let (_, s) = save_edits(&h.st, with(&base, json!({"max_workers": 9, "auto_approve": "all", "allowed_sites": []})), Some(&base)).unwrap();
    assert_eq!((s.max_workers, s.auto_approve.as_str(), s.allowed_sites.len()), (9, "all", 0));
    // A base without the key can't vouch for it.
    let mut partial = base.clone();
    partial.remove("max_workers");
    assert!(save_edits(&h.st, with(&base, json!({"max_workers": 2})), Some(&partial)).is_err());
}

#[test]
fn a_window_without_a_base_keeps_working_but_cant_change_permissions_or_limits() {
    let h = Home::new();
    let old = h.json();
    save_edits(&h.st, with(&old, json!({"user_name": "Ada", "theme": "navy"})), None).unwrap();
    assert_eq!((h.now().user_name.as_str(), h.now().theme.as_str()), ("Ada", "navy"));
    h.set(|s| { s.auto_approve = "off".into(); s.max_workers = 1 });
    let before = h.now();
    let e = save_edits(&h.st, with(&old, json!({"user_name": "Eve"})), None).unwrap_err().to_string();
    assert!(e.contains("auto approve") && e.contains("max workers") && e.contains("Reload"), "{e}");
    assert_eq!(h.now(), before);
    // From before a setting existed, or with one this version doesn't know: both keep what is there.
    h.set(|s| s.cloud_task_limit = 5);
    save_edits(&h.st, obj(json!({"user_name": "Eve", "from_the_future": 1})), None).unwrap();
    assert_eq!(h.now(), Settings { user_name: "Eve".into(), cloud_task_limit: 5, ..before });
}

#[test]
fn a_form_cant_change_what_has_its_own_command() {
    let h = Home::new();
    let record: toml::Table = toml::from_str("version = 99\n[projects.p]\ntheme = \"ink\"\n").unwrap();
    h.set(|s| { s.ui_preferences = record; s.device_name = "desk".into() });
    let base = h.json();
    let sent = json!({"remote_enabled": true, "remote_port": 1, "remote_public_host": "x.example.com", "backup_repo": "a/b", "backup_hours": 1, "backup_media": false, "sync": true,
        "device_name": "x", "devices": [{"name": "x", "host": "x"}], "ui_preferences": {}, "settings_version": 0});
    assert_eq!(sent.as_object().unwrap().keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>(), KEPT.into());
    for base in [Some(&base), None] {
        save_edits(&h.st, with(&h.json(), sent.clone()), base).unwrap();
        assert_eq!(h.json(), *base.unwrap_or(&h.json()));
    }
    assert_eq!(h.now().device_name, "desk");
    // Checks of the whole form stay.
    for bad in [json!({"command_allowlist": ["git push"]}), json!({"max_workers": 0}), json!({"max_workers": null}), json!({"claude_path": "/nonexistent/claude"})] {
        assert!(save_edits(&h.st, with(&base, bad.clone()), Some(&base)).is_err(), "{bad}");
    }
    let (_, s) = save_edits(&h.st, with(&base, json!({"command_allowlist": [" make test "]})), Some(&base)).unwrap();
    assert_eq!(s.command_allowlist, ["make test"]);
}

#[test]
fn a_failed_write_changes_nothing() {
    let h = Home::new();
    let before = h.json();
    h.break_saving();
    assert!(h.patch(json!({"theme": "system"}), json!({"theme": "ink"})).is_err());
    assert!(save_edits(&h.st, with(&before, json!({"max_workers": 5})), Some(&before)).is_err());
    assert!(update(&h.st, |s| { s.auto_approve = "off".into(); Ok(()) }).is_err());
    assert_eq!(h.json(), before);
    // It works again as soon as the disk does.
    std::fs::remove_dir(h.st.paths.settings_file().with_extension("toml.tmp")).unwrap();
    assert!(h.patch(json!({"theme": "system"}), json!({"theme": "ink"})).unwrap().applied);
    assert_eq!(h.now().theme, "ink");
}

#[test]
fn a_patch_has_no_side_effects() {
    let h = Home::new();
    let events = Arc::new(std::sync::Mutex::new(vec![]));
    let seen = events.clone();
    assert!(h.st.sink_cell.set(Arc::new(move |name: &str, _| seen.lock().unwrap().push(name.to_string()))).is_ok());
    h.set(|s| s.heartbeat_minutes = 0);
    let tables = || -> i64 { h.st.store.conn().query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0)).unwrap() };
    let handoffs = || h.st.store.handoffs.load(std::sync::atomic::Ordering::Acquire);
    let before = (tables(), handoffs());
    assert!(h.patch(json!({"theme": "system"}), json!({"theme": "ink"})).unwrap().applied);
    assert!(events.lock().unwrap().is_empty());
    assert_eq!((tables(), handoffs()), before);
}

#[test]
fn paired_devices_can_patch_but_get_nothing_new_besides() {
    // The generated file itself: the offline harness builds these tests without the remote module.
    let dispatch = include_str!("remote/dispatch.rs");
    let callable = |name: &str| dispatch.contains(&format!("\n        \"{name}\" => "));
    assert!(callable("preferences_patch") && callable("settings_set"));
    for desktop in ["remote_set", "backup_configure", "devices_set", "runners_patterns", "account_add", "signin_start", "signin_wait", "signin_cancel", "signin_terminal", "signin_check", "signin_save"] {
        assert!(!callable(desktop), "{desktop}");
    }
    // The arguments as a device sends them.
    assert!(dispatch.contains(r#"commands::preferences_patch(app.state(), arg(&a, "expected")?, arg(&a, "changes")?)"#));
    assert!(dispatch.contains(r#"commands::settings_set(app.state(), arg(&a, "settings")?, arg(&a, "base")?)"#));
}

#[tokio::test]
async fn an_approved_draft_keeps_what_changed_while_it_waited() {
    let h = Home::new();
    let out = h.draft(json!({"add_allowed_sites": ["example.com"], "claude_model": "opus"}), "Allow", |h| {
        h.set(|s| { s.auto_approve = "off".into(); s.max_workers = 1; s.allowed_sites = vec!["kept.example.org".into()] });
        assert!(h.patch(json!({"theme": "system"}), json!({"theme": "ink"})).unwrap().applied);
    }).await.unwrap();
    assert!(out.starts_with("Saved: "), "{out}");
    let s = h.now();
    assert_eq!((s.auto_approve.as_str(), s.max_workers, s.theme.as_str(), s.claude_model.as_str()), ("off", 1, "ink", "opus"));
    assert_eq!(s.allowed_sites, ["kept.example.org", "example.com"]);
}

#[tokio::test]
async fn an_approved_draft_isnt_applied_to_other_values_than_the_user_read() {
    let h = Home::new();
    // The card said 3 → 8. The user has lowered it to 1 since.
    let e = h.draft(json!({"max_workers": 8, "claude_model": "opus"}), "Allow", |h| h.set(|s| s.max_workers = 1)).await.unwrap_err();
    assert!(e.to_string().contains("changed while the user was deciding"), "{e}");
    assert_eq!((h.now().max_workers, h.now().claude_model.as_str()), (1, ""));
}

#[tokio::test]
async fn a_declined_or_unsaved_draft_changes_nothing() {
    let h = Home::new();
    let before = h.json();
    assert!(h.draft(json!({"max_workers": 8}), "Deny", |_| {}).await.unwrap_err().to_string().contains("declined"));
    assert_eq!(h.json(), before);
    assert!(h.draft(json!({"max_workers": 8}), "Allow", Home::break_saving).await.is_err());
    assert_eq!(h.json(), before);
}

/// What the Settings page really sent in Settings.save.mounted.test.ts, on the real settings. It also shows that the
/// preview those tests run on answers as this does.
#[tokio::test]
async fn what_the_settings_page_sends_is_saved_as_its_tests_expect() {
    let all: Json = serde_json::from_str(include_str!("settings_form_payloads.json")).unwrap();
    assert_eq!(all.keys().collect::<Vec<_>>(), ["A", "B", "C", "D", "edited lists"]);
    for (name, steps) in &all {
        let steps = steps.as_array().unwrap();
        let h = Home::new();
        let opened = steps.iter().find_map(|s| s.get("base")).unwrap();
        h.set(|s| *s = from_json(to_json(s).unwrap(), obj(opened.clone())).unwrap());
        let mut told = h.waiting().await;
        for step in steps {
            if let Some(changes) = step.get("elsewhere") {
                h.set(|s| *s = from_json(to_json(s).unwrap(), obj(changes.clone())).unwrap());
                continue;
            }
            let before = h.json();
            let saved = save_form(&h.st, obj(step["settings"].clone()), Some(&obj(step["base"].clone())));
            assert_eq!(json!(saved.is_ok()), step["saved"], "{name}: {:?}", saved.err());
            let now = h.json();
            for (key, value) in step["then"].as_object().unwrap() {
                assert_eq!(&now[key], value, "{name}: {key}");
            }
            assert!(step["saved"] == true || now == before, "{name}");
        }
        // No save switched to Everything, so the waiting request still waits for the user.
        assert!(tokio::time::timeout(Duration::from_millis(200), told.recv()).await.is_err(), "{name} answered a request");
        assert_eq!(h.st.store.open_approvals().unwrap().len(), 1, "{name}");
    }
}

#[tokio::test]
async fn only_a_deliberate_switch_to_everything_answers_waiting_requests() {
    let h = Home::new();
    h.set(|s| s.auto_approve = "off".into());
    let mut told = h.waiting().await;
    let base = h.json();
    // A form that still shows Everything from before.
    let old = with(&base, json!({"auto_approve": "all"}));
    save_form(&h.st, with(&old, json!({"user_name": "Ada"})), Some(&old)).unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(200), told.recv()).await.is_err());
    save_form(&h.st, old, Some(&base)).unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(5), told.recv()).await.unwrap();
    assert!(matches!(answer, Some(Cmd::Answer { allow: true, remember: false, .. })));
}

#[tokio::test]
async fn waiting_requests_are_left_alone_once_everything_is_off_again() {
    let h = Home::new();
    let mut told = h.waiting().await;
    h.set(|s| s.auto_approve = "off".into());
    projects::approve_waiting(&h.st).await;
    assert!(told.try_recv().is_err());
    h.set(|s| s.auto_approve = "all".into());
    projects::approve_waiting(&h.st).await;
    assert!(matches!(told.try_recv(), Ok(Cmd::Answer { allow: true, .. })));
}

#[test]
fn lists_that_werent_edited_stay_exactly_as_they_are() {
    let h = Home::new();
    let sites = ["www.example.com"].map(String::from).to_vec();
    let commands = [" make test ", "cargo  test"].map(String::from).to_vec();
    h.set(|s| (s.allowed_sites, s.command_allowlist) = (sites.clone(), commands.clone()));
    let base = h.json();
    for base in [Some(&base), None] {
        save_edits(&h.st, with(&h.json(), json!({"user_name": if base.is_some() { "Ada" } else { "Eve" }})), base).unwrap();
        assert_eq!((h.now().allowed_sites, h.now().command_allowlist), (sites.clone(), commands.clone()));
    }
    // Another window adds an entry to each.
    h.set(|s| { s.allowed_sites.push("example.org".into()); s.command_allowlist.push(" npm test ".into()) });
    save_edits(&h.st, with(&base, json!({"reviewer_rules": "Read."})), Some(&base)).unwrap();
    assert_eq!((h.now().allowed_sites.len(), h.now().command_allowlist), (2, vec![" make test ".into(), "cargo  test".into(), " npm test ".to_string()]));
    let now = h.json();
    save_edits(&h.st, with(&now, json!({"command_allowlist": [" make test "]})), Some(&now)).unwrap();
    assert_eq!(h.now().command_allowlist, ["make test"]);
}
