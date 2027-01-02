//! Council: Claude and ChatGPT side by side, through their own signed-in CLIs.
//! No API keys. The only network call of its own is the update check (updater.rs). See docs/PLAN.md.

/// Std's `eprintln!` panics when stderr can't be written. Whatever started Council may close its end
/// of that pipe while Council runs on, and then every task ended at its first log line. Losing the
/// line is fine. Before the modules, so that it replaces the one from std in all of them.
macro_rules! eprintln {
    ($($line:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($line)*);
    }};
}

pub mod artifacts;
pub mod assistant;
pub mod backends;
pub mod orchestration;
pub mod optimization;
pub mod chats;
pub mod design;
mod outgoing;
mod commands;
mod desktop;
pub mod github;
pub mod groupchat;
pub mod knowledge;
pub mod mcp;
pub mod projects;
pub mod remote;
pub mod repeats;
pub mod paths;
mod previews;
pub mod settings;
pub mod settings_patch;
pub mod shortcut;
mod selftest;
pub mod setup;
pub mod signin;
pub mod account_gate;
pub mod state;
pub mod store;
mod dbguard;
pub mod backup;
pub mod runners;
pub mod devices;
mod drops;
pub mod node;
pub mod parking;
pub mod voice;
pub mod updater;
pub mod verify;
pub mod priority;
pub mod user_env;
pub mod visuals;
mod video_player;

use state::{AppState, Shared};
use tauri::Manager;
use std::sync::Arc;

