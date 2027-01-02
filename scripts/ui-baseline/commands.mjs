// What every command does, so the harness can tell looking from acting.
// contract.test.mjs fails while a command in lib.rs is missing here or listed twice.
// A new command belongs in one of these lists before a view may call it.

const words = text => text.trim().split(/\s+/);

/** Answers from Council's own data or process state. Opening any view may call these. */
export const READ = words(`
  dropped_file
  app_info settings_get accounts_list chats_recent chat_info chat_get account_limits
  optimization_snapshot orchestration_get orchestration_preview orchestration_migration_preview orchestration_holds
  orchestration_throughput orchestration_dashboard orchestration_stale project_delivery
  artifacts_list artifact_get artifact_read artifact_diff artifact_preview_url
  projects_list project_get assistant_project files_list file_read threads_list thread_get thread_changes thread_running thread_instructions
  workers_list worktrees_found project_chat decisions_open project_group_chats visuals_list visual_get video_address
  knowledge_list knowledge_search knowledge_get index_list parked_list
  voice_status runners_rule backup_status update_status selftest_mode repo_check
  design_get design_files design_texts design_media design_plan_doc
`);

/** Reads that start a program, use the network or re-index in the background. Nothing outside changes,
 *  but they cost something, so each view that makes them is recorded in the baseline. */
export const PROBE = words(`
  setup_status github_issues github_issue board_get github_boards thread_pr_state mcp_import_candidates
  knowledge_overview runners_overview device_check remote_status backup_list update_check worktrees_look
  design_preview design_evidence design_plan design_plan_recent
`);

/** Starts or stops a model, a worker or a turn. */
export const LAUNCH = words(`
  setup_test_prompt ask_send reply_stop reply_retry group_start group_post group_run group_stop group_summarize
  project_group_start project_group_to_coordinator project_chat_send seat_stop seat_interrupt
  thread_create thread_send thread_cloud_recover thread_interrupt thread_stop thread_resume thread_switch thread_rerun_denied project_pause project_resume
  from_issue knowledge_ask design_plan_summary parked_scan index_backfill voice_arm voice_transcribe
  design_plan_start design_plan_arrange
`);

/** Gives permission or answers for the user. */
export const APPROVE = words(`
  thread_answer thread_allow_site decision_answer orchestration_hold_acknowledge orchestration_subscription sync_resolve
  thread_mark_done design_plan_set
`);

/** Changes something outside Council: GitHub, another program, computer or window. */
export const EXTERNAL = words(`
  github_issue_update github_issue_create board_set_status thread_open_pr thread_release
  open_github open_claude_cloud artifact_open_external file_open_external artifact_export pane_popout
  repo_clone device_clone backup_create_repo backup_now backup_restore update_install voice_download
  design_export design_plan_add design_plan_move design_plan_tag
  remote_pair remote_revoke remote_set runners_set runners_move
  signin_start signin_wait signin_cancel signin_terminal signin_check signin_save
`);

/** Changes Council's own data. `clipboard_image` saves the picture it finds, whatever its name suggests. */
export const LOCAL = words(`
  settings_set preferences_patch account_add account_rename account_remove chat_rename chat_delete chat_set_project
  artifact_create artifact_save artifact_rename project_create project_update project_delete
  file_upload file_delete thread_remove worktrees_remove chat_image_add clipboard_image visual_delete visual_upload
  knowledge_save knowledge_update knowledge_delete index_update index_delete
  parked_add parked_update parked_delete parked_move_many parked_delete_many runners_patterns devices_set devices_default backup_configure
  orchestration_set orchestration_archive orchestration_restore
  design_enable design_import design_cancel design_switch design_clear design_entry_save design_entry_delete
  design_plan_drop design_plan_doc_save design_plan_part_save design_plan_part_remove design_plan_file
  selftest_artifact selftest_probe selftest_report
`);

export const CLASSES = { read: READ, probe: PROBE, launch: LAUNCH, approve: APPROVE, external: EXTERNAL, local: LOCAL };
const byName = new Map(Object.entries(CLASSES).flatMap(([name, list]) => list.map(cmd => [cmd, name])));

/** Tauri's own plumbing the front end uses: event subscriptions and the interface zoom. */
const PLUMBING = new Set(["plugin:event|listen", "plugin:event|unlisten", "plugin:webview|set_webview_zoom"]);

export function classify(cmd) {
  return PLUMBING.has(cmd) ? "plumbing" : byName.get(cmd) ?? "unknown";
}

/** True for everything a view must never do on its own. Unknown commands count: silence isn't proof. */
export function acts(cmd) {
  return !["read", "probe", "plumbing"].includes(classify(cmd));
}
