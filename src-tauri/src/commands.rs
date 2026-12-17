//! The only functions the front end can call. Every argument is checked here before use.

use crate::backends::{Account, BackendKind};
use crate::paths;
use crate::settings::Settings;
use crate::setup;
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

#[tauri::command]
pub fn settings_set(st: State<'_, Shared>, settings: Settings) -> R<Settings> {
    let mut s = settings;
    s.validate().map_err(err)?;
    s.command_allowlist = s.command_allowlist.iter().map(|c| c.trim().to_string()).collect();
    for p in [&s.claude_path, &s.codex_path] {
        if !p.trim().is_empty() {
            paths::validate_executable(p, &st.paths.home).map_err(err)?;
        }
    }
    s.save(&st.paths.settings_file()).map_err(err)?;
    *st.settings.write().unwrap_or_else(|p| p.into_inner()) = s.clone();
    Ok(s)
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

#[tauri::command]
pub async fn chat_get(st: State<'_, Shared>, id: String) -> R<chats::ChatView> {
    chats::chat_view(&st, &id).await.map_err(err)
}

#[tauri::command]
pub fn chat_rename(st: State<'_, Shared>, id: String, title: String) -> R<()> {
    st.store.rename_chat(&id, &title).map_err(err)
}

#[tauri::command]
pub async fn chat_delete(st: State<'_, Shared>, id: String) -> R<()> {
    let running = st.store.messages(&id).map_err(err)?.iter().any(|m| m.status == "running") || chats::running_groups(&st).await.contains(&id);
    if running {
        return Err("Stop the running replies first".into());
    }
    st.store.delete_chat(&id).map_err(err)
}

#[tauri::command]
pub async fn ask_send(st: State<'_, Shared>, app: AppHandle, chat_id: Option<String>, prompt: String, account_ids: Vec<String>) -> R<chats::AskSent> {
    chats::ask_send(st.inner().clone(), chats::tauri_sink(app), chat_id, prompt, account_ids).await.map_err(err)
}

#[tauri::command]
pub async fn reply_stop(st: State<'_, Shared>, message_id: String) -> R<()> {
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

#[tauri::command]
pub async fn group_post(st: State<'_, Shared>, app: AppHandle, chat_id: String, text: String) -> R<()> {
    chats::group_post(st.inner().clone(), chats::tauri_sink(app), chat_id, text).await.map_err(err)
}

#[tauri::command]
pub async fn group_run(st: State<'_, Shared>, app: AppHandle, chat_id: String, rounds: u32) -> R<()> {
    chats::group_run(st.inner().clone(), chats::tauri_sink(app), chat_id, rounds).await.map_err(err)
}

#[tauri::command]
pub async fn group_stop(st: State<'_, Shared>, chat_id: String) -> R<()> {
    chats::group_stop(&st, &chat_id).await.map_err(err)
}

#[tauri::command]
pub async fn group_summarize(st: State<'_, Shared>, app: AppHandle, chat_id: String, account_id: String) -> R<()> {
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
pub fn artifact_open_external(st: State<'_, Shared>, id: String, n: i64) -> R<()> {
    let arts = st.artifacts();
    let a = arts.get(&id).map_err(err)?;
    let content = arts.read(&id, n).map_err(err)?;
    let content = if a.kind == "html" { crate::artifacts::standalone_html(&content) } else { content };
    let dir = st.paths.runtime.join("open");
    paths::private_dir(&dir).map_err(err)?;
    let file = dir.join(format!("{}-v{n}.{}", &a.id[..8], crate::artifacts::extension(&a.kind, a.lang.as_deref())));
    std::fs::write(&file, content).map_err(err)?;
    std::process::Command::new("xdg-open")
        .arg(&file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't run xdg-open: {e}"))?;
    Ok(())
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
