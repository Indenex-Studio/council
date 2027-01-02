//! The only functions the front end can call. Every argument is checked here before use.

use crate::backends::{Account, BackendKind};
use crate::paths;
use crate::settings::Settings;
use crate::settings_patch;
use crate::setup;
use crate::signin;
use crate::chats;
use crate::state::Shared;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

type R<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
pub struct AppInfo {
    version: &'static str,
    data_dir: String,
    config_dir: String,
}

#[tauri::command]
pub fn app_info(st: State<'_, Shared>) -> AppInfo {
    AppInfo { version: env!("CARGO_PKG_VERSION"), data_dir: st.paths.data.display().to_string(), config_dir: st.paths.config.display().to_string() }
}

#[tauri::command]
pub fn settings_get(st: State<'_, Shared>) -> Settings {
    st.settings()
}

/// The Optimization page: every project, this computer and every account. Read-only, off the main
/// thread. It names projects, so only the main window may ask.
#[tauri::command]
pub async fn optimization_snapshot(window: tauri::WebviewWindow, st: State<'_, Shared>) -> R<crate::orchestration::overview::Overview> {
    if window.label() != "main" {
        return Err("Open Optimization in the main desktop window.".into());
    }
    let st = st.inner().clone();
    tauri::async_runtime::spawn_blocking(move || crate::orchestration::overview::read(&st)).await.map_err(err)?.map_err(err)
}

/// Save the Settings form. `base` is the copy it was opened with: only what differs from it is changed
/// (see settings_patch::save_form). Remote, backups, devices and the appearance record have their own commands.
#[tauri::command]
pub fn settings_set(st: State<'_, Shared>, settings: settings_patch::Json, base: Option<settings_patch::Json>) -> R<Settings> {
    settings_patch::save_form(&st, settings, base.as_ref()).map_err(err)
}

/// Change only appearance settings, and only if they still are as `expected` (see settings_patch::patch).
#[tauri::command]
pub fn preferences_patch(st: State<'_, Shared>, expected: settings_patch::Json, changes: settings_patch::Json) -> R<settings_patch::PatchAnswer> {
    settings_patch::patch(&st, &expected, &changes).map_err(err)
}

#[tauri::command]
pub fn accounts_list(st: State<'_, Shared>) -> R<Vec<Account>> {
    st.store.accounts().map_err(err)
}

#[derive(Deserialize)]
pub struct NewAccount {
    kind: String,
    name: String,
    /// Empty = the CLI's default folder.
    folder: String,
}

#[tauri::command]
pub fn account_add(st: State<'_, Shared>, account: NewAccount) -> R<Account> {
    let kind = BackendKind::parse(&account.kind).map_err(err)?;
    let folder = if account.folder.trim().is_empty() { None } else { Some(paths::validate_account_folder(&account.folder, &st.paths.home).map_err(err)?) };
    // `~/.claude` *is* the default; store it as default so the env var is unset (see cli-notes).
    let folder = folder.filter(|f| {
        let default = match kind {
            BackendKind::Claude => st.paths.home.join(".claude"),
            BackendKind::Codex => st.paths.home.join(".codex"),
        };
        f != &default
    });
    st.store.add_account(kind, &account.name, folder.as_deref()).map_err(err)
}

#[tauri::command]
pub fn account_rename(st: State<'_, Shared>, id: String, name: String) -> R<Account> {
    st.store.rename_account(&id, &name).map_err(err)
}

#[tauri::command]
pub fn account_remove(st: State<'_, Shared>, id: String) -> R<()> {
    st.store.remove_account(&id).map_err(err)
}

/// Starts the CLI's own sign-in for a new account, or for `account_id`. This computer only.
#[tauri::command]
pub async fn signin_start(st: State<'_, Shared>, attempt: String, kind: String, account_id: Option<String>) -> R<signin::Started> {
    let kind = BackendKind::parse(&kind).map_err(err)?;
    let r = signin::start(st.inner(), &attempt, kind, account_id.as_deref()).await.map_err(err);
    // One that didn't start, or that replaced another, can have held work up for a moment.
    work_goes_on(st.inner());
    r
}

#[tauri::command]
pub async fn signin_wait(st: State<'_, Shared>, attempt: String) -> R<signin::Ended> {
    let r = signin::wait(st.inner(), &attempt).await.map_err(err);
    work_goes_on(st.inner());
    r
}

#[tauri::command]
pub async fn signin_cancel(st: State<'_, Shared>, attempt: String) -> R<signin::Cancelled> {
    let r = signin::cancel(st.inner(), &attempt).await.map_err(err);
    work_goes_on(st.inner());
    r
}

/// Queued work that waited for the sign-in starts now, not at the next heartbeat.
fn work_goes_on(st: &Shared) {
    let st = st.clone();
    tauri::async_runtime::spawn(async move { projects::coordinator::start_queued(&st, &st.sink()).await });
}

#[tauri::command]
pub async fn signin_terminal(st: State<'_, Shared>, attempt: String, unreachable: bool) -> R<Option<String>> {
    signin::terminal(st.inner(), &attempt, unreachable).await.map_err(err)
}

#[tauri::command]
pub async fn signin_check(st: State<'_, Shared>, attempt: String) -> R<signin::ProfileCheck> {
    let r = signin::check(st.inner(), &attempt).await.map_err(err);
    work_goes_on(st.inner());
    r
}

#[tauri::command]
pub async fn signin_save(st: State<'_, Shared>, attempt: String, name: String) -> R<signin::Saved> {
    signin::save(st.inner(), &attempt, &name).await.map_err(err)
}

#[derive(Serialize)]
pub struct SetupReport {
    clis: Vec<setup::CliStatus>,
    accounts: Vec<setup::AccountStatus>,
}

/// Versions and sign-in state. Free: no model is called.
#[tauri::command]
pub async fn setup_status(st: State<'_, Shared>) -> R<SetupReport> {
    let st = st.inner().clone();
    let s = st.settings();
    let accounts = st.store.accounts().map_err(err)?;
    let clis = tokio::join!(setup::cli_status(BackendKind::Claude, &s, &st.paths), setup::cli_status(BackendKind::Codex, &s, &st.paths));
    let mut handles = vec![];
    for a in accounts {
        let (st, s) = (st.clone(), s.clone());
        handles.push(tokio::spawn(async move { setup::account_status(&a, &s, &st.paths).await }));
    }
    let mut out = vec![];
    for h in handles {
        out.push(h.await.map_err(err)?);
    }
    Ok(SetupReport { clis: vec![clis.0, clis.1], accounts: out })
}

/// Sends one tiny prompt with this account (uses a little of its plan).
#[tauri::command]
pub async fn setup_test_prompt(st: State<'_, Shared>, id: String) -> R<setup::TestResult> {
    let st = st.inner().clone();
    let a = st.store.account(&id).map_err(err)?;
    let Some(_use) = st.gate.try_enter(&id) else { return Err("This account is being signed in to. Finish that first.".into()) };
    let dir = st.paths.new_scratch("check").map_err(err)?;
    let spec = chats::seat_spec(&st, &a, dir.clone()).await;
    let r = match spec {
        Ok(spec) => setup::test_prompt(&a, spec).await,
        Err(e) => setup::TestResult::failed(&a, format!("{e:#}")),
    };
    let _ = std::fs::remove_dir_all(dir);
    Ok(r)
}

// ---- chats --------------------------------------------------------------------------------------

#[tauri::command]
pub fn chats_recent(st: State<'_, Shared>) -> R<Vec<crate::store::Chat>> {
    st.store.recent_chats(30).map_err(err)
}

/// Resolve an artifact's source after a possible relink without reading its history.
#[tauri::command]
pub fn chat_info(st: State<'_, Shared>, id: String) -> R<crate::store::Chat> {
    st.store.chat(&id).map_err(err)
}

#[tauri::command]
pub async fn chat_get(st: State<'_, Shared>, id: String, limit: Option<u32>, known: Option<String>, after: Option<String>, refresh: Option<Vec<String>>, running_after: Option<String>) -> R<chats::ChatView> {
    chats::chat_view(&st, &id, limit, known.as_deref(), after.as_deref(), refresh.as_deref().unwrap_or_default(), running_after.as_deref()).await.map_err(err)
}

#[tauri::command]
pub fn chat_rename(st: State<'_, Shared>, id: String, title: String) -> R<()> {
    st.store.rename_chat(&id, &title).map_err(err)
}