pub fn run() {
    let paths = paths::Paths::from_env().expect("home directory");
    paths.ensure().expect("creating Council's data folders");
    // Before a pending restore or sync could swap files another running Council is using.
    if let Err(e) = store::guard::wait_until_free(&paths.db(), store::guard::WAIT) {
        return dbguard::cannot_open(&e);
    }
    let mut settings = backup::startup_settings(&paths);
    if let Err(e) = settings.initialize_appearance(&paths.settings_file(), &paths.db()) {
        eprintln!("council: could not initialize appearance: {e}");
    }
    devices::set(&settings.devices, &paths.runtime);
    let store = match store::Store::open_locked(&paths.db(), store::guard::WAIT) {
        Ok(s) => s,
        Err(e) => return dbguard::cannot_open(&e),
    };
    let _ = store.mark_interrupted();
    let interrupted = store.mark_threads_interrupted().unwrap_or_default();
    if let Err(e) = projects::throughput::restarted(&store.conn(), settings.max_workers) {
        eprintln!("council: couldn't record a throughput restart: {e:#}");
    }
    if let Err(e) = store.seed_accounts(&paths.home) {
        eprintln!("council: could not detect accounts: {e}");
    }
    let _ = store.close_stale_decisions();
    let mut state = AppState::new(paths, store, settings);
    // The CLIs start this same binary as `council mcp` for Council's tools.
    state.mcp_helper = std::env::current_exe().ok();
    *state.interrupted.lock().unwrap_or_else(|p| p.into_inner()) = interrupted;
    let state: Shared = Arc::new(state);
    let exit_state = state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .register_asynchronous_uri_scheme_protocol(artifacts::protocol::SCHEME, |ctx, request, responder| {
            let st: Shared = ctx.app_handle().state::<Shared>().inner().clone();
            let path = request.uri().path().to_string();
            tauri::async_runtime::spawn(async move {
                responder.respond(serve_artifact(&st, &path));
            });
        })
        .register_asynchronous_uri_scheme_protocol(visuals::SCHEME, |ctx, request, responder| {
            let st: Shared = ctx.app_handle().state::<Shared>().inner().clone();
            let path = request.uri().path().to_string();
            let range = request.headers().get("range").and_then(|v| v.to_str().ok()).map(String::from);
            tauri::async_runtime::spawn(async move {
                responder.respond(previews::respond(&st, &path, range.as_deref()).await);
            });
        })
        .manage(state.clone())
        .manage(drops::Drops::default())
        .on_window_event(drops::on_window_event)
        .setup(move |app| {
            user_env::warm();
            let _ = state.sink_cell.set(chats::tauri_sink(app.handle().clone()));
            updater::start(app.handle().clone(), state.clone());
            std::thread::spawn(shortcut::refresh);
            dbguard::watch(app.handle().clone(), state.clone());
            remote::apply(app.handle(), &state);
            voice::setup_webview(app.handle());
            let st = state.clone();
            tauri::async_runtime::spawn(async move {
                if optimization::admission::recover(&st).is_err() {
                    eprintln!("council: could not reconcile pending launch rights");
                }
                // Before the coordinators, the heartbeat or the queue can start anything.
                if let Err(e) = projects::overtaken::hold_once(&st) {
                    eprintln!("council: could not check for overtaken workers: {e:#}");
                }
                if let Err(e) = mcp::serve(st.clone()) {
                    eprintln!("council: MCP socket unavailable ({e}); coordinators and workers won't have Council's tools");
                }
                projects::start_supervisor(st.clone());
                projects::heartbeat::start(st.clone());
                projects::net::watch(st.clone());
                // Codex accounts' usage %, now and every 10 minutes (Claude's arrives as it works).
                let su = st.clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        chats::refresh_codex_usage(&su).await;
                        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                    }
                });
                backup::start(st.clone());
                backup::watch_changes(st.clone());
                projects::resume_interrupted(&st).await;
                // Instructions to local workers that Council closed before they were read.
                projects::instructions::reconcile(&st, &st.sink()).await;
                // Workers queued before a restart start again when there's room.
                let sink = st.sink();
                projects::coordinator::start_queued(&st, &sink).await;
                if optimization::notices::startup(&st).is_err() {
                    eprintln!("council: could not recover worker notifications");
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::settings_get,
            commands::optimization_snapshot,
            commands::orchestration_subscription, commands::orchestration_get, commands::orchestration_set, commands::orchestration_preview, commands::orchestration_migration_preview,
            commands::orchestration_holds, commands::orchestration_hold_acknowledge, commands::orchestration_throughput, commands::orchestration_dashboard, commands::project_delivery, commands::project_pause, commands::project_resume, commands::orchestration_stale, commands::orchestration_archive, commands::orchestration_restore,
            commands::settings_set,
            commands::preferences_patch,
            commands::accounts_list,
            commands::account_add,
            commands::signin_start,
            commands::signin_wait,
            commands::signin_cancel,
            commands::signin_terminal,
            commands::signin_check,
            commands::signin_save,
            commands::account_rename,
            commands::account_remove,
            commands::setup_status,
            commands::setup_test_prompt,
            commands::chats_recent,
            commands::chat_info,
            commands::chat_get,
            commands::chat_rename,
            commands::chat_delete,
            commands::ask_send,
            commands::reply_stop,
            commands::reply_retry,
            commands::group_start,
            commands::group_post,
            commands::group_run,
            commands::group_stop,
            commands::group_summarize,
            commands::account_limits,
            commands::artifacts_list,
            commands::artifact_get,
            commands::artifact_read,
            commands::artifact_create,
            commands::artifact_save,
            commands::artifact_rename,
            commands::artifact_diff,
            commands::artifact_preview_url,
            commands::artifact_export,
            commands::design_export,
            commands::artifact_open_external,
            commands::pane_popout,
            commands::selftest_mode,
            commands::selftest_artifact,
            commands::selftest_probe,
            commands::selftest_report,
            commands::projects_list,
            commands::project_get,
            commands::assistant_project,
            commands::project_create,
            commands::project_update,
            commands::project_delete,
            commands::files_list,
            commands::file_upload,
            commands::file_read,
            commands::file_delete,
            commands::file_open_external,
            commands::thread_create,
            commands::threads_list,
            commands::thread_get,
            commands::thread_send,
            commands::thread_cloud_recover,
            commands::thread_answer,
            commands::thread_allow_site,
            commands::thread_interrupt,
            commands::thread_stop,
            commands::thread_resume,
            commands::thread_switch,
            commands::thread_mark_done,
            commands::thread_rerun_denied,
            commands::worktrees_found,
            commands::worktrees_look,
            commands::worktrees_remove,
            commands::thread_remove,
            commands::thread_changes,
            commands::thread_running,
            commands::workers_list,
            commands::repo_check,
            commands::mcp_import_candidates,
            commands::project_chat,
            commands::project_chat_send,
            commands::chat_image_add,
            commands::clipboard_image,
            commands::dropped_file,
            commands::decision_answer,
            commands::seat_stop,
            commands::seat_interrupt,
            commands::decisions_open,
            commands::github_issues,
            commands::github_issue,
            commands::github_issue_update,
            commands::github_issue_create,
            commands::board_get,
            commands::board_set_status,
            commands::github_boards,
            commands::thread_open_pr,
            commands::thread_release,
            commands::thread_pr_state,
            commands::from_issue,
            commands::open_github,
            commands::open_claude_cloud,
            commands::update_status,
            commands::update_check,
            commands::update_install,
            commands::project_group_start,
            commands::project_group_chats,
            commands::project_group_to_coordinator,
            commands::visuals_list,
            commands::visual_delete,
            commands::visual_get,
            commands::video_address,
            commands::visual_upload,
            commands::chat_set_project,
            commands::thread_instructions,
            commands::knowledge_overview,
            commands::knowledge_list,
            commands::knowledge_search,
            commands::knowledge_get,
            commands::knowledge_save,
            commands::knowledge_update,
            commands::knowledge_delete,
            commands::knowledge_ask,
            commands::repo_clone,
            commands::index_list,
            commands::index_update,
            commands::index_delete,
            commands::index_backfill,
            commands::parked_list,
            commands::parked_add,
            commands::parked_update,
            commands::parked_delete,
            commands::parked_move_many,
            commands::parked_delete_many,
            commands::parked_scan,
            commands::voice_status,
            commands::voice_download,
            commands::voice_arm,
            commands::voice_transcribe,
            commands::runners_overview,
            commands::runners_set,
            commands::runners_move,
            commands::runners_rule,
            commands::runners_patterns,
            commands::devices_set,
            commands::devices_default,
            commands::device_check,
            commands::device_clone,
            commands::backup_status,
            commands::sync_resolve,
            commands::backup_configure,
            commands::backup_create_repo,
            commands::backup_now,
            commands::backup_list,
            commands::backup_restore,
            commands::design_get,
            commands::design_enable,
            commands::design_plan,
            commands::design_plan_recent,
            commands::design_plan_summary,
            commands::design_plan_set,
            commands::design_plan_add,
            commands::design_plan_start,
            commands::design_plan_move,
            commands::design_plan_tag,
            commands::design_plan_doc,
            commands::design_plan_doc_save,
            commands::design_plan_part_save,
            commands::design_plan_drop,
            commands::design_plan_part_remove,
            commands::design_plan_file,
            commands::design_plan_arrange,
            commands::design_preview,
            commands::design_import,
            commands::design_cancel,
            commands::design_switch,
            commands::design_clear,
            commands::design_files,
            commands::design_texts,
            commands::design_media,
            commands::design_entry_save,
            commands::design_entry_delete,
            commands::design_evidence,
            commands::remote_status,
            commands::remote_set,
            commands::remote_pair,
            commands::remote_revoke,
        ])
        .build(context())
        .expect("error while starting Council")
        .run(move |_app, event| {
            if let tauri::RunEvent::Exit = event {
                // Syncing: send what changed since the last sync before quitting.
                signin::shutdown(&exit_state);
                projects::lifecycle::shutdown();
                backup::sync_on_exit(&exit_state);
                dbguard::on_exit(&exit_state);
                updater::start_after_exit();
            }
        });
}