#[tauri::command]
pub async fn chat_delete(st: State<'_, Shared>, id: String, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.write().await;
    st.store.check_chat_project(&id, expected_project.as_deref(), expected_generation).map_err(err)?;
    let running = st.store.has_running_message(&id).map_err(err)? || chats::running_groups(&st).await.contains(&id);
    if running {
        return Err("Stop the running replies first".into());
    }
    st.store.delete_chat(&id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::emit_raw(&st, "history-removed", serde_json::json!({"kind": "chat", "id": id}));
    Ok(())
}

#[tauri::command]
pub async fn ask_send(st: State<'_, Shared>, app: AppHandle, chat_id: Option<String>, prompt: String, account_ids: Vec<String>, images: Option<Vec<String>>, send_id: Option<String>) -> R<chats::AskSent> {
    chats::ask_send_with(st.inner().clone(), chats::tauri_sink(app), chat_id, prompt, account_ids, &images.unwrap_or_default(), send_id.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn reply_stop(st: State<'_, Shared>, message_id: String, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.read().await;
    st.store.check_chat_project(&st.store.message(&message_id).map_err(err)?.chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::stop_reply(&st, &message_id).await.map_err(err)
}

#[tauri::command]
pub async fn reply_retry(st: State<'_, Shared>, app: AppHandle, message_id: String) -> R<()> {
    chats::retry_reply(st.inner().clone(), chats::tauri_sink(app), message_id).await.map_err(err)
}

#[tauri::command]
pub async fn group_start(st: State<'_, Shared>, app: AppHandle, chat_id: String) -> R<()> {
    chats::group_start(st.inner().clone(), chats::tauri_sink(app), chat_id).await.map_err(err)
}

// A relink must not slip between the association check and starting a group
// action. Concurrent sends can share this lock. Running engines and summaries
// protect the association after the launch command returns.
static GROUP_LINK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

#[tauri::command]
pub async fn group_post(st: State<'_, Shared>, app: AppHandle, chat_id: String, text: String, expected_project: Option<String>, expected_generation: i64, images: Option<Vec<String>>, send_id: Option<String>) -> R<()> {
    let _link = GROUP_LINK.read().await;
    st.store.check_group_dispatch(&chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::group_post_with(st.inner().clone(), chats::tauri_sink(app), chat_id, text, &images.unwrap_or_default(), send_id.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn group_run(st: State<'_, Shared>, app: AppHandle, chat_id: String, rounds: u32, only: Option<String>, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.read().await;
    st.store.check_group_dispatch(&chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::group_run(st.inner().clone(), chats::tauri_sink(app), chat_id, rounds, only).await.map_err(err)
}

#[tauri::command]
pub async fn group_stop(st: State<'_, Shared>, chat_id: String, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.read().await;
    st.store.check_group_dispatch(&chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::group_stop(&st, &chat_id).await.map_err(err)
}

#[tauri::command]
pub async fn group_summarize(st: State<'_, Shared>, app: AppHandle, chat_id: String, account_id: String, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.read().await;
    st.store.check_group_dispatch(&chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::group_summarize(st.inner().clone(), chats::tauri_sink(app), chat_id, account_id).await.map_err(err)
}

#[tauri::command]
pub fn account_limits(st: State<'_, Shared>) -> Vec<chats::AccountLimit> {
    chats::limits(&st)
}

// ---- artifacts ----------------------------------------------------------------------------------

use crate::artifacts::{protocol, Artifact, NewArtifact, Version};

#[tauri::command]
pub fn artifacts_list(st: State<'_, Shared>, project_id: Option<String>) -> R<Vec<Artifact>> {
    st.artifacts().list(project_id.as_deref()).map_err(err)
}

#[derive(Serialize)]
pub struct ArtifactView {
    artifact: Artifact,
    versions: Vec<Version>,
}

#[tauri::command]
pub fn artifact_get(st: State<'_, Shared>, id: String) -> R<ArtifactView> {
    let a = st.artifacts();
    Ok(ArtifactView { artifact: a.get(&id).map_err(err)?, versions: a.versions(&id).map_err(err)? })
}

#[tauri::command]
pub fn artifact_read(st: State<'_, Shared>, id: String, n: i64) -> R<String> {
    st.artifacts().read(&id, n).map_err(err)
}

#[derive(Deserialize)]
pub struct NewArtifactReq {
    title: String,
    kind: String,
    lang: Option<String>,
    content: String,
    /// The chat reply it came from, if any.
    message_id: Option<String>,
}

/// "Open as artifact" on a reply, or a new artifact typed by the user.
#[tauri::command]
pub fn artifact_create(st: State<'_, Shared>, req: NewArtifactReq) -> R<Artifact> {
    let user_name = st.settings().user_name;
    let (source_kind, chat_id, backend, label) = match &req.message_id {
        Some(mid) => {
            let m = st.store.message(mid).map_err(err)?;
            let seat = m.seat_id.as_deref().map(|s| st.store.seat(s)).transpose().map_err(err)?;
            let backend = seat.as_ref().map(|s| s.backend.clone()).unwrap_or_else(|| "user".into());
            let label = if m.speaker == "user" { user_name.clone() } else { m.label.clone() };
            ("message", Some(m.chat_id), backend, label)
        }
        None => ("user", None, "user".to_string(), user_name.clone()),
    };
    st.artifacts()
        .create(
            NewArtifact {
                project_id: None,
                title: &req.title,
                kind: &req.kind,
                lang: req.lang.as_deref().filter(|l| !l.is_empty()),
                source_kind,
                source_id: req.message_id.as_deref(),
                chat_id: chat_id.as_deref(),
                author_backend: Some(&backend),
                author_label: &label,
            },
            &req.content,
        )
        .map_err(err)
}

/// Save a new version (edit by hand, or a model's updated content).
#[tauri::command]
pub fn artifact_save(st: State<'_, Shared>, id: String, content: String, note: Option<String>, author: Option<String>) -> R<i64> {
    let author = author.unwrap_or_else(|| st.settings().user_name);
    st.artifacts().add_version(&id, &content, note.as_deref(), Some(&author)).map_err(err)
}

#[tauri::command]
pub fn artifact_rename(st: State<'_, Shared>, id: String, title: String) -> R<()> {
    st.artifacts().rename(&id, &title).map_err(err)
}

#[tauri::command]
pub fn artifact_diff(st: State<'_, Shared>, id: String, a: i64, b: i64) -> R<String> {
    st.artifacts().diff(&id, a, b).map_err(err)
}

/// A sandboxed URL for the preview iframe (HTML, Mermaid) or image (SVG).
#[tauri::command]
pub fn artifact_preview_url(st: State<'_, Shared>, id: String, n: i64) -> R<String> {
    let a = st.artifacts().get(&id).map_err(err)?;
    if !matches!(a.kind.as_str(), "html" | "mermaid" | "svg") {
        return Err("This kind is shown directly, not through the sandbox".into());
    }
    st.artifacts().version_path(&id, n).map_err(err)?;
    let tok = st.tokens.issue(protocol::Target { artifact_id: id, version: n, kind: a.kind.clone() });
    Ok(protocol::url_for(&tok, &a.kind))
}

/// Save a copy where the user chose (path from the system Save dialog).
#[tauri::command]
pub fn artifact_export(st: State<'_, Shared>, id: String, n: i64, path: String) -> R<()> {
    let p = std::path::PathBuf::from(&path);
    if !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("Pick a full path".into());
    }
    if p.starts_with(&st.paths.data) || p.starts_with(&st.paths.config) {
        return Err("Pick a folder outside Council's own data".into());
    }
    let content = st.artifacts().read(&id, n).map_err(err)?;
    std::fs::write(&p, content).map_err(err)
}

/// Write a temporary copy (HTML gets the same no-network policy) and open it with the desktop's
/// default app.
#[tauri::command]
pub async fn artifact_open_external(st: State<'_, Shared>, id: String, n: i64) -> R<()> {
    let arts = st.artifacts();
    let a = arts.get(&id).map_err(err)?;
    let content = arts.read(&id, n).map_err(err)?;
    let content = if a.kind == "html" { crate::artifacts::standalone_html(&content) } else { content };
    let dir = st.paths.runtime.join("open");
    paths::private_dir(&dir).map_err(err)?;
    let file = dir.join(format!("{}-v{n}.{}", &a.id[..8], crate::artifacts::extension(&a.kind, a.lang.as_deref())));
    std::fs::write(&file, content).map_err(err)?;
    crate::desktop::open(file).await
}

/// Open the artifact preview in its own window.
#[tauri::command]
pub async fn pane_popout(st: State<'_, Shared>, app: AppHandle, id: String) -> R<()> {
    let a = st.artifacts().get(&id).map_err(err)?;
    let label = format!("popout-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    tauri::WebviewWindowBuilder::new(&app, label, tauri::WebviewUrl::App(format!("index.html#/popout/artifact/{}", a.id).into()))
        .title(format!("{} · Council", a.title))
        .inner_size(900.0, 700.0)
        .build()
        .map_err(err)?;
    Ok(())
}

// ---- sandbox self-test ----------------------------------------------------------------------------

#[tauri::command]
pub fn selftest_mode(st: State<'_, Shared>) -> Option<String> {
    st.selftest.clone()
}

/// Creates the probe artifact (`kind` "html") or the Mermaid check (`kind` "mermaid").
#[tauri::command]
pub fn selftest_artifact(st: State<'_, Shared>, kind: String) -> R<String> {
    if st.selftest.is_none() {
        return Err("not in self-test mode".into());
    }
    let (k, content) = match kind.as_str() {
        "mermaid" => ("mermaid", crate::selftest::MERMAID_PROBE),
        _ => ("html", crate::selftest::PROBE_HTML),
    };
    let a = st
        .artifacts()
        .create(
            NewArtifact { project_id: None, title: "Sandbox probe", kind: k, lang: None, source_kind: "user", source_id: None, chat_id: None, author_backend: Some("user"), author_label: "self-test" },
            content,
        )
        .map_err(err)?;
    Ok(a.id)
}

/// Must never be reachable from an artifact. Counts every call.
#[tauri::command]
pub fn selftest_probe() {
    crate::selftest::PROBE_HITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

#[tauri::command]
pub fn selftest_report(st: State<'_, Shared>, app: AppHandle, report: crate::selftest::Report) -> R<()> {
    if st.selftest.is_none() {
        return Err("not in self-test mode".into());
    }
    let (pass, lines) = crate::selftest::judge(&report);
    if st.selftest.as_deref() == Some("sandbox-control") {
        // The control must FAIL: that shows the probe really detects a weak sandbox.
        println!("SANDBOX CONTROL {}", if pass { "BROKEN (probe saw no leak in a weakened sandbox)" } else { "OK (probe detected the weakened sandbox)" });
        for l in lines {
            println!("{l}");
        }
        app.exit(if pass { 1 } else { 0 });
        return Ok(());
    }
    println!("SANDBOX SELFTEST {}", if pass { "PASS" } else { "FAIL" });
    for l in lines {
        println!("{l}");
    }
    app.exit(if pass { 0 } else { 1 });
    Ok(())
}

// ---- projects, threads, workers ---------------------------------------------------------------

use crate::projects;
use crate::store::{Project, ProjectInput, Thread};

#[tauri::command]
pub fn projects_list(st: State<'_, Shared>) -> R<Vec<Project>> {
    crate::assistant::others(&st).map_err(err)
}

/// The Council assistant's own project, which `projects_list` leaves out.
#[tauri::command]
pub fn assistant_project(st: State<'_, Shared>) -> R<Project> {
    crate::assistant::project(&st).map_err(err)
}

#[tauri::command]
pub fn project_get(st: State<'_, Shared>, id: String) -> R<Project> {
    st.store.project(&id).map_err(err)
}

#[tauri::command]
pub fn project_create(st: State<'_, Shared>, project: ProjectInput) -> R<Project> {
    projects::create_project(&st, project).map_err(err)
}

#[tauri::command]
pub fn project_update(st: State<'_, Shared>, id: String, project: ProjectInput) -> R<Project> {
    projects::update_project(&st, &id, project).map_err(err)
}

#[tauri::command]
pub async fn project_delete(st: State<'_, Shared>, id: String) -> R<projects::ProjectDeletion> {
    let _link = GROUP_LINK.write().await;
    let removed = projects::delete_project(&st, &id).await.map_err(err)?;
    for group in &removed.groups {
        chats::emit_raw(&st, "history-removed", serde_json::json!({"kind": "chat", "id": group}));
    }
    chats::emit_raw(&st, "history-removed", serde_json::json!({"kind": "project", "id": id, "threads": removed.threads}));
    Ok(removed)
}

#[tauri::command]
pub fn files_list(st: State<'_, Shared>, project_id: String) -> R<Vec<projects::files::FileInfo>> {
    st.store.project(&project_id).map_err(err)?;
    projects::files::list(&projects::files::dir(&st.paths.data, &project_id)).map_err(err)
}

/// Upload: the file's bytes as base64 (from drag-and-drop or a file picker).
#[tauri::command]
pub fn file_upload(st: State<'_, Shared>, project_id: String, name: String, base64: String) -> R<projects::files::FileInfo> {
    st.store.project(&project_id).map_err(err)?;
    if base64.len() > projects::files::MAX_FILE / 3 * 4 + 8 {
        return Err(format!("{name} is larger than 25 MB"));
    }
    let bytes = b64_decode(&base64).ok_or("The upload was damaged")?;
    projects::files::save(&projects::files::dir(&st.paths.data, &project_id), &name, &bytes).map_err(err)
}

#[derive(Serialize)]
pub struct FileContent {
    kind: String,
    /// Text files: the text. Images and PDFs: a data URL.
    content: String,
    truncated: bool,
}

#[tauri::command]
pub fn file_read(st: State<'_, Shared>, project_id: String, name: String) -> R<FileContent> {
    st.store.project(&project_id).map_err(err)?;
    let p = projects::files::path_of(&projects::files::dir(&st.paths.data, &project_id), &name).map_err(err)?;
    let kind = projects::files::kind_of(&name).to_string();
    let bytes = std::fs::read(&p).map_err(err)?;
    match kind.as_str() {
        "image" | "pdf" => {
            let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            let mime = match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", _ => "application/pdf" };
            Ok(FileContent { content: format!("data:{mime};base64,{}", b64_encode(&bytes)), kind, truncated: false })
        }
        _ => {
            let truncated = bytes.len() > 1_000_000;
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(1_000_000)]).into_owned();
            Ok(FileContent { content: text, kind, truncated })
        }
    }
}

#[tauri::command]
pub fn file_delete(st: State<'_, Shared>, project_id: String, name: String) -> R<()> {
    st.store.project(&project_id).map_err(err)?;
    projects::files::remove(&projects::files::dir(&st.paths.data, &project_id), &name).map_err(err)
}

#[tauri::command]
pub async fn file_open_external(st: State<'_, Shared>, project_id: String, name: String) -> R<()> {
    let p = projects::files::path_of(&projects::files::dir(&st.paths.data, &project_id), &name).map_err(err)?;
    crate::desktop::open(p).await
}

#[derive(Deserialize)]
pub struct NewThreadReq {
    project_id: String,
    title: String,
    task: String,
    account_id: String,
    profile: String,
    model: Option<String>,
    effort: Option<String>,
    speed: Option<String>,
    orchestration_task: Option<serde_json::Value>,
    issue: Option<i64>,
    #[serde(default)]
    visual: bool,
    /// Graphical work without looks to pick from first.
    #[serde(default)]
    small_tweak: bool,
    #[serde(default)]
    cloud: bool,
    /// None = the default computer; "" = this one; else a device name.
    #[serde(default)]
    device: Option<String>,
}

#[tauri::command]
pub async fn thread_create(st: State<'_, Shared>, app: AppHandle, req: NewThreadReq) -> R<Thread> {
    let mut options = serde_json::json!({});
    if let Some(task) = req.orchestration_task { options["task"] = task; }
    if let Some(e) = req.effort { options["effort"] = e.into(); }
    if let Some(s) = req.speed { options["speed"] = s.into(); }
    if req.visual && req.small_tweak { options["looks"] = serde_json::json!({"words": [req.task], "tweak": "The user chose this when they started the worker."}); }
    projects::start_configured(
        st.inner().clone(),
        chats::tauri_sink(app),
        projects::NewThread { project_id: req.project_id, title: req.title, task: req.task, account_id: req.account_id, profile: req.profile, model: req.model, created_by: "user".into(), issue: req.issue, visual: req.visual, cloud: req.cloud, device: req.device, start_from: None },
        options,
    )
    .await
    .map_err(err)
}

#[tauri::command]
pub fn threads_list(st: State<'_, Shared>, project_id: String) -> R<Vec<Thread>> {
    let mut threads = st.store.threads(Some(&project_id)).map_err(err)?;
    threads.iter_mut().for_each(|t| projects::web_watch::describe(&st.store, t));
    Ok(threads)
}

#[tauri::command]
pub async fn thread_get(st: State<'_, Shared>, id: String, limit: Option<u32>, known: Option<String>, message_id: Option<String>, message_ids: Option<Vec<String>>) -> R<projects::ThreadView> {
    let ids = message_ids.or_else(|| message_id.map(|value| vec![value]));
    projects::thread_view(&st, &id, limit, known.as_deref(), ids.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn thread_send(st: State<'_, Shared>, app: AppHandle, id: String, text: String, images: Option<Vec<String>>, expected_account: Option<String>, send_id: Option<String>) -> R<()> {
    let me = st.settings().user_name;
    projects::send_with(st.inner().clone(), chats::tauri_sink(app), &id, &text, &me, &images.unwrap_or_default(), expected_account.as_deref(), send_id.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn thread_cloud_recover(st: State<'_, Shared>, app: AppHandle, id: String, generation: i64, item_id: String, expected: String) -> R<()> {
    projects::recover_cloud(&st, &chats::tauri_sink(app), &id, generation, &item_id, &expected).await.map_err(err)
}

#[tauri::command]
pub async fn thread_answer(st: State<'_, Shared>, id: String, item_id: String, allow: bool, remember: Option<bool>) -> R<()> {
    projects::answer(&st, &id, &item_id, allow, remember.unwrap_or(false)).await.map_err(err)
}

#[tauri::command]
pub async fn thread_allow_site(st: State<'_, Shared>, id: String, item_id: String, generation: i64, site: String) -> R<()> {
    let (result, response) = tokio::sync::oneshot::channel();
    projects::command(&st, &id, projects::worker::Cmd::AllowSite { item_id, generation, site, result }).await.map_err(err)?;
    response.await.map_err(|_| "The worker stopped before answering".to_string())?.map_err(err)
}

// Desktop and Remote share these ID-only commands. Project seats must go
// through control_seat with the displayed account and generation.
async fn control_worker(st: &AppState, id: &str, cmd: projects::worker::Cmd) -> R<()> {
    let workers = st.workers.lock().await;
    let thread = st.store.thread(id).map_err(err)?;
    if thread.kind != "worker" {
        return Err("Use the project seat controls for this thread".into());
    }
    workers.get(id).ok_or("This worker isn't running")?.send_for_generation(thread.generation, cmd).map_err(err)
}

#[tauri::command]
pub async fn thread_interrupt(st: State<'_, Shared>, id: String) -> R<()> {
    control_worker(&st, &id, projects::worker::Cmd::Interrupt).await
}

#[tauri::command]
pub async fn thread_stop(st: State<'_, Shared>, id: String) -> R<()> {
    control_worker(&st, &id, projects::worker::Cmd::Stop).await?;
    projects::rounds::stopping(&st.store, &id, "user");
    Ok(())
}

#[tauri::command]
pub async fn thread_resume(st: State<'_, Shared>, app: AppHandle, id: String, message: Option<String>) -> R<()> {
    projects::resume(st.inner().clone(), chats::tauri_sink(app), &id, message).await.map_err(err)
}

#[tauri::command]
pub async fn thread_switch(st: State<'_, Shared>, app: AppHandle, id: String, account_id: String, model: Option<String>) -> R<()> {
    projects::switch(st.inner().clone(), chats::tauri_sink(app), &id, &account_id, model).await.map_err(err)
}

#[tauri::command]
pub async fn thread_mark_done(st: State<'_, Shared>, app: AppHandle, id: String) -> R<()> {
    let t = st.store.thread(&id).map_err(err)?;
    projects::mark_done(&st, &chats::tauri_sink(app), &id).await.map_err(err)?;
    let st = st.inner().clone();
    tokio::spawn(async move { projects::web_watch::dismiss(&st, &t).await });
    Ok(())
}

#[tauri::command]
pub async fn thread_rerun_denied(st: State<'_, Shared>, app: AppHandle, id: String, item_id: String) -> R<()> {
    projects::rerun_denied(st.inner().clone(), chats::tauri_sink(app), &id, &item_id).await.map_err(err)
}

/// What was last found about finished workers' folders (Settings → Workers).
#[tauri::command]
pub fn worktrees_found(st: State<'_, Shared>) -> projects::worktree_cleanup::Survey {
    projects::worktree_cleanup::current(&st)
}

#[tauri::command]
pub async fn worktrees_look(st: State<'_, Shared>) -> R<projects::worktree_cleanup::Survey> {
    projects::worktree_cleanup::start_survey(st.inner()).map_err(err)
}

#[tauri::command]
pub async fn worktrees_remove(st: State<'_, Shared>, ids: Vec<String>) -> R<projects::worktree_cleanup::Survey> {
    projects::worktree_cleanup::remove_picked(st.inner(), &ids).map_err(err)
}

#[tauri::command]
pub async fn thread_remove(st: State<'_, Shared>, id: String, delete_worktree: bool, force: bool) -> R<()> {
    projects::remove_thread(&st, &id, delete_worktree, force).await.map_err(err)?;
    chats::emit_raw(&st, "history-removed", serde_json::json!({"kind": "thread", "id": id}));
    Ok(())
}

#[tauri::command]
pub fn thread_changes(st: State<'_, Shared>, id: String) -> R<Vec<projects::git::FileChange>> {
    projects::changes(&st, &id).map_err(err)
}

/// Check only the process registry, without loading the timeline or Git state.
#[tauri::command]
pub async fn thread_running(st: State<'_, Shared>, id: String) -> R<bool> {
    Ok(projects::is_running(&st, &id).await)
}

#[tauri::command]
pub async fn workers_list(st: State<'_, Shared>) -> R<Vec<projects::WorkerRow>> {
    projects::workers(&st).await.map_err(err)
}

/// Validate a repo folder while the user types it.
#[tauri::command]
pub fn repo_check(st: State<'_, Shared>, path: String) -> R<String> {
    let p = crate::paths::expand_tilde(path.trim(), &st.paths.home);
    let root = projects::git::repo_root(&p).map_err(err)?;
    let branch = projects::git::current_branch(&root).map_err(err)?;
    Ok(format!("{} · on {branch}", root.display()))
}

/// Clone a project's GitHub repo into an empty (or new) folder; returns the folder.
#[tauri::command]
pub async fn repo_clone(st: State<'_, Shared>, path: String, repo: String, branch: String) -> R<String> {
    let repo = repo.trim();
    crate::github::check_repo(repo).map_err(err)?;
    // No folder given: ~/Council/<repo name>.
    let dir = if path.trim().is_empty() { st.paths.home.join("Council").join(repo.rsplit('/').next().unwrap_or(repo)) } else { crate::paths::expand_tilde(path.trim(), &st.paths.home) };
    if !dir.is_absolute() {
        return Err("Enter the full folder path to clone into".into());
    }
    if dir.exists() && std::fs::read_dir(&dir).map(|mut r| r.next().is_some()).unwrap_or(true) {
        return Err(format!("{} isn't empty; pick an empty or new folder", dir.display()));
    }
    let parent = dir.parent().ok_or("no parent folder")?;
    std::fs::create_dir_all(parent).map_err(err)?;
    let branch = branch.trim();
    if !branch.is_empty() && (branch.starts_with('-') || branch.contains("..") || branch.contains(char::is_whitespace)) {
        return Err("Base branch name isn't valid".into());
    }
    let gh = crate::github::gh_program(&st).map_err(err)?;
    let mut c = tokio::process::Command::new("git");
    c.args(["-c", "credential.helper=", "-c", &format!("credential.helper=!{} auth git-credential", gh.display()), "clone", "--quiet"]);
    if !branch.is_empty() {
        c.args(["--branch", branch]);
    }
    c.arg(format!("https://github.com/{repo}.git")).arg("--").arg(&dir).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = c.output().await.map_err(err)?;
    if !out.status.success() {
        return Err(format!("git clone failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(dir.to_string_lossy().into_owned())
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut buf, mut bits) = (0u32, 0);
    for ch in s.bytes() {
        let v = B64.iter().position(|&b| b == ch)? as u32;
        buf = buf << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn generic_controls_cannot_address_project_seats() {
        use crate::projects::worker::Cmd;
        use crate::store::{ProjectInput, Store};
        let store = Store::in_memory().unwrap();
        let project = store.create_project(&ProjectInput {
            name: "Fixture".into(), short: "fx".into(),
            coordinator_account_id: Some("c".into()), reviewer_account_id: Some("r".into()),
            ..Default::default()
        }).unwrap();
        let root = std::path::Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = super::AppState::new(crate::paths::Paths::under(root), store, Default::default());
        for (kind, account) in [("worker", "w"), ("coordinator", "c"), ("reviewer", "r")] {
            let t = st.store.create_thread_kind(&project.id, kind, "test", "claude", account, None, "read_only", "user", kind).unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(t.id.clone(), crate::projects::worker::Registration::fixture(t.generation, tx));
            if kind == "worker" {
                super::control_worker(&st, &t.id, Cmd::Stop).await.unwrap();
                super::control_worker(&st, &t.id, Cmd::Interrupt).await.unwrap();
            } else {
                assert!(super::control_worker(&st, &t.id, Cmd::Stop).await.is_err());
                assert!(super::control_worker(&st, &t.id, Cmd::Interrupt).await.is_err());
                assert!(super::control_seat(&st, &project.id, kind, &t.id, account, t.generation + 1, Cmd::Stop).await.is_err());
                assert!(super::control_seat(&st, &project.id, kind, &t.id, "wrong", t.generation, Cmd::Interrupt).await.is_err());
                assert!(rx.try_recv().is_err());
                super::control_seat(&st, &project.id, kind, &t.id, account, t.generation, Cmd::Stop).await.unwrap();
                super::control_seat(&st, &project.id, kind, &t.id, account, t.generation, Cmd::Interrupt).await.unwrap();
            }
            assert!(matches!(rx.try_recv(), Ok(Cmd::Stop)));
            assert!(matches!(rx.try_recv(), Ok(Cmd::Interrupt)));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn base64_round_trip() {
        for s in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0, 255, 128, 7, 9]] {
            assert_eq!(super::b64_decode(&super::b64_encode(s)).unwrap(), s);
        }
        assert_eq!(super::b64_encode(b"Man"), "TWFu");
        assert!(super::b64_decode("!!").is_none());
    }
}

/// Your MCP servers as Codex has them configured, to import as shared tools. Only `codex mcp list
/// --json` is used (no config files are read). Servers that only work inside the ChatGPT desktop app,
/// and plugin-provided ones, are skipped.
#[tauri::command]
pub async fn mcp_import_candidates(st: State<'_, Shared>) -> R<Vec<crate::settings::McpServer>> {
    let program = setup::find_cli(BackendKind::Codex, &st.settings(), &st.paths.home).map_err(err)?;
    let out = tokio::process::Command::new(program).args(["mcp", "list", "--json"]).stdin(std::process::Stdio::null()).output().await.map_err(err)?;
    if !out.status.success() {
        return Err(format!("codex mcp list failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(parse_codex_mcp_list(&String::from_utf8_lossy(&out.stdout)))
}

pub fn parse_codex_mcp_list(json: &str) -> Vec<crate::settings::McpServer> {
    let skip = ["cua_repl", "node_repl", "codex_app", "codex_apps"];
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["enabled"].as_bool().unwrap_or(false))
        .filter_map(|x| {
            let name = x["name"].as_str()?.to_string();
            if skip.contains(&name.as_str()) {
                return None;
            }
            let t = &x["transport"];
            let m = match t["type"].as_str()? {
                "stdio" => crate::settings::McpServer {
                    name,
                    command: t["command"].as_str().map(String::from),
                    args: t["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect(),
                    env: t["env"].as_object().into_iter().flatten().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect(),
                    url: None,
                    enabled: true,
                },
                "streamable_http" | "http" | "sse" => crate::settings::McpServer { name, command: None, args: vec![], env: Default::default(), url: t["url"].as_str().map(String::from), enabled: true },
                _ => return None,
            };
            m.validate().ok().map(|_| m)
        })
        .collect()
}

#[cfg(test)]
mod import_tests {
    #[test]
    fn parses_codex_list() {
        let j = r#"[
          {"name":"blender","enabled":true,"transport":{"type":"stdio","command":"/bin/uv","args":["run","blender-mcp"],"env":null}},
          {"name":"cascadeur","enabled":true,"transport":{"type":"streamable_http","url":"http://127.0.0.1:8765/mcp"}},
          {"name":"rea","enabled":true,"transport":{"type":"stdio","command":"/bin/rea","args":["mcp"],"env":{"JAVA_HOME":"/jdk"}}},
          {"name":"cua_repl","enabled":true,"transport":{"type":"stdio","command":"/x","args":[]}},
          {"name":"off","enabled":false,"transport":{"type":"stdio","command":"/x","args":[]}}
        ]"#;
        let l = super::parse_codex_mcp_list(j);
        assert_eq!(l.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["blender", "cascadeur", "rea"]);
        assert_eq!(l[0].args, ["run", "blender-mcp"]);
        assert_eq!(l[1].url.as_deref(), Some("http://127.0.0.1:8765/mcp"));
        assert_eq!(l[2].env.get("JAVA_HOME").map(String::as_str), Some("/jdk"));
    }
}

/// Real check: import the user's servers from Codex and see which a Claude worker on another account
/// connects to. `cargo test real_tools -- --ignored --nocapture`
#[cfg(test)]
mod real_tools {
    use crate::backends::{self, turn, Account, BackendKind, InputMode, LaunchSpec, PermissionProfile, Role};
    #[tokio::test]
    #[ignore]
    async fn real_tools() {
        let out = std::process::Command::new("codex").args(["mcp", "list", "--json"]).output().unwrap();
        let servers = super::parse_codex_mcp_list(&String::from_utf8_lossy(&out.stdout));
        println!("IMPORTED {:?}", servers.iter().map(|m| &m.name).collect::<Vec<_>>());
        let home = dirs::home_dir().unwrap();
        let t = tempfile::tempdir_in(dirs::cache_dir().unwrap()).unwrap();
        let acct = Account { id: "x".into(), kind: BackendKind::Claude, name: "c2".into(), folder: Some(home.join(".claude-new")) };
        let mut spec = LaunchSpec::chat_seat(crate::paths::which("claude").unwrap(), acct, t.path().to_path_buf());
        spec.role = Role::Worker;
        spec.profile = PermissionProfile::ReadOnly;
        spec.input = InputMode::OneShot;
        spec.mcp_servers = servers;
        spec.model = Some("sonnet".into());
        let mut init = String::new();
        let o = turn::run(&spec, "Reply with one word: ready", Default::default(), std::time::Duration::from_secs(180), |l, _| {
            if l.contains("\"subtype\":\"init\"") {
                init = l.to_string();
            }
        })
        .await
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&init).unwrap();
        for m in v["mcp_servers"].as_array().unwrap() {
            println!("SERVER {} -> {}", m["name"], m["status"]);
        }
        let tools: Vec<&str> = v["tools"].as_array().unwrap().iter().filter_map(|x| x.as_str()).filter(|x| x.starts_with("mcp__")).collect();
        println!("MCP TOOLS {} e.g. {:?}", tools.len(), tools.iter().take(6).collect::<Vec<_>>());
        println!("REPLY {:?} {:?}", o.status, o.text);
        let _ = backends::plan(&spec);
    }
}

// ---- project chat ---------------------------------------------------------------------------------

#[tauri::command]
pub async fn project_chat(st: State<'_, Shared>, project_id: String, limit: Option<u32>, known: Option<String>) -> R<projects::coordinator::ChatView> {
    st.store.project(&project_id).map_err(err)?;
    projects::coordinator::chat_view(&st, &project_id, limit, known.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn project_chat_send(st: State<'_, Shared>, project_id: String, text: String, images: Option<Vec<String>>, expected_seats: Option<(String, Option<String>, bool)>, send_id: Option<String>, reply_to: Option<String>, files: Option<Vec<projects::coordinator::ChatFile>>, page: Option<String>) -> R<()> {
    let sink = st.sink();
    projects::coordinator::chat_send_beside(st.inner().clone(), sink, &project_id, &text, &images.unwrap_or_default(), expected_seats, send_id.as_deref(), reply_to.as_deref(), &files.unwrap_or_default(), page.as_deref()).await.map_err(err)
}

/// Desktop only. Requested by a focused composer on explicit paste when WebKit
/// doesn't expose a screenshot as a File. GTK negotiates image targets only.
#[tauri::command]
pub async fn clipboard_image(st: State<'_, Shared>, app: AppHandle) -> R<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_image(move |_, image| {
            let result = image.map(|pixbuf| pixbuf.save_to_bufferv("png", &[]).map_err(err)).transpose();
            let _ = tx.send(result);
        });
    }).map_err(err)?;
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), rx).await
        .map_err(|_| "Clipboard timed out. Paste again or attach a file.".to_string())?.map_err(err)??;
    bytes.map(|bytes| crate::visuals::add_chat_image(&st, &bytes).map(|(id, _)| id).map_err(err)).transpose()
}

/// Desktop only. One file of the latest drop on the window (see `drops`).
#[tauri::command]
pub async fn dropped_file(drops: State<'_, crate::drops::Drops>, drop: u64, index: usize) -> R<tauri::ipc::Response> {
    drops.read(drop, index).map(tauri::ipc::Response::new).map_err(err)
}

/// Save an image pasted or dropped into a chat box (base64). Its id goes with the message.
#[tauri::command]
pub fn chat_image_add(st: State<'_, Shared>, data: String) -> R<String> {
    use base64::Engine;
    let b64 = data.split_once(',').filter(|(h, _)| h.starts_with("data:")).map(|(_, d)| d).unwrap_or(&data);
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "That isn't an image".to_string())?;
    crate::visuals::add_chat_image(&st, &bytes).map(|(id, _)| id).map_err(err)
}

#[tauri::command]
pub async fn decision_answer(st: State<'_, Shared>, id: String, answer: String) -> R<()> {
    let sink = st.sink();
    projects::coordinator::answer_decision(st.inner().clone(), sink, &id, &answer).await.map_err(err)
}

#[tauri::command]
pub fn decisions_open(st: State<'_, Shared>) -> R<Vec<crate::store::Decision>> {
    st.store.open_decisions().map_err(err)
}

async fn control_seat(st: &AppState, project: &str, kind: &str, id: &str, account: &str, generation: i64, cmd: projects::worker::Cmd) -> R<()> {
    projects::control_seat(st, project, kind, id, account, generation, cmd).await.map_err(err)
}

#[tauri::command]
pub async fn seat_stop(st: State<'_, Shared>, project_id: String, kind: String, id: String, account_id: String, generation: i64) -> R<()> {
    control_seat(&st, &project_id, &kind, &id, &account_id, generation, projects::worker::Cmd::Stop).await
}

#[tauri::command]
pub async fn seat_interrupt(st: State<'_, Shared>, project_id: String, kind: String, id: String, account_id: String, generation: i64) -> R<()> {
    control_seat(&st, &project_id, &kind, &id, &account_id, generation, projects::worker::Cmd::Interrupt).await
}

// ---- GitHub ---------------------------------------------------------------------------------------

use crate::github;

fn project_repo(st: &AppState, project_id: &str) -> Result<String, String> {
    st.store.project(project_id).map_err(err)?.github_repo.ok_or_else(|| "Set the project's GitHub repo first (Project → Settings)".to_string())
}

use crate::state::AppState;

#[tauri::command]
pub async fn github_issues(st: State<'_, Shared>, project_id: String, search: Option<String>) -> R<Vec<github::Issue>> {
    let repo = project_repo(&st, &project_id)?;
    github::issues(&st, &repo, search.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn github_issue(st: State<'_, Shared>, project_id: String, number: i64) -> R<github::Issue> {
    let repo = project_repo(&st, &project_id)?;
    github::issue(&st, &repo, number).await.map_err(err)
}

/// A change the user made in Council's issue view (they see it before pressing the button).
#[tauri::command]
pub async fn github_issue_update(st: State<'_, Shared>, project_id: String, number: i64, change: github::IssueChange) -> R<()> {
    let repo = project_repo(&st, &project_id)?;
    github::update_issue(&st, &repo, number, &change).await.map_err(err)
}

#[tauri::command]
pub async fn github_issue_create(st: State<'_, Shared>, project_id: String, title: String, body: String, status: Option<String>) -> R<String> {
    let repo = project_repo(&st, &project_id)?;
    let url = github::create_issue(&st, &repo, &title, &body).await.map_err(err)?;
    if let Some(bref) = st.store.project(&project_id).map_err(err)?.board {
        let b = match github::board::cached(&st, &project_id).map_err(err)? {
            Some(b) => b,
            None => github::board::fetch(&st, &project_id, &bref).await.map_err(err)?,
        };
        let item = github::board::add(&st, &b, &url).await.map_err(err)?;
        if let Some(s) = status.filter(|s| !s.is_empty()) {
            github::board::set_status(&st, &b, &item, &s).await.map_err(err)?;
        }
    }
    Ok(url)
}

/// The board: from the cache unless `refresh` (or there is none yet).
#[tauri::command]
pub async fn board_get(st: State<'_, Shared>, project_id: String, refresh: bool) -> R<github::board::Board> {
    let bref = st.store.project(&project_id).map_err(err)?.board.ok_or("Set the project's GitHub board first (Project → Settings)")?;
    if !refresh {
        if let Some(b) = github::board::cached(&st, &project_id).map_err(err)? {
            return Ok(b);
        }
    }
    github::board::fetch(&st, &project_id, &bref).await.map_err(err)
}

#[tauri::command]
pub async fn board_set_status(st: State<'_, Shared>, project_id: String, item_id: String, column: String) -> R<github::board::Board> {
    let bref = st.store.project(&project_id).map_err(err)?.board.ok_or("No board")?;
    let b = github::board::cached(&st, &project_id).map_err(err)?.ok_or("Load the board first")?;
    github::board::set_status(&st, &b, &item_id, &column).await.map_err(err)?;
    github::board::fetch(&st, &project_id, &bref).await.map_err(err)
}

/// Boards an owner has, for the project settings picker.
#[tauri::command]
pub async fn github_boards(st: State<'_, Shared>, owner: String) -> R<Vec<serde_json::Value>> {
    github::enabled(&st).map_err(err)?;
    if owner.is_empty() || !owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("Owner must be a GitHub user or organization name".into());
    }
    let out = github::gh(&st, &["project".into(), "list".into(), "--owner".into(), owner, "--format".into(), "json".into()]).await.map_err(err)?;
    let v: serde_json::Value = serde_json::from_str(&out).map_err(err)?;
    Ok(v["projects"].as_array().cloned().unwrap_or_default().into_iter().map(|p| serde_json::json!({"number": p["number"], "title": p["title"], "owner": p["owner"]["login"], "items": p["items"]["totalCount"]})).collect())
}

#[tauri::command]
pub async fn thread_open_pr(st: State<'_, Shared>, id: String, title: String, closes: bool) -> R<String> {
    let sink = st.sink();
    projects::open_pr(&st, &sink, &id, &title, closes).await.map_err(err)
}

#[tauri::command]
pub async fn thread_release(st: State<'_, Shared>, id: String, note: String) -> R<()> {
    let sink = st.sink();
    projects::release_issue(&st, &sink, &id, &note).await.map_err(err)
}

#[tauri::command]
pub async fn thread_pr_state(st: State<'_, Shared>, id: String) -> R<Option<github::PrState>> {
    let t = st.store.thread(&id).map_err(err)?;
    if t.codex_history_only() { return Ok(None); }
    match t.pr_url {
        Some(u) => Ok(Some(github::pr_state(&st, &u).await.map_err(err)?)),
        None => Ok(None),
    }
}

/// "From issue": hand an issue to the coordinator with its text.
#[tauri::command]
pub async fn from_issue(st: State<'_, Shared>, project_id: String, number: i64, note: String) -> R<()> {
    let repo = project_repo(&st, &project_id)?;
    let i = github::issue(&st, &repo, number).await.map_err(err)?;
    if i.labels.iter().any(|l| l.eq_ignore_ascii_case("claimed")) {
        return Err(format!("#{number} is already claimed"));
    }
    // It claims the issue only once it starts.
    let threads = st.store.threads(Some(&project_id)).map_err(err)?;
    if let Some(t) = threads.iter().find(|t| t.kind == "worker" && t.issue == Some(number) && t.status == "queued") {
        return Err(format!("Thread {} is already waiting to start on #{number}", t.number));
    }
    let body: String = i.body.unwrap_or_default().chars().take(6000).collect();
    let mut msg = format!("Please take on GitHub issue #{number}: {}\n{}\n\n{body}\n\nWhen you start workers for it, pass issue: {number} to spawn_worker.", i.title, i.url);
    if !note.trim().is_empty() {
        msg.push_str(&format!("\n\nMy notes: {note}"));
    }
    let sink = st.sink();
    projects::coordinator::chat_send(st.inner().clone(), sink, &project_id, &msg).await.map_err(err)
}

/// Open a validated Claude web session in the user's browser.
#[tauri::command]
pub async fn open_claude_cloud(session: String) -> R<()> {
    if !crate::backends::claude::cloud::valid_id(&session) {
        return Err("Invalid Claude session".into());
    }
    crate::desktop::open(format!("https://claude.ai/code/{session}")).await
}

/// Open a GitHub page in the user's browser (only github.com links).
#[tauri::command]
pub async fn open_github(url: String) -> R<()> {
    if !url.starts_with("https://github.com/") || url.contains(char::is_whitespace) {
        return Err("Only github.com links".into());
    }
    crate::desktop::open(url).await
}

#[tauri::command]
pub fn update_status(st: State<'_, Shared>) -> crate::updater::Status {
    crate::updater::status(st.inner())
}

#[tauri::command]
pub async fn update_check(st: State<'_, Shared>, app: AppHandle) -> R<crate::updater::Status> {
    if !crate::updater::supported() {
        return Err("Updates work in the installed Council, not in a build run from source".into());
    }
    Ok(crate::updater::check(&app, st.inner()).await)
}

#[tauri::command]
pub async fn update_install(st: State<'_, Shared>, app: AppHandle) -> R<()> {
    let u = crate::updater::status(st.inner());
    if u.ready.is_none() {
        crate::updater::install(&app, st.inner()).await.map_err(|e| format!("{e:#}"))?;
    }
    crate::updater::restart(&app).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn project_group_start(st: State<'_, Shared>, app: AppHandle, project_id: String, account_ids: Vec<String>) -> R<String> {
    let _link = GROUP_LINK.read().await;
    chats::project_group_start(st.inner().clone(), chats::tauri_sink(app), project_id, account_ids).await.map_err(err)
}

#[tauri::command]
pub fn project_group_chats(st: State<'_, Shared>, project_id: String) -> R<Vec<crate::store::Chat>> {
    st.store.project_group_chats(&project_id).map_err(err)
}

#[tauri::command]
pub async fn project_group_to_coordinator(st: State<'_, Shared>, app: AppHandle, chat_id: String, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.read().await;
    st.store.check_group_dispatch(&chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    chats::project_group_to_coordinator(st.inner().clone(), chats::tauri_sink(app), chat_id).await.map_err(err)
}

#[tauri::command]
pub fn visuals_list(st: State<'_, Shared>, project_id: String, thread_id: Option<String>) -> R<Vec<crate::store::Visual>> {
    st.store.visuals(&project_id, thread_id.as_deref()).map_err(err)
}

#[tauri::command]
pub fn visual_delete(st: State<'_, Shared>, id: String) -> R<()> {
    crate::visuals::remove(&st, &id).map_err(err)
}

#[tauri::command]
pub fn video_address(st: State<'_, Shared>, path: String) -> R<String> {
    crate::video_player::address(&st, &path).map_err(err)
}

#[tauri::command]
pub fn visual_get(st: State<'_, Shared>, id: String) -> R<crate::store::Visual> {
    st.store.visual(&id).map_err(err)
}

/// Raw bytes from the window (`invoke("visual_upload", bytes, {headers})`); project, kind and caption
/// come in URL-encoded headers.
#[tauri::command]
pub fn visual_upload(st: State<'_, Shared>, app: AppHandle, request: tauri::ipc::Request<'_>) -> R<crate::store::Visual> {
    let h = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok()).map(urlencoding_decode).unwrap_or_default();
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("Send the file's bytes".into()) };
    let v = crate::visuals::add_bytes(&st, &h("x-project"), bytes, &h("x-kind"), &h("x-caption"), &st.settings().user_name).map_err(err)?;
    crate::chats::emit_raw(&st, "visual", serde_json::json!({"visual": v}));
    let _ = &app;
    Ok(v)
}

pub(crate) use crate::visuals::urlencoding_decode;

#[cfg(test)]
mod upload_tests {
    #[test]
    fn decodes_headers() {
        assert_eq!(super::urlencoding_decode("Bridge%20concept%3A%20%C3%A9"), "Bridge concept: é");
        assert_eq!(super::urlencoding_decode("100%"), "100%");
        assert_eq!(super::urlencoding_decode("%zz"), "%zz");
    }
}

/// What a worker (or seat) is told before its task, with the task itself.
#[tauri::command]
pub fn thread_instructions(st: State<'_, Shared>, id: String) -> R<serde_json::Value> {
    let t = st.store.thread(&id).map_err(err)?;
    let text = projects::effective_instructions(&st, &t).map_err(err)?;
    Ok(serde_json::json!({"instructions": text, "task": t.task, "cloud": t.cloud}))
}

// ---- Knowledge -----------------------------------------------------------------------------

#[derive(Serialize)]
pub struct KnowledgeOverview {
    counts: Vec<(String, i64)>,
    recent: Vec<crate::store::Entry>,
    /// Indexed repo files with their section counts, for the docs outline.
    docs: Vec<(String, i64)>,
}

/// Counts, recent entries and the docs outline. Starts a background re-index of the repo's docs.
#[tauri::command]
pub fn knowledge_overview(st: State<'_, Shared>, project_id: String) -> R<KnowledgeOverview> {
    crate::knowledge::refresh_in_background(st.inner().clone(), project_id.clone());
    // (Asked of the database directly: thousands of doc sections must not crowd notes out of Recent.)
    let recent = st.store.recent_entries(&project_id, 200).map_err(err)?;
    let docs = st.store.doc_file_counts(&project_id).map_err(err)?;
    Ok(KnowledgeOverview { counts: st.store.entry_counts(&project_id).map_err(err)?, recent, docs })
}

#[tauri::command]
pub fn knowledge_list(st: State<'_, Shared>, project_id: String, kind: Option<String>, file: Option<String>) -> R<Vec<crate::store::Entry>> {
    match file {
        Some(f) => st.store.file_entries(&project_id, &f).map_err(err),
        None => st.store.entries(&project_id, kind.as_deref(), 500).map_err(err),
    }
}

#[tauri::command]
pub fn knowledge_search(st: State<'_, Shared>, project_id: String, query: String) -> R<Vec<crate::store::Hit>> {
    st.store.search(&project_id, &query, 60).map_err(err)
}

#[tauri::command]
pub fn knowledge_get(st: State<'_, Shared>, id: String) -> R<crate::store::Entry> {
    st.store.entry(&id).map_err(err)
}

#[derive(Deserialize)]
pub struct NewKnowledge {
    project_id: String,
    kind: String,
    title: String,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
    source_kind: Option<String>,
    source_id: Option<String>,
    /// Have Council write a proper title (the one given is a placeholder, or empty).
    #[serde(default)]
    auto_title: bool,
}

/// A note, decision or design choice the user writes, or a chat message / summary they save.
#[tauri::command]
pub async fn knowledge_save(st: State<'_, Shared>, entry: NewKnowledge, expected_generation: Option<i64>) -> R<crate::store::Entry> {
    if !["decision", "design", "note", "summary"].contains(&entry.kind.as_str()) {
        return Err("kind must be decision, design, note or summary".into());
    }
    let _link = GROUP_LINK.read().await;
    st.store.check_chat_source(entry.source_kind.as_deref(), entry.source_id.as_deref(), &entry.project_id, expected_generation).map_err(err)?;
    let by = st.settings().user_name;
    let auto = entry.auto_title || entry.title.trim().is_empty();
    let placeholder;
    let title = if entry.title.trim().is_empty() {
        placeholder = entry.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Note").trim_start_matches(['#', ' ']).chars().take(80).collect::<String>();
        placeholder.as_str()
    } else {
        entry.title.as_str()
    };
    let e = st
        .store
        .upsert_entry(crate::store::NewEntry { project_id: &entry.project_id, kind: &entry.kind, title, body: &entry.body, tags: entry.tags, source_kind: entry.source_kind.as_deref(), source_id: entry.source_id.as_deref(), by_label: &by, ..Default::default() })
        .map_err(err)?;
    crate::chats::emit_raw(&st, "knowledge-changed", serde_json::json!({"project_id": entry.project_id}));
    if auto {
        crate::knowledge::auto_title_entry(st.inner().clone(), e.id.clone());
    }
    Ok(e)
}

#[tauri::command]
pub fn knowledge_update(st: State<'_, Shared>, id: String, title: String, body: String, tags: Vec<String>, pinned: bool) -> R<crate::store::Entry> {
    let cur = st.store.entry(&id).map_err(err)?;
    // Repo docs change in the repo; only their pin can change here.
    let (title, body, tags) = if cur.kind == "doc" { (cur.title.clone(), cur.body.clone(), cur.tags.clone()) } else { (title, body, tags) };
    let e = st.store.update_entry(&id, &title, &body, &tags, pinned).map_err(err)?;
    crate::chats::emit_raw(&st, "knowledge-changed", serde_json::json!({"project_id": e.project_id}));
    Ok(e)
}

#[tauri::command]
pub fn knowledge_delete(st: State<'_, Shared>, id: String) -> R<()> {
    let e = st.store.entry(&id).map_err(err)?;
    if e.kind == "doc" {
        return Err("This comes from the repo's docs; change it there".into());
    }
    st.store.delete_entry(&id).map_err(err)?;
    crate::chats::emit_raw(&st, "knowledge-changed", serde_json::json!({"project_id": e.project_id}));
    Ok(())
}

#[tauri::command]
pub async fn knowledge_ask(st: State<'_, Shared>, project_id: String, question: String) -> R<crate::knowledge::Answer> {
    crate::knowledge::ask(st.inner(), &project_id, &question).await.map_err(err)
}

// ---- Council Remote (desktop only: a paired device can't call these) ---------------------------

#[derive(Serialize)]
pub struct RemoteStatus {
    enabled: bool,
    port: u16,
    listening: bool,
    error: Option<String>,
    tailscale: crate::remote::tailscale::Status,
    /// The one command that carries Council to the user's tailnet.
    serve_command: String,
    url: Option<String>,
    devices: Vec<crate::store::Device>,
    /// Cloudflare tunnel: the public hostname, and whether `cloudflared` runs on this computer.
    public_host: String,
    cloudflared: crate::remote::cloudflare::Status,
}

#[tauri::command]
pub async fn remote_status(st: State<'_, Shared>) -> R<RemoteStatus> {
    let st = st.inner().clone();
    let s = st.settings();
    let ts = crate::remote::tailscale::refresh(&st).await;
    Ok(RemoteStatus {
        enabled: s.remote_enabled,
        port: s.remote_port,
        listening: crate::remote::listening() == Some(s.remote_port),
        error: crate::remote::error(),
        url: ts.dns_name.as_ref().map(|n| format!("https://{n}/")),
        serve_command: format!("sudo tailscale serve --bg {}", s.remote_port),
        tailscale: ts,
        devices: st.store.devices().map_err(err)?,
        cloudflared: crate::remote::cloudflare::status().await,
        public_host: s.remote_public_host,
    })
}

#[tauri::command]
pub fn remote_set(st: State<'_, Shared>, app: AppHandle, enabled: bool, port: u16, public_host: String) -> R<()> {
    let host = public_host.trim().trim_start_matches("https://").trim_end_matches('/').to_ascii_lowercase();
    settings_patch::update(&st, |s| {
        (s.remote_enabled, s.remote_port, s.remote_public_host) = (enabled, port, host);
        Ok(())
    })
    .map_err(err)?;
    crate::remote::apply(&app, st.inner());
    Ok(())
}

#[derive(Serialize)]
pub struct RemotePairing {
    /// The link to open on the device (its code is after the #, so it never reaches a server log).
    url: String,
    qr_svg: String,
    expires_in_secs: u64,
}

#[tauri::command]
pub async fn remote_pair(st: State<'_, Shared>, via: Option<String>) -> R<RemotePairing> {
    let st = st.inner().clone();
    if crate::remote::listening().is_none() {
        return Err("Turn on Council Remote first".into());
    }
    let s = st.settings();
    let base = if via.as_deref() == Some("cloudflare") {
        if s.remote_public_host.is_empty() {
            return Err("Enter the Cloudflare hostname first".into());
        }
        format!("https://{}", s.remote_public_host)
    } else {
        let ts = crate::remote::tailscale::refresh(&st).await;
        match ts.dns_name {
            Some(n) if ts.served => format!("https://{n}"),
            _ => format!("http://127.0.0.1:{}", s.remote_port),
        }
    };
    let (code, _) = crate::remote::new_pairing_code();
    let url = format!("{base}/pair#{code}");
    let qr = qrcode::QrCode::new(url.as_bytes()).map_err(err)?;
    let qr_svg = qr.render::<qrcode::render::svg::Color>().min_dimensions(240, 240).dark_color(qrcode::render::svg::Color("#000")).light_color(qrcode::render::svg::Color("#fff")).build();
    Ok(RemotePairing { url, qr_svg, expires_in_secs: 600 })
}

#[tauri::command]
pub fn remote_revoke(st: State<'_, Shared>, id: String) -> R<()> {
    st.store.remove_device(&id).map_err(err)
}

/// Link a group chat to a project (or unlink it): its seats then get the project's instructions and
/// files, and read its repo.
#[tauri::command]
pub async fn chat_set_project(st: State<'_, Shared>, chat_id: String, project_id: Option<String>, expected_project: Option<String>, expected_generation: i64) -> R<()> {
    let _link = GROUP_LINK.write().await;
    st.store.check_group_dispatch(&chat_id, expected_project.as_deref(), expected_generation).map_err(err)?;
    if st.engines.lock().await.contains_key(&chat_id) || st.store.has_running_message(&chat_id).map_err(err)? {
        return Err("Wait for the group chat to finish before changing projects.".into());
    }
    if let Some(p) = &project_id {
        st.store.project(p).map_err(err)?;
    }
    st.store.set_chat_project_opt(&chat_id, project_id.as_deref(), expected_project.as_deref(), expected_generation).map_err(err)?;
    let generation = st.store.chat(&chat_id).map_err(err)?.association_generation;
    chats::emit_raw(&st, "chat-relinked", serde_json::json!({"chat_id": chat_id, "previous_project_id": expected_project, "project_id": project_id, "association_generation": generation}));
    Ok(())
}

// ---- Backup to GitHub ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct BackupStatus {
    state: crate::backup::BackupState,
    running: bool,
    repo: String,
    hours: u32,
    media: bool,
    sync: bool,
    device: String,
    device_name: String,
    /// Why Council's data isn't backed up as asked; None when it is.
    problem: Option<String>,
}

#[tauri::command]
pub fn backup_status(st: State<'_, Shared>) -> R<BackupStatus> {
    let s = st.settings();
    let (state, running) = (crate::backup::load_state(&st.paths), crate::backup::is_running());
    let problem = crate::backup::problem(&state, &s, running, crate::store::now_ms());
    Ok(BackupStatus { state, running, problem, device: crate::backup::device_name(&s), device_name: s.device_name.clone(), repo: s.backup_repo, hours: s.backup_hours, media: s.backup_media, sync: s.sync })
}

#[tauri::command]
pub fn backup_configure(st: State<'_, Shared>, repo: String, hours: u32, media: bool, sync: Option<bool>, device_name: Option<String>) -> R<()> {
    settings_patch::update(&st, |s| {
        (s.backup_repo, s.backup_hours, s.backup_media) = (repo.trim().to_string(), hours, media);
        if let Some(v) = sync {
            s.sync = v;
        }
        if let Some(n) = device_name {
            s.device_name = n.trim().chars().take(40).collect();
        }
        Ok(())
    })
    .map_err(err)?;
    Ok(())
}

#[tauri::command]
pub async fn backup_create_repo(st: State<'_, Shared>, name: String) -> R<String> {
    crate::backup::create_repo(st.inner(), &name).await.map_err(err)
}

#[tauri::command]
pub async fn backup_now(st: State<'_, Shared>) -> R<crate::backup::BackupState> {
    Ok(crate::backup::backup_now(st.inner()).await)
}

#[tauri::command]
pub async fn backup_list(st: State<'_, Shared>) -> R<Vec<crate::backup::BackupEntry>> {
    crate::backup::list(st.inner()).await.map_err(err)
}

/// Restore a backup: Council checks it out, restarts, and swaps it in before the database opens.
#[tauri::command]
pub async fn backup_restore(app: AppHandle, st: State<'_, Shared>, commit: String) -> R<()> {
    crate::backup::prepare_restore(st.inner(), &commit).await.map_err(err)?;
    app.restart();
}

// ---- Voice to text --------------------------------------------------------------------------------

#[tauri::command]
pub fn voice_status(st: State<'_, Shared>) -> R<crate::voice::VoiceStatus> {
    Ok(crate::voice::status(&st))
}

/// Fetch the voice model once (3.1 GB, checked against its published checksum).
#[tauri::command]
pub fn voice_download(st: State<'_, Shared>) -> R<()> {
    crate::voice::start_download(st.inner().clone()).map_err(err)
}

/// A mic button was pressed: allow the next microphone request and start loading the model.
#[tauri::command]
pub fn voice_arm(st: State<'_, Shared>) -> R<()> {
    crate::voice::arm();
    if crate::voice::status(&st).ready {
        crate::voice::warm_up(st.inner().clone());
    }
    Ok(())
}

/// Raw 16 kHz mono f32 samples from the window; `x-hint` (URL-encoded) holds likely words.
#[tauri::command]
pub async fn voice_transcribe(st: State<'_, Shared>, request: tauri::ipc::Request<'_>) -> R<String> {
    let hint = request.headers().get("x-hint").and_then(|v| v.to_str().ok()).map(urlencoding_decode).unwrap_or_default();
    let fast = request.headers().get("x-fast").is_some();
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("Send the audio samples".into()) };
    let bytes = bytes.clone();
    let st = st.inner().clone();
    tauri::async_runtime::spawn_blocking(move || crate::voice::transcribe(&st, &bytes, &hint, fast)).await.map_err(err)?.map_err(err)
}

// ---- Parking lot ----------------------------------------------------------------------------------

#[tauri::command]
pub fn parked_list(st: State<'_, Shared>, project_id: String) -> R<Vec<crate::store::Parked>> {
    st.store.parked(&project_id).map_err(err)
}

/// Park something by hand (a card, or "Park this" on a message).
#[tauri::command]
pub async fn parked_add(st: State<'_, Shared>, project_id: String, title: String, detail: String, source_kind: Option<String>, source_id: Option<String>, source_item: Option<String>, auto_title: Option<bool>, expected_generation: Option<i64>) -> R<Option<crate::store::Parked>> {
    let _link = GROUP_LINK.read().await;
    st.store.check_chat_source(source_kind.as_deref(), source_id.as_deref(), &project_id, expected_generation).map_err(err)?;
    let by = st.settings().user_name;
    let p = st
        .store
        .add_parked(crate::store::NewParked { project_id: &project_id, title: &title, detail: &detail, source_kind: source_kind.as_deref(), source_id: source_id.as_deref(), source_item: source_item.as_deref(), by_label: &by })
        .map_err(err)?;
    crate::parking::changed(&st, &project_id);
    if let (Some(p), Some(true)) = (&p, auto_title) {
        crate::knowledge::auto_title_parked(st.inner().clone(), p.id.clone());
    }
    Ok(p)
}

#[tauri::command]
pub fn parked_update(st: State<'_, Shared>, id: String, title: String, detail: String, status: String) -> R<crate::store::Parked> {
    let p = st.store.update_parked(&id, &title, &detail, &status).map_err(err)?;
    crate::parking::changed(&st, &p.project_id);
    Ok(p)
}

#[tauri::command]
pub fn parked_delete(st: State<'_, Shared>, id: String) -> R<()> {
    let p = st.store.parked_one(&id).map_err(err)?;
    st.store.delete_parked(&id).map_err(err)?;
    crate::parking::changed(&st, &p.project_id);
    Ok(())
}

/// Move many cards at once. Returns how many changed.
#[tauri::command]
pub fn parked_move_many(st: State<'_, Shared>, project_id: String, ids: Vec<String>, status: String) -> R<usize> {
    let n = st.store.move_parked(&project_id, &ids, &status).map_err(err)?;
    crate::parking::changed(&st, &project_id);
    Ok(n)
}

/// Delete many cards for good. Returns how many were deleted.
#[tauri::command]
pub fn parked_delete_many(st: State<'_, Shared>, project_id: String, ids: Vec<String>) -> R<usize> {
    let n = st.store.delete_parked_many(&project_id, &ids).map_err(err)?;
    crate::parking::changed(&st, &project_id);
    Ok(n)
}

/// Look through the project's recent conversations for side ideas now. Returns how many were added.
#[tauri::command]
pub async fn parked_scan(st: State<'_, Shared>, project_id: String) -> R<usize> {
    crate::parking::scan_project(st.inner(), &project_id).await.map_err(err)
}

// ---- Index ----------------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct IndexRow {
    #[serde(flatten)]
    topic: crate::store::Topic,
    /// Where it was: "Hearthwood · Thread 4: Inventory grid", "Ask: loot ideas" …
    source_label: String,
    project_name: Option<String>,
    /// How to open it: "thread", "project_chat", "group" (a project's group chat) or "ask".
    open_as: String,
}

#[derive(Serialize)]
pub struct IndexView {
    items: Vec<IndexRow>,
    categories: Vec<(String, i64)>,
    tags: Vec<(String, i64)>,
    /// Conversations not indexed yet (for the backfill button).
    unindexed: usize,
}

#[tauri::command]
pub fn index_list(st: State<'_, Shared>, filter: crate::store::TopicFilter) -> R<IndexView> {
    let topics = st.store.topics(&filter).map_err(err)?;
    let projects: std::collections::HashMap<String, String> = st.store.projects().map_err(err)?.into_iter().map(|p| (p.id, p.name)).collect();
    let mut labels: std::collections::HashMap<String, (String, String)> = Default::default();
    let items = topics
        .into_iter()
        .map(|t| {
            let label = labels
                .entry(t.source_id.clone())
                .or_insert_with(|| match t.source_kind.as_str() {
                    "thread" => st
                        .store
                        .thread(&t.source_id)
                        .map(|th| if th.kind == "coordinator" { ("Project chat".to_string(), "project_chat".to_string()) } else { (format!("Thread {}: {}", th.number, th.title), "thread".to_string()) })
                        .unwrap_or_else(|_| ("Removed thread".into(), "none".into())),
                    _ => st.store.chat(&t.source_id).map(|c| (c.title, if c.kind == "group" && c.project_id.is_some() { "group".to_string() } else { "ask".to_string() })).unwrap_or_else(|_| ("Deleted chat".into(), "none".into())),
                })
                .clone();
            let project_name = t.project_id.as_ref().and_then(|p| projects.get(p).cloned());
            IndexRow { topic: t, source_label: label.0, project_name, open_as: label.1 }
        })
        .collect();
    let mut unindexed = 0;
    for c in st.store.recent_chats(200).map_err(err)? {
        if c.kind != "project" && st.store.park_scan(&c.id).ok().flatten().is_none() {
            unindexed += 1;
        }
    }
    for t in st.store.threads(None).map_err(err)? {
        if (t.kind == "coordinator" || t.kind == "worker") && !crate::assistant::is(&t.project_id) && st.store.park_scan(&t.id).ok().flatten().is_none() {
            unindexed += 1;
        }
    }
    Ok(IndexView { items, categories: st.store.topic_categories().map_err(err)?, tags: st.store.topic_tags(40).map_err(err)?, unindexed })
}

#[tauri::command]
pub fn index_update(st: State<'_, Shared>, id: String, title: String, category: String, tags: Vec<String>) -> R<crate::store::Topic> {
    let t = st.store.update_topic(&id, &title, &category, tags).map_err(err)?;
    crate::chats::emit_raw(&st, "index-changed", serde_json::json!({}));
    Ok(t)
}

#[tauri::command]
pub fn index_delete(st: State<'_, Shared>, id: String) -> R<()> {
    st.store.delete_topic(&id).map_err(err)?;
    crate::chats::emit_raw(&st, "index-changed", serde_json::json!({}));
    Ok(())
}

/// Index older conversations that were never read (up to `limit`, newest first). One short model
/// call per conversation. Returns topics added.
#[tauri::command]
pub async fn index_backfill(st: State<'_, Shared>, limit: usize) -> R<usize> {
    crate::parking::backfill(st.inner(), limit.clamp(1, 100)).await.map_err(err)
}

/// Settle a sync conflict: keep this computer's data, or take the other computer's (restarts Council).
#[tauri::command]
pub async fn sync_resolve(app: AppHandle, st: State<'_, Shared>, keep_mine: bool) -> R<()> {
    if crate::backup::resolve(st.inner(), keep_mine).await.map_err(err)? {
        app.restart();
    }
    crate::chats::emit_raw(&st, "backup-changed", serde_json::json!({}));
    Ok(())
}

// ---- Devices (other computers that run workers) ----------------------------------------------------

/// Save the device list and where new local workers run. Desktop only.
#[tauri::command]
pub fn devices_set(st: State<'_, Shared>, devices: Vec<crate::devices::DeviceConfig>, default_device: String, visual_device: Option<String>) -> R<()> {
    settings_patch::update(&st, |s| {
        s.devices = devices;
        s.default_device = default_device;
        if let Some(v) = visual_device {
            s.visual_device = v;
        }
        Ok(())
    })
    .map_err(err)?;
    {
        // Under the lock, so that two saves at once leave the list that was saved last.
        let now = st.settings.read().unwrap_or_else(|p| p.into_inner());
        crate::devices::set(&now.devices, &st.paths.runtime);
    }
    crate::chats::emit_raw(&st, "settings-changed", serde_json::json!({}));
    Ok(())
}

/// Where new local workers run ("" = this computer): the quick "Move local work to …" switch.
#[tauri::command]
pub fn devices_default(st: State<'_, Shared>, device: String) -> R<()> {
    settings_patch::update(&st, |s| {
        s.default_device = device;
        Ok(())
    })
    .map_err(err)?;
    crate::chats::emit_raw(&st, "settings-changed", serde_json::json!({}));
    Ok(())
}

/// Check a device: can Council log in, and what's installed there.
#[tauri::command]
pub async fn device_check(device: crate::devices::DeviceConfig) -> R<serde_json::Value> {
    crate::devices::validate(&device).map_err(err)?;
    crate::devices::hello(device).await.map_err(err)
}

/// Clone a project's GitHub repo on a device (into `path` there), so its workers have a checkout.
#[tauri::command]
pub async fn device_clone(st: State<'_, Shared>, device: String, project_id: String, path: String) -> R<()> {
    let project = st.store.project(&project_id).map_err(err)?;
    let repo = project.github_repo.clone().ok_or("Set the project's GitHub repo first")?;
    crate::github::check_repo(&repo).map_err(err)?;
    crate::projects::workspace::check_path(&path).map_err(err)?;
    let url = format!("https://github.com/{repo}.git");
    tauri::async_runtime::spawn_blocking(move || {
        let d = crate::devices::get(&device)?;
        // `gh` on the device supplies its GitHub sign-in.
        crate::devices::run_blocking(&d, &serde_json::json!({"op": "run", "program": "git", "args": ["-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential", "clone", "-q", url, path], "cwd": "~", "env_set": [["GIT_TERMINAL_PROMPT", "0"]]}), std::time::Duration::from_secs(900)).map(|_| ())
    })
    .await
    .map_err(err)?
    .map_err(err)
}

// ---- CI runners ------------------------------------------------------------------------------------

#[tauri::command]
pub async fn runners_overview(st: State<'_, Shared>) -> R<Vec<crate::runners::ComputerRunners>> {
    Ok(crate::runners::overview(st.inner()).await)
}

/// Start or stop runner services on one computer ("" = this one); all of them when `units` is empty.
#[tauri::command]
pub async fn runners_set(st: State<'_, Shared>, device: String, start: bool, units: Vec<String>) -> R<Vec<crate::runners::Runner>> {
    let p = st.settings().runner_units;
    tauri::async_runtime::spawn_blocking(move || crate::runners::set(&device, &p, start, &units)).await.map_err(err)?.map_err(err)
}

/// Start the runners on `to` ("" = this computer) and stop them everywhere else.
#[tauri::command]
pub async fn runners_move(st: State<'_, Shared>, to: String) -> R<String> {
    crate::runners::move_to(st.inner(), &to).await.map_err(err)
}

/// The one-time polkit rule that lets Council start and stop the runner services.
#[tauri::command]
pub fn runners_rule(st: State<'_, Shared>) -> R<serde_json::Value> {
    let user = std::env::var("USER").unwrap_or_else(|_| st.paths.home.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let rule = crate::runners::polkit_rule(&user, &st.settings().runner_units);
    Ok(serde_json::json!({"rule": rule, "path": "/etc/polkit-1/rules.d/50-council-runners.rules"}))
}

/// The runner service patterns (Settings → Devices → Runners).
#[tauri::command]
pub fn runners_patterns(st: State<'_, Shared>, patterns: Vec<String>) -> R<()> {
    settings_patch::update(&st, |s| {
        s.runner_units = patterns.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        Ok(())
    })
    .map_err(err)?;
    Ok(())
}

#[tauri::command]
pub fn orchestration_subscription(st: State<'_, Shared>, input: serde_json::Value) -> R<serde_json::Value> {
    crate::orchestration::subscription::set(&st.store, &input).map_err(err)
}

#[tauri::command]
pub fn orchestration_get(st: State<'_, Shared>, input: serde_json::Value) -> R<serde_json::Value> {
    crate::orchestration::ipc::get_state(&st, input).map_err(err)
}

#[tauri::command]
pub fn orchestration_set(st: State<'_, Shared>, input: serde_json::Value) -> R<serde_json::Value> {
    let result = crate::orchestration::ipc::set_state(&st, input).map_err(err)?;
    let state = st.inner().clone();
    tauri::async_runtime::spawn(async move {
        crate::projects::coordinator::start_queued(&state, &state.sink()).await;
    });
    Ok(result)
}

/// Live orchestration dashboard: a read-only snapshot of one project.
///
/// Async and off the main thread: the dashboard polls it every few seconds, and
/// waiting for the database while workers write would freeze the window.
/// Who owns what, how far it is and who acts next, and whether the project is paused.
#[tauri::command]
pub async fn project_delivery(st: State<'_, Shared>, project_id: String) -> R<serde_json::Value> {
    let st = st.inner().clone();
    tauri::async_runtime::spawn_blocking(move || projects::delivery::overview(&st, &project_id)).await.map_err(err)?.map_err(err)
}

/// The user's own word. The coordinator can only pause; resuming goes through a card.
#[tauri::command]
pub async fn project_pause(st: State<'_, Shared>, project_id: String, reason: Option<String>) -> R<serde_json::Value> {
    let st = st.inner().clone();
    projects::pause::pause(&st, &st.sink(), &project_id, reason.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn project_resume(st: State<'_, Shared>, project_id: String) -> R<serde_json::Value> {
    let st = st.inner().clone();
    projects::pause::resume(&st, &st.sink(), &project_id).await.map_err(err)
}

#[tauri::command]
pub async fn orchestration_dashboard(st: State<'_, Shared>, project_id: String) -> R<crate::orchestration::dashboard::Snapshot> {
    let st = st.inner().clone();
    tauri::async_runtime::spawn_blocking(move || crate::orchestration::dashboard::for_project(&st, &project_id)).await.map_err(err)?.map_err(err)
}

/// Finished tasks that look stale, with why. Read-only.
#[tauri::command]
pub async fn orchestration_stale(st: State<'_, Shared>, project_id: String) -> R<Vec<crate::orchestration::archive::Candidate>> {
    let st = st.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let snap = crate::orchestration::dashboard::for_project(&st, &project_id)?;
        anyhow::Ok(crate::orchestration::archive::stale(&snap, snap.generated_at))
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// Hide finished tasks from the board and the sidebar. Nothing is deleted or stopped.
#[tauri::command]
pub async fn orchestration_archive(st: State<'_, Shared>, project_id: String, ids: Vec<String>) -> R<crate::orchestration::archive::Outcome> {
    let st = st.inner().clone();
    let out = tauri::async_runtime::spawn_blocking({
        let st = st.clone();
        move || {
            st.store.project(&project_id)?;
            crate::orchestration::archive::archive(&st.store.conn(), &project_id, &ids, "user", crate::store::now_ms())
        }
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    chats::emit_raw(&st, "projects-changed", serde_json::json!({}));
    Ok(out)
}

/// Put archived tasks back on the board.
#[tauri::command]
pub async fn orchestration_restore(st: State<'_, Shared>, project_id: String, ids: Vec<String>) -> R<usize> {
    let st = st.inner().clone();
    let n = tauri::async_runtime::spawn_blocking({
        let st = st.clone();
        move || {
            st.store.project(&project_id)?;
            crate::orchestration::archive::restore(&st.store.conn(), &project_id, &ids)
        }
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    chats::emit_raw(&st, "projects-changed", serde_json::json!({}));
    Ok(n)
}

/// Worker slot utilization, idle slots and launch latency over the last `window_minutes`.
#[tauri::command]
pub fn orchestration_throughput(st: State<'_, Shared>, window_minutes: Option<u32>) -> R<serde_json::Value> {
    let report = crate::projects::throughput::summary(&st, window_minutes).map_err(err)?;
    serde_json::to_value(report).map_err(err)
}

/// Cloud launches still reserved because delivery was never confirmed.
#[tauri::command]
pub fn orchestration_holds(st: State<'_, Shared>, after: Option<i64>) -> R<serde_json::Value> {
    crate::optimization::holds::list(&st, after).map_err(err)
}

/// The owner gives up one inspected reservation. Then other waiting work is checked.
#[tauri::command]
pub async fn orchestration_hold_acknowledge(st: State<'_, Shared>, input: serde_json::Value) -> R<serde_json::Value> {
    let result = crate::optimization::holds::acknowledge(&st, input).await.map_err(err)?;
    let state = st.inner().clone();
    tauri::async_runtime::spawn(async move {
        crate::projects::coordinator::start_queued(&state, &state.sink()).await;
    });
    Ok(result)
}

#[tauri::command]
pub fn orchestration_preview(st: State<'_, Shared>, input: serde_json::Value) -> R<serde_json::Value> {
    crate::orchestration::ipc::preview_state(&st, input).map_err(err)
}

/// Read-only. Shows how one project's saved choices route today.
#[tauri::command]
pub fn orchestration_migration_preview(window: tauri::WebviewWindow, st: State<'_, Shared>, project_id: String) -> R<serde_json::Value> {
    crate::orchestration::ipc::migration_preview_state(&st, window.label(), &project_id).map_err(err)
}

// ---- the Design Studio (src/design) ----------------------------------------------------------------

/// Off the main thread: all of these read files or wait for the database.
async fn design_run<T: Send + 'static>(st: &Shared, f: impl FnOnce(&crate::state::AppState) -> anyhow::Result<T> + Send + 'static) -> R<T> {
    let st = st.clone();
    tauri::async_runtime::spawn_blocking(move || f(&st)).await.map_err(err)?.map_err(err)
}

/// A project's Design Studio: whether it is on, its imported revisions and what people wrote.
#[tauri::command]
pub async fn design_get(st: State<'_, Shared>, project_id: String) -> R<crate::design::DesignState> {
    design_run(&st, move |st| crate::design::store::state(st, &project_id)).await
}

/// The plan board: the project's GitHub board with what Council knows about each card.
#[tauri::command]
pub async fn design_plan(st: State<'_, Shared>, project_id: String, refresh: bool) -> R<crate::design::plan::Plan> {
    crate::design::plan::get(&st, &project_id, refresh).await.map_err(err)
}

/// Which cards were worked on, completed and pushed in the last minutes.
#[tauri::command]
pub async fn design_plan_recent(st: State<'_, Shared>, project_id: String, minutes: i64) -> R<crate::design::plan::recent::Recent> {
    crate::design::plan::recent::get(&st, &project_id, minutes).await.map_err(err)
}

/// A model's few sentences about the same work. It uses the person's account, so only they ask for it.
#[tauri::command]
pub async fn design_plan_summary(st: State<'_, Shared>, project_id: String, minutes: i64) -> R<crate::design::plan::summary::Summary> {
    crate::design::plan::summary::get(&st, &project_id, minutes).await.map_err(err)
}

/// Let Council keep the board up to date by itself, or stop it.
#[tauri::command]
pub async fn design_plan_set(st: State<'_, Shared>, project_id: String, auto: bool, lanes: crate::design::plan::lanes::Columns) -> R<crate::design::plan::Plan> {
    crate::design::plan::set(&st, &project_id, auto, lanes).await.map_err(err)
}

#[tauri::command]
pub async fn design_plan_add(st: State<'_, Shared>, project_id: String, card: crate::design::plan::NewCard) -> R<serde_json::Value> {
    let number = crate::design::plan::add(&st, &project_id, card, "You", "You asked for it").await.map_err(err)?;
    let plan = crate::design::plan::get(&st, &project_id, false).await.map_err(err)?;
    Ok(serde_json::json!({"number": number, "plan": plan}))
}

/// Ask the coordinator to begin on a card.
#[tauri::command]
pub async fn design_plan_start(st: State<'_, Shared>, project_id: String, number: i64) -> R<()> {
    let text = crate::design::plan::start_message(&st, &project_id, number).map_err(err)?;
    projects::coordinator::chat_send(st.inner().clone(), st.sink(), &project_id, &text).await.map_err(err)
}

#[tauri::command]
pub async fn design_plan_move(st: State<'_, Shared>, project_id: String, id: String, lane: String) -> R<crate::design::plan::Plan> {
    crate::design::plan::move_to(&st, &project_id, &id, &lane, "You").await.map_err(err)
}

#[tauri::command]
pub async fn design_plan_tag(st: State<'_, Shared>, project_id: String, id: String, category: Option<String>, tags: Vec<String>) -> R<crate::design::plan::Plan> {
    crate::design::plan::tag(&st, &project_id, |c| c.id == id, category.as_deref(), &tags, None, "You").await.map_err(err)?;
    crate::design::plan::get(&st, &project_id, false).await.map_err(err)
}

/// Add or change a part of the design model.
#[tauri::command]
pub async fn design_plan_part_save(st: State<'_, Shared>, project_id: String, part: crate::design::plan::parts::Change) -> R<crate::design::plan::Plan> {
    let project = project_id.clone();
    design_run(&st, move |st| crate::design::plan::parts::save(st, &project, part, "You")).await?;
    crate::design::plan::get(&st, &project_id, false).await.map_err(err)
}

/// Drop a card that never got onto GitHub's board.
#[tauri::command]
pub async fn design_plan_drop(st: State<'_, Shared>, project_id: String, id: String) -> R<crate::design::plan::Plan> {
    crate::design::plan::drop_waiting(&st, &project_id, &id, "You").await.map_err(err)
}

/// Take a part out of the design tree. What was in it moves up.
#[tauri::command]
pub async fn design_plan_part_remove(st: State<'_, Shared>, project_id: String, id: String) -> R<crate::design::plan::Plan> {
    let project = project_id.clone();
    design_run(&st, move |st| crate::design::plan::parts::remove(st, &project, &id)).await?;
    crate::design::plan::get(&st, &project_id, false).await.map_err(err)
}

/// Say which part a card (by issue number) or a doc (by ID) belongs to. No part: none.
#[tauri::command]
pub async fn design_plan_file(st: State<'_, Shared>, project_id: String, number: Option<i64>, doc: Option<String>, part: Option<String>) -> R<crate::design::plan::Plan> {
    use crate::design::plan::parts;
    let project = project_id.clone();
    design_run(&st, move |st| {
        let part = part.unwrap_or_default();
        match (number, doc) {
            (Some(n), None) => parts::file_card(st, &project, n, &part),
            (None, Some(d)) => parts::file_doc(st, &project, &d, &part),
            _ => anyhow::bail!("Give a card or a doc"),
        }
    }).await?;
    crate::design::plan::get(&st, &project_id, false).await.map_err(err)
}

/// Ask the assistant to make or tidy the design model.
#[tauri::command]
pub async fn design_plan_arrange(st: State<'_, Shared>, project_id: String) -> R<()> {
    let p = st.store.project(&project_id).map_err(err)?;
    let assistant = crate::assistant::project(&st).map_err(err)?;
    let text = format!("In {}: {}", p.name, crate::design::plan::ARRANGE);
    projects::coordinator::chat_send_beside(st.inner().clone(), st.sink(), &assistant.id, &text, &[], None, None, None, &[], Some(&format!("Design, project {} (id {})", p.name, p.id))).await.map_err(err)
}

#[tauri::command]
pub async fn design_plan_doc(st: State<'_, Shared>, project_id: String, id: String, version: i64) -> R<String> {
    design_run(&st, move |st| crate::design::plan::docs::read(st, &project_id, &id, version)).await
}

#[tauri::command]
pub async fn design_plan_doc_save(st: State<'_, Shared>, project_id: String, id: Option<String>, title: String, text: String, number: Option<i64>) -> R<crate::design::plan::Plan> {
    use crate::design::plan::docs::{write, Write};
    let project = project_id.clone();
    design_run(&st, move |st| write(st, &project, Write { id: id.as_deref(), title: Some(&title), text: Some(&text), note: None, cards: number.into_iter().collect(), part: None, backend: "user", by: "You", thread: None })).await?;
    crate::design::plan::get(&st, &project_id, false).await.map_err(err)
}

/// Show or hide the Design tab for one project. Nothing is imported or removed.
#[tauri::command]
pub async fn design_enable(st: State<'_, Shared>, project_id: String, enabled: bool) -> R<crate::design::DesignState> {
    design_run(&st, move |st| crate::design::store::enable(st, &project_id, enabled)).await
}

/// What importing a folder on this computer would change. Saves nothing.
#[tauri::command]
pub async fn design_preview(st: State<'_, Shared>, project_id: String, path: String) -> R<crate::design::ImportPreview> {
    design_run(&st, move |st| crate::design::import::preview(st, &project_id, &path)).await
}

/// Import the folder as the revision its preview named, and open it.
#[tauri::command]
pub async fn design_import(st: State<'_, Shared>, project_id: String, path: String, revision: String) -> R<crate::design::DesignState> {
    design_run(&st, move |st| crate::design::import::import(st, &project_id, &path, &revision)).await
}

/// Stop this project's running preview or import. Nothing of it is kept.
#[tauri::command]
pub fn design_cancel(project_id: String) {
    crate::design::import::cancel(&project_id);
}

/// Open another stored revision.
#[tauri::command]
pub async fn design_switch(st: State<'_, Shared>, project_id: String, revision: String) -> R<crate::design::DesignState> {
    design_run(&st, move |st| crate::design::store::switch(st, &project_id, &revision)).await
}

/// Remove Council's copies of the imported files. What people wrote stays, and so do the source files.
#[tauri::command]
pub async fn design_clear(st: State<'_, Shared>, project_id: String) -> R<crate::design::DesignState> {
    design_run(&st, move |st| crate::design::store::clear(st, &project_id)).await
}

/// The files of one stored revision.
#[tauri::command]
pub async fn design_files(st: State<'_, Shared>, project_id: String, revision: String) -> R<Vec<crate::design::StoredFile>> {
    design_run(&st, move |st| crate::design::store::files(st, &project_id, &revision)).await
}

/// The texts of stored JSON, CSV and Markdown files, in the order asked for.
#[tauri::command]
pub async fn design_texts(st: State<'_, Shared>, project_id: String, revision: String, paths: Vec<String>) -> R<Vec<String>> {
    design_run(&st, move |st| crate::design::store::texts(st, &project_id, &revision, &paths)).await
}

/// A stored picture or video as a data URL.
#[tauri::command]
pub async fn design_media(st: State<'_, Shared>, project_id: String, revision: String, path: String) -> R<String> {
    design_run(&st, move |st| crate::design::store::media(st, &project_id, &revision, &path)).await
}

/// Add a note, decision, preset or stage, or change one that isn't a decision.
#[tauri::command]
pub async fn design_entry_save(st: State<'_, Shared>, project_id: String, entry: crate::design::NewEntry) -> R<crate::design::Entry> {
    design_run(&st, move |st| crate::design::store::save_entry(st, &project_id, entry)).await
}

/// Remove a note, preset or stage. Decisions stay.
#[tauri::command]
pub async fn design_entry_delete(st: State<'_, Shared>, project_id: String, id: String) -> R<()> {
    design_run(&st, move |st| crate::design::store::delete_entry(st, &project_id, &id)).await
}

/// What GitHub says about links in the project's own repository. Read-only.
#[tauri::command]
pub async fn design_evidence(st: State<'_, Shared>, project_id: String, urls: Vec<String>, refresh: bool) -> R<Vec<crate::design::evidence::Evidence>> {
    crate::design::evidence::evidence(&st, &project_id, urls, refresh).await.map_err(err)
}

/// Write notes or an economy scenario to the file picked in the Save dialog.
#[tauri::command]
pub fn design_export(st: State<'_, Shared>, path: String, text: String) -> R<()> {
    crate::design::store::export(&st, std::path::Path::new(&path), &text).map_err(err)
}