/// The app's configuration and built front end (one copy in the binary, for `run` and `dbguard`).
fn context() -> tauri::Context {
    tauri::generate_context!()
}

/// Serve one artifact version for its token, or 404. Never anything else.
pub(crate) fn serve_artifact(st: &AppState, path: &str) -> tauri::http::Response<Vec<u8>> {
    use artifacts::protocol;
    let Some(target) = protocol::token_from_path(path).and_then(|t| st.tokens.resolve(t)) else {
        return protocol::not_found();
    };
    match st.artifacts().read(&target.artifact_id, target.version) {
        Ok(content) => {
            let (body, ct) = protocol::page(&target.kind, &content);
            if st.selftest.as_deref() == Some("sandbox-control") {
                // Control run only: no CSP at all.
                return tauri::http::Response::builder().header("Content-Type", ct).body(body).expect("valid");
            }
            protocol::respond(tauri::http::StatusCode::OK, body, ct)
        }
        Err(_) => protocol::not_found(),
    }
}

#[cfg(test)]
mod log_tests {
    /// The app that started Council went away and took the reading end of its stderr with it. The
    /// background pass then ended at its first log line, every time, for hours.
    #[test]
    fn a_log_line_without_a_reader_ends_nothing() {
        const CHILD: &str = "COUNCIL_TEST_NO_STDERR";
        if std::env::var_os(CHILD).is_some() {
            // Wait until the parent has closed its end.
            let _ = std::io::stdin().read_line(&mut String::new());
            eprintln!("council: {}", "nobody reads this");
            std::process::exit(7);
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "log_tests::a_log_line_without_a_reader_ends_nothing", "--nocapture"])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stderr.take());
        drop(child.stdin.take());
        assert_eq!(child.wait().unwrap().code(), Some(7));
    }
}
