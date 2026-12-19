//! The project chat: a coordinator (and optionally a second "reviewer" seat), notes from workers,
//! the worker cap and its queue, and desktop notifications.

use super::{status, worker::{emit, emit_item}};
use crate::backends::{Account, BackendKind};
use crate::chats::Sink;
use crate::state::AppState;
use crate::store::{Item, Project, Thread};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_PROMPT: &str = r#"You are the coordinator for the project "{project}" in Council. You talk with the user in the project chat. The actual work is done by workers: Claude Code or Codex sessions that each run in their own git worktree and branch.

{instructions}

How to work:
- Split the user's request into clear, independent tasks. Start one worker per task with spawn_worker, with a self-contained brief: the goal, the files or areas involved, constraints, and how to check it's done.
- Pick the backend per task ("claude" or "codex") by what each is good at, or as the user says.
- Don't do the work yourself. You are read-only: read code only to write good briefs and to check results.
- Keep the user updated in short messages that lead with results.
- Use ask_user for design choices and anything that needs the user's decision (2 to 4 options, one recommended).
- You get "[Council]" notes when workers finish, fail, or need the user. Then use read_worker to check, message_worker to follow up, and stop_worker when needed. Don't poll.
- At most {cap} workers run at once; extra ones wait in a queue.
{repo_rules}"#;

pub const REVIEWER_PROMPT: &str = r#"You are the second seat ("reviewer") in the project chat for "{project}" in Council, next to the coordinator. You answer when the user mentions you or asks both seats to reply. You can read the repository, list and read workers, and read artifacts and files, but you don't start or steer workers.

{instructions}

Be a critical, concise second opinion: check the coordinator's plans and the workers' results, point out risks and mistakes, and say when you agree. Lead with your conclusion.
{repo_rules}"#;

/// Repo rules files shown to the coordinator (first 20,000 characters).
fn repo_rules(project: &Project) -> String {
    let Some(repo) = &project.repo_path else { return String::new() };
    let mut out = String::new();
    for f in ["COORDINATION.md", "AGENTS.md", "CLAUDE.md"] {
        if let Ok(t) = std::fs::read_to_string(Path::new(repo).join(f)) {
            out.push_str(&format!("\nThe repository's {f} (follow it):\n{}\n", t.chars().take(20_000).collect::<String>()));
        }
    }
    out
}

pub fn prompt(st: &AppState, project: &Project, kind: &str) -> String {
    let template = match kind {
        "reviewer" => REVIEWER_PROMPT,
        _ if !project.coordinator_prompt.trim().is_empty() => project.coordinator_prompt.as_str(),
        _ => DEFAULT_PROMPT,
    };
    let instructions = if project.instructions.trim().is_empty() { String::new() } else { format!("Project instructions:\n{}", project.instructions.trim()) };
    let mut out = template
        .replace("{project}", &project.name)
        .replace("{instructions}", &instructions)
        .replace("{cap}", &st.settings().max_workers.to_string())
        .replace("{repo_rules}", &repo_rules(project));
    // Added after any custom template: how review and PRs work.
    if kind == "coordinator" {
        out.push_str("\n\nQuestions for the user: ask every question through ask_user, never as a question in your message text. Give 2 to 4 short options (each a complete answer, e.g. \"Use this computer, one heavy job at a time\") and mark the one you'd pick as recommended; leave options out only for a free-text answer. The user answers by clicking the card. Ask one question per ask_user call. If it says the user hasn't answered yet, stop and wait: the answer arrives as a message.");
    }
    if kind == "coordinator" && st.settings().web_research {
        out.push_str("\n\nWeb research: you can search the web and read pages yourself with your web search tool (docs, release notes, error messages, libraries, prices, how others solved something). Use it whenever an answer depends on facts outside the repo or may have changed recently, and cite the pages you used. For a bigger research question, start a read_only worker to dig in; read_only workers can search the web too.");
    }
    if kind == "coordinator" {
        out.push_str("\n\nReview before PRs: when a worker's work is ready, start a read_only worker (usually Codex) whose task is to review that worker's branch against its base; it records its verdict with record_review using the full expected_sha captured before review. If it fails, send the findings to the worker with message_worker and review again after the fix. When the latest review passed on the branch's current commit, call open_pr for that worker (or tell the worker to). Council refuses open_pr without a passing review of the current commit. Prefer edit_in_worktree for workers: edit_and_push lets them open PRs without review, and the repo may auto-merge PRs once CI passes.\n\nGraphical work (models, textures, animation, UI art, levels): start those workers with visual=true. They make concept art first and ask the user to approve it, post progress images as they go, and need the user's visual sign-off on the finished look as well as a passing review before open_pr works. You can share images too (share_media with the worker's id) and ask for sign-off (request_visual_signoff). Don't approve visuals yourself: only the user does.\n\nCloud workers: Codex workers can run as Codex cloud tasks (spawn_worker cloud=true; the project may make it the default). They build and test on OpenAI's machines instead of this computer, so prefer them for coding and testing. They can't use Council's tools or the user's local apps (Blender, Gaea, Cascadeur, Tripo in the browser), so graphical and local-tool work runs on this computer. A cloud worker pushes its branch; Council notes the branch and commit when it finishes. Review it with a read_only worker on this computer (it can read the pushed branch as origin/<branch> after `git fetch origin <branch>` if allowed, or ask the user), then open_pr.");
    }
    if kind == "coordinator" {
        out.push_str("\n\nStaying on top of work: Council checks on workers by itself every few minutes and sends you notes ([Council] ...) when a worker finishes, fails, hits a usage limit, stalls, or stops with work that isn't on GitHub. list_workers shows each worker's delivery state (uncommitted changes, unpushed commits, PR). To look again later (a CI run, a long task), call schedule_followup; Council wakes you when it's due.\n\nKnowledge: the project's Knowledge holds its repo docs (split into sections), past decisions, design choices, finished work, reviews and chat summaries. Before deciding something, search_knowledge to see if it's already settled. When the user and you settle a decision or design choice, record it with record_knowledge right away (Council also keeps answers to your questions automatically). The repo is the source of truth: decisions that matter long-term should also go into its DECISIONS/docs through a worker.\n\nDelegate, don't do: you don't edit files, commit, or run commands that change anything yourself. Council declines those requests automatically, so they would only stall you. For any change (code, config, tickets, commits, tests that write files) start a worker with spawn_worker and a clear brief; read-only commands and reading files are fine. Read GitHub with your own github_* tools (github_pr_view, github_pr_checks, github_actions_runs, github_actions_logs, github_releases_list, github_issue_*): they use the user's sign-in and need no approval. Other network commands (curl, downloads) go to a read_only worker: your seat's commands have no network, and those requests are declined too.\n\nDevices: the user may have more than one computer (list_devices). Workers run where Settings → Devices says unless you pass device to spawn_worker; when the user asks to move local work to another computer (\"I'm gaming, use the laptop\"), start new workers there (device), and for running ones: ask the worker to commit and push its branch, stop it, and start a new worker on the other device with a brief that continues from that branch. Graphical work has its own default computer in Settings → Devices (list_devices shows it as graphical_default); pass device only when the user asks for a particular one. Moving runners is separate (move_runners): changing where work runs never moves them.\n\nParking lot: the user works alone and jumps between ideas. When the user (or a worker, or you) raises something that isn't the current task, a tangent, a \"later\", an idea for another system, call park_idea with a short title instead of chasing it, and get back to the task. list_parked shows the board; when the user picks a parked idea up, move it with update_parked (doing, then done). Council also catches missed ones by itself.");
    }
    if kind == "coordinator" {
        out.push_str("\n\nSetup: when the user asks for help setting Council up (or says \"walk me through setup\"), call council_setup, then go one topic at a time: say what's configured, what's missing and what you recommend, and propose the change with change_settings or change_project (the user approves each). Things only the user can do (signing in, adding shared tools, installing software, Codex computer use, account connectors): give them the exact steps or commands. Keep it short and practical.");
    }
    if st.settings().chunked_replies {
        out.push_str("\n\n");
        out.push_str(crate::chats::CHUNKED_REPLIES);
    }
    // The user's own rules for the coordinator: last, so they take precedence over Council's defaults.
    if kind == "coordinator" {
        let global = st.settings().coordinator_rules;
        let mut rules = vec![];
        if !global.trim().is_empty() {
            rules.push(format!("For every project:\n{}", global.trim()));
        }
        if !project.coordinator_rules.trim().is_empty() {
            rules.push(format!("For {}:\n{}", project.name, project.coordinator_rules.trim()));
        }
        if !rules.is_empty() {
            out.push_str(&format!("\n\nThe user's rules for you as coordinator (workers don't see these; follow them over Council's defaults above, but never past what Council or the user allows):\n{}", rules.join("\n\n")));
        }
    }
    // Added after any custom template so the coordinator always knows what it may approve.
    if kind == "coordinator" && project.worker_tools.coordinator_approves {
        out.push_str("\n\nWorker requests: this project lets you answer workers' routine command requests. When Council's note says a request is routine, decide it with approve_worker_request: allow what the worker's task plainly needs (builds, tests, git add/commit, running the project's tools), deny anything off-task or surprising and tell the worker why. Requests that push, delete, use the network or need sudo stay with the user; don't ask the user to approve those through you.");
    }
    out
}

/// The account for a new worker: the one named, else the project's default for that backend, else
/// any account of that backend that isn't at its usage limit.
pub fn pick_account(st: &AppState, project: &Project, backend: &str, named: Option<&str>) -> Result<Account> {
    let accounts = st.store.accounts()?;
    let kind = BackendKind::parse(backend)?;
    let limited = |a: &Account| crate::chats::limits(st).iter().any(|l| l.account_id == a.id && l.limited);
    if let Some(n) = named.filter(|n| !n.trim().is_empty()) {
        return accounts.into_iter().find(|a| (a.id == n || a.name.eq_ignore_ascii_case(n)) && a.kind == kind).with_context(|| format!("No {backend} account named {n:?}"));
    }
    let defaults: Vec<&Account> = project.default_worker_accounts.iter().filter_map(|id| accounts.iter().find(|a| &a.id == id && a.kind == kind)).collect();
    defaults
        .iter()
        .find(|a| !limited(a))
        .copied()
        .or_else(|| accounts.iter().find(|a| a.kind == kind && !limited(a)))
        .or_else(|| defaults.first().copied())
        .cloned()
        .with_context(|| format!("There is no {backend} account. Add one in Settings."))
}

pub fn notify_desktop(st: &AppState, title: &str, body: &str) {
    if !st.settings().notifications || super::unattended::active(st) {
        return;
    }
    let body: String = body.chars().take(200).collect();
    // Paired devices show it too (Council Remote).
    crate::remote::publish("notify", &serde_json::json!({"title": title, "body": body}));
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "Council", title, &body])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// The coordinator or reviewer thread for a project, created on first use.
pub fn seat(st: &AppState, project: &Project, kind: &str) -> Result<Thread> {
    if let Some(t) = st.store.seat_thread(&project.id, kind)? {
        let want = if kind == "reviewer" { project.reviewer_account_id.clone() } else { project.coordinator_account_id.clone() };
        if want.is_some() && t.account_id != want {
            // Serialize the binding change with process registration. A
            // usage-limited process can still own the old account.
            let workers = st.workers.try_lock().context("Seat is busy. Try again.")?;
            if workers.contains_key(&t.id) {
                bail!("Stop the current {kind} before changing its account");
            }
            st.store.require_dispatch_clear(&t.id)?;
            let a = st.store.account(want.as_deref().unwrap_or(""))?;
            check_account(st, &a)?;
            st.store.replace_seat_account(&t.id, a.kind.as_str(), &a.id)?;
        }
        return st.store.thread(&t.id);
    }
    let account_id = match kind {
        "reviewer" => project.reviewer_account_id.clone().context("Pick a second seat in the project chat first")?,
        _ => project.coordinator_account_id.clone().context("Pick the coordinator's account in the project chat first")?,
    };
    let a = st.store.account(&account_id)?;
    check_account(st, &a)?;
    let title = if kind == "reviewer" { "Reviewer" } else { "Coordinator" };
    let t = st.store.create_thread_kind(&project.id, title, "Project chat", a.kind.as_str(), &a.id, None, "read_only", "user", kind)?;
    // Read-only, in the repo (or the files folder when there is no repo).
    let dir = match &project.repo_path {
        Some(r) => std::path::PathBuf::from(r),
        None => super::files::dir(&st.paths.data, &project.id),
    };
    crate::paths::private_dir(&super::files::dir(&st.paths.data, &project.id))?;
    st.store.set_thread_worktree(&t.id, &dir.to_string_lossy(), None, None)?;
    st.store.set_thread_status(&t.id, "stopped", None)?;
    st.store.thread(&t.id)
}

fn check_account(st: &AppState, account: &Account) -> Result<()> {
    if account.kind == BackendKind::Claude && crate::chats::limits(st).iter().any(|l|
        l.account_id == account.id && l.limited &&
        l.resets_at.is_none_or(|at| at > crate::store::now_ms() / 1000)) {
        bail!(super::worker::CLAUDE_LIMIT);
    }
    Ok(())
}

pub(super) fn destination(st: &AppState, project: &Project, kind: &str) -> Result<Thread> {
    let t = seat(st, project, kind)?;
    st.store.require_dispatch_clear(&t.id)?;
    require_available(&t)?;
    if let Some(id) = &t.account_id { check_account(st, &st.store.account(id)?)?; }
    Ok(t)
}

/// Put an item on a thread's timeline and send text to its session, starting it if needed.
pub async fn deliver(st: &Arc<AppState>, sink: &Sink, destination: &Thread, item_kind: &str, label: &str, shown: &str, sent: &str, data: Option<serde_json::Value>) -> Result<()> {
    let thread_id = destination.id.as_str();
    let workers = st.workers.lock().await;
    let seat = st.store.thread(thread_id)?;
    if destination.account_id != seat.account_id {
        bail!("The selected account changed. Your message was not sent.");
    }
    let sender = workers.get(thread_id).cloned();
    drop(workers);
    if seat.kind == "worker" { bail!("Use worker messaging for a worker"); }
    require_available(&seat)?;
    st.store.require_dispatch_clear(thread_id)?;
    if let Some(sender) = sender {
        let (reply, accepted) = tokio::sync::oneshot::channel();
        sender.send(super::worker::Cmd::Submit { text: sent.to_string(), reply, reservation: None })
            .map_err(|_| anyhow::anyhow!("Session stopped before accepting your message"))?;
        accepted.await.context("Session stopped before accepting your message")??;
    } else {
        let spec = super::worker_spec(st, &seat).await?;
        super::worker::spawn(st.clone(), sink.clone(), thread_id.to_string(), spec, Some(sent.to_string())).await?;
    }
    let it = st.store.add_item(thread_id, item_kind, label, shown, data.as_ref(), None, None)?;
    emit_item(sink, &it);
    Ok(())
}

pub(super) fn require_available(t: &Thread) -> Result<()> {
    if t.backend == "claude" && t.status == "usage_limit" {
        bail!(super::worker::CLAUDE_LIMIT);
    }
    Ok(())
}

fn mentions_reviewer(text: &str, reviewer_name: Option<&str>) -> bool {
    let t = text.to_lowercase();
    t.contains("@reviewer") || reviewer_name.map(|n| t.contains(&format!("@{}", n.to_lowercase()))).unwrap_or(false)
}

/// A message from the user in the project chat.
pub async fn chat_send(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str) -> Result<()> {
    chat_send_with(st, sink, project_id, text, &[]).await
}

/// A message from the user in the project chat, with pasted images (ids from `add_chat_image`).
pub async fn chat_send_with(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str, images: &[String]) -> Result<()> {
    let files: Vec<std::path::PathBuf> = images.iter().map(|id| crate::visuals::chat_image(&st.paths.data, id).map(|(p, _)| p).context("A pasted image went missing; paste it again")).collect::<Result<_>>()?;
    if images.len() > 10 {
        bail!("At most 10 images per message");
    }
    if files.is_empty() {
        crate::chats::validate_prompt(text)?;
    }
    let marks: String = files.iter().map(|p| format!("\n{}", crate::backends::image_marker(p))).collect();
    let project = st.store.project(project_id)?;
    let reviewer_name = project.reviewer_account_id.as_deref().and_then(|a| st.store.account(a).ok()).map(|a| a.name);
    let to_reviewer = project.reviewer_account_id.is_some() && (project.both_reply || mentions_reviewer(text, reviewer_name.as_deref()));
    let to_coordinator = project.both_reply || !to_reviewer || !mentions_reviewer(text, reviewer_name.as_deref());
    let chat = if images.is_empty() { json!({"chat": uuid::Uuid::new_v4().to_string()}) } else { json!({"chat": uuid::Uuid::new_v4().to_string(), "images": images}) };
    let me = st.settings().user_name;
    // Resolve both selected accounts before taking notes or submitting to either.
    let coordinator = to_coordinator.then(|| destination(&st, &project, "coordinator")).transpose()?;
    let reviewer = to_reviewer.then(|| destination(&st, &project, "reviewer")).transpose()?;
    if let Some(c) = coordinator {
        let notes = take_notes(&st, project_id);
        let sent = if notes.is_empty() { format!("{text}{marks}") } else { format!("{}\n\n{text}{marks}", notes.join("\n")) };
        if let Err(err) = deliver(&st, &sink, &c, "user", &me, text, &sent, Some(chat.clone())).await {
            let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
            pending.entry(project_id.to_owned()).or_default().splice(..0, notes);
            return Err(err);
        }
        for n in &notes {
            let it = st.store.add_item(&c.id, "note", "Council", n, None, None, None)?;
            emit_item(&sink, &it);
        }
    }
    if let Some(r) = reviewer {
        // The reviewer sees what the coordinator said since the reviewer last spoke.
        let mut context = String::new();
        if let Some(c) = st.store.seat_thread(project_id, "coordinator")? {
            let last_r = st.store.items(&r.id, None)?.iter().filter(|i| i.kind == "assistant").map(|i| i.created_at).max().unwrap_or(0);
            for i in st.store.items(&c.id, Some(last_r + 1))?.iter().filter(|i| i.kind == "assistant") {
                context.push_str(&format!("[Coordinator said]: {}\n\n", i.text.chars().take(4000).collect::<String>()));
            }
        }
        let sent = format!("{context}[{me}]: {text}{marks}");
        deliver(&st, &sink, &r, "user", &me, text, &sent, Some(chat)).await?;
    }
    Ok(())
}

fn take_notes(st: &AppState, project_id: &str) -> Vec<String> {
    st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).remove(project_id).unwrap_or_default()
}

/// Tell the coordinator something happened. Delivered now if it is idle, otherwise held until it is.
pub async fn note(st: &Arc<AppState>, sink: &Sink, project_id: &str, text: String) {
    let Ok(Some(c)) = st.store.seat_thread(project_id, "coordinator") else { return };
    st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_string()).or_default().push(text);
    if c.status == "idle" && super::is_running(st, &c.id).await {
        flush_notes(st, sink, &c).await;
    }
}

/// Bring the coordinator to its waiting notes: flush them now if it's running and idle; start it
/// with them if it isn't running, provided the user has used it before (it has a session), the
/// heartbeat is on, and it isn't at a usage limit.
pub async fn wake(st: &Arc<AppState>, sink: &Sink, c: &Thread) {
    if c.kind != "coordinator" || st.store.require_dispatch_clear(&c.id).is_err() { return; }
    if super::is_running(st, &c.id).await {
        if let Ok(t) = st.store.thread(&c.id) {
            if t.status == "idle" {
                flush_notes(st, sink, &t).await;
            }
        }
        return;
    }
    let Ok(t) = st.store.thread(&c.id) else { return };
    if t.session_id.is_none() || st.settings().heartbeat_minutes == 0 || !matches!(t.status.as_str(), "idle" | "stopped") {
        return;
    }
    let notes = take_notes(st, &t.project_id);
    if notes.is_empty() && !has_heartbeat(st, &t.id) {
        return;
    }
    let text = notes.join("\n");
    let started = async {
        let spec = super::worker_spec(st, &t).await?;
        for n in &notes {
            let it = st.store.add_item(&t.id, "note", "Council", n, None, None, None)?;
            emit_item(sink, &it);
        }
        super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), spec, (!notes.is_empty()).then_some(text.clone())).await
    }
    .await;
    if let Err(e) = started {
        eprintln!("council: couldn't wake the coordinator: {e:#}");
        // Keep the notes for next time.
        st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).entry(t.project_id.clone()).or_default().extend(notes);
    }
}

fn has_heartbeat(st: &AppState, id: &str) -> bool {
    st.store.heartbeat_batch(id, crate::store::now_ms()).is_ok_and(|batch| !batch.is_empty())
}

async fn flush_notes(st: &Arc<AppState>, sink: &Sink, coordinator: &Thread) {
    if st.store.require_dispatch_clear(&coordinator.id).is_err() { return; }
    let notes = take_notes(st, &coordinator.project_id);
    if notes.is_empty() {
        if has_heartbeat(st, &coordinator.id) {
            let _ = super::command(st, &coordinator.id, super::worker::Cmd::Heartbeat).await;
        }
        return;
    }
    for n in &notes {
        if let Ok(it) = st.store.add_item(&coordinator.id, "note", "Council", n, None, None, None) {
            emit_item(sink, &it);
        }
    }
    let _ = super::command(st, &coordinator.id, super::worker::Cmd::Send(notes.join("\n"))).await;
}

fn last_said(st: &AppState, thread_id: &str) -> String {
    st.store
        .items(thread_id, None)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|i| i.kind == "assistant")
        .map(|i| {
            let t: String = i.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if t.chars().count() > 400 { format!("{}…", t.chars().take(400).collect::<String>()) } else { t }
        })
        .unwrap_or_default()
}

/// The supervisor: reacts to every thread status change.
pub async fn on_status(st: &Arc<AppState>, sink: &Sink, ch: &super::StatusChange) {
    let Ok(t) = st.store.thread(&ch.thread_id) else { return };
    if ch.start_rejected {
        // Release capacity without treating the rejected turn as completed.
        // The monitor can retry the pending batch on its next scheduled tick.
        advance_queue(st, sink, Some(&ch.thread_id)).await;
        return;
    }
    // The slot belongs to the scheduler even if the recipient stays paused.
    let was_running = status::RUNNING.contains(&ch.old.as_str());
    let is_running = status::RUNNING.contains(&ch.new.as_str());
    if (t.kind == "worker" && was_running && !is_running)
        || (ch.old == "waiting_for_you" && ch.new == "working") {
        start_queued(st, sink).await;
    }
    if ch.old == "waiting_for_you" && ch.new != ch.old {
        wake_project_answers(st, sink, &t.project_id, Some(&t.id)).await;
    }
    // Interrupted turns must not trigger delivery, parking or completion
    // reminders just because the CLI returned to idle.
    if ch.new == "idle" && st.store.delivery_paused(&t.id).unwrap_or(true) {
        return;
    }
    if ch.new == "idle" && st.store.answer_batch(&t.id).is_ok_and(|batch| !batch.is_empty()) {
        let _ = wake_answers(st, sink, &t.id, false).await;
        return;
    }
    if was_running && ch.new == "idle" && (t.kind == "worker" || t.kind == "coordinator") && !t.cloud {
        crate::parking::trigger(st, Some(&t.project_id), "thread", &t.id, std::time::Duration::from_secs(5));
    }
    match t.kind.as_str() {
        "worker" => {
            // The monitor sees all open cards after the CLI event has been stored.
            // A parked decision must not trigger another coordinator prompt.
            if (super::unattended::active(st) && ch.new == "waiting_for_you")
                || !super::unattended::may_prompt(&st.store, &t.id) {
                return;
            }
            let what = match ch.new.as_str() {
                "idle" if was_running => {
                    let full = st.store.items(&t.id, None).unwrap_or_default().into_iter().rev().find(|i| i.kind == "assistant").map(|i| i.text).unwrap_or_default();
                    crate::knowledge::work_finished(st, &t, &full);
                    Some(format!("finished: {}", last_said(st, &t.id)))
                }
                "failed" => Some(format!("failed: {}", t.error.clone().unwrap_or_else(|| last_said(st, &t.id)))),
                "usage_limit" => Some("hit its account's usage limit. Switch it to another account, or wait.".to_string()),
                "waiting_for_you" if ch.old != "waiting_for_you" => {
                    let open = st.store.items(&t.id, None).unwrap_or_default().into_iter().rev().find(|i| i.kind == "approval" && i.status.as_deref() == Some("open"));
                    let delegated = st.store.project(&t.project_id).map(|p| p.worker_tools.coordinator_approves).unwrap_or(false);
                    match open {
                        Some(i) if delegated => match approval_routine(&i) {
                            Some(cmd) => Some(format!(
                                "asks to run `{cmd}`. This is routine (no push, delete, network or sudo), so you may decide: call approve_worker_request with worker {} and request \"{}\", allow true or false, and a short reason. Approve only what its task needs; the user can still answer it themselves.",
                                t.number, i.id
                            )),
                            None => Some(format!("is waiting for the user: {} (not routine, so only the user can answer it)", i.text)),
                        },
                        Some(i) => Some(format!("is waiting for the user: {}", i.text)),
                        None => Some("is waiting for the user".into()),
                    }
                }
                "stopped" if was_running => Some("was stopped.".into()),
                _ => None,
            };
            if let Some(w) = what {
                note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\" {w}", t.number, t.title)).await;
                if matches!(ch.new.as_str(), "idle" | "failed" | "waiting_for_you" | "usage_limit") {
                    let head = match ch.new.as_str() {
                        "idle" => "Worker finished",
                        "waiting_for_you" => "Worker needs you",
                        "usage_limit" => "Worker hit a usage limit",
                        _ => "Worker failed",
                    };
                    notify_desktop(st, head, &format!("{}: {}", t.title, t.last_activity.clone().unwrap_or_default()));
                }
            }
        }
        "coordinator" if ch.new == "idle" => flush_notes(st, sink, &t).await,
        _ => {}
    }
}

/// The command, when this open approval is one the coordinator may decide.
pub fn approval_routine(i: &crate::store::Item) -> Option<String> {
    let d = i.data.as_ref()?;
    super::routine::routine(d["tool"].as_str()?, &d["input"])
}

/// Workers using a slot under the cap (not counting `except`, the one being started).
pub fn running_workers(st: &AppState, except: Option<&str>) -> usize {
    // Cloud workers don't use this computer, so they don't count toward the limit.
    st.store.threads(None).map_or(usize::MAX, |threads| threads.iter().filter(|t| t.kind == "worker" && !t.cloud && Some(t.id.as_str()) != except && status::RUNNING.contains(&t.status.as_str())).count())
}

/// Only the owning process holds unsent text. A retry signal cannot
/// transfer a message to a new session after a stop or interruption.
#[derive(Default)]
pub struct Deferred {
    pub(super) answers: std::collections::BTreeSet<String>,
    messages: std::collections::BTreeSet<String>,
}

impl Deferred {
    pub(super) fn wait_for_slot(&mut self, id: &str) {
        self.messages.insert(id.into());
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Entry { Queue, Resume, Direct }

/// Called under queue_lock until the start is visible in SQLite. Only the
/// scheduler may consume a queued task, with its original first message.
pub(super) fn admit(st: &AppState, t: &Thread, entry: Entry) -> Result<bool> {
    if t.status == "queued" {
        if entry != Entry::Queue { bail!("This worker must start through the queue"); }
        if !super::unattended::next(&st.store)?.is_some_and(|next| next.id == t.id) {
            return Ok(false);
        }
    } else if entry == Entry::Queue {
        return Ok(false);
    }
    if entry == Entry::Resume {
        st.store.require_owner_clear(&t.id)?;
    } else {
        st.store.require_dispatch_clear(&t.id)?;
    }
    Ok(t.kind != "worker" || t.cloud ||
        running_workers(st, Some(&t.id)) < st.settings().max_workers as usize)
}

pub(super) fn require_slot(st: &AppState, t: &Thread, entry: Entry) -> Result<()> {
    if !admit(st, t, entry)? { bail!("Worker limit reached. Wait for a slot to open."); }
    Ok(())
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_LAUNCH: tokio::sync::mpsc::UnboundedSender<(
        String, Option<String>, tokio::sync::mpsc::UnboundedReceiver<super::worker::Cmd>
    )>;
}

async fn launch_local(st: &Arc<AppState>, sink: &Sink, t: &Thread, first: Option<String>) -> Result<()> {
    #[cfg(test)]
    if let Ok(log) = TEST_LAUNCH.try_with(Clone::clone) {
        st.store.require_dispatch_clear(&t.id)?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(st.workers.lock().await.insert(t.id.clone(), tx).is_none());
        st.store.set_thread_status(&t.id, "starting", None)?;
        log.send((t.id.clone(), first, rx)).unwrap();
        return Ok(());
    }
    let spec = super::worker_spec(st, t).await?;
    super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), spec, first).await
}

/// Start queued workers while there is room under the cap.
pub async fn start_queued(st: &Arc<AppState>, sink: &Sink) {
    advance_queue(st, sink, None).await;
}

async fn advance_queue(st: &Arc<AppState>, sink: &Sink, rejected: Option<&str>) {
    let mut deferred = st.queue_lock.lock().await;
    while let Ok(Some(t)) = super::unattended::next(&st.store) {
        if !matches!(admit(st, &t, Entry::Queue), Ok(true)) { break; }
        let started = launch_local(st, sink, &t, Some(t.task.clone())).await;
        if let Err(e) = started {
            let msg = format!("Couldn't start from the queue: {e:#}");
            let _ = st.store.set_thread_status(&t.id, "failed", Some(&msg));
            emit(sink, &t.id, "status", json!({"status": "failed", "error": msg}));
        }
    }
    let retry = std::mem::take(&mut deferred.answers);
    let messages = std::mem::take(&mut deferred.messages);
    drop(deferred);
    for id in messages {
        let _ = super::command(st, &id, super::worker::Cmd::RetryMessages).await;
    }
    for id in retry {
        if rejected == Some(id.as_str()) { continue; }
        if let Err(e) = wake_answers(st, sink, &id, true).await {
            eprintln!("Council could not retry pending answers: {e:#}");
        }
    }
}

#[derive(Serialize)]
pub struct ChatView {
    pub coordinator: Option<Thread>,
    pub reviewer: Option<Thread>,
    pub coordinator_running: bool,
    pub reviewer_running: bool,
    pub coordinator_paused: bool,
    pub reviewer_paused: bool,
    /// Both seats' timelines merged in time order; a user message sent to both appears once.
    pub items: Vec<Item>,
    pub decisions: Vec<crate::store::Decision>,
}

pub async fn chat_view(st: &AppState, project_id: &str) -> Result<ChatView> {
    let coordinator = st.store.seat_thread(project_id, "coordinator")?;
    let reviewer = st.store.seat_thread(project_id, "reviewer")?;
    let mut items: Vec<Item> = vec![];
    let mut seen = std::collections::HashSet::new();
    for t in [&coordinator, &reviewer].into_iter().flatten() {
        for i in st.store.items(&t.id, None)? {
            if let Some(cid) = i.data.as_ref().and_then(|d| d["chat"].as_str()) {
                if !seen.insert(cid.to_string()) {
                    continue;
                }
            }
            items.push(i);
        }
    }
    items.sort_by_key(|i| i.created_at);
    Ok(ChatView {
        coordinator_paused: match &coordinator { Some(t) => st.store.delivery_paused(&t.id)?, None => false },
        reviewer_paused: match &reviewer { Some(t) => st.store.delivery_paused(&t.id)?, None => false },
        coordinator_running: match &coordinator { Some(t) => super::is_running(st, &t.id).await, None => false },
        reviewer_running: match &reviewer { Some(t) => super::is_running(st, &t.id).await, None => false },
        coordinator,
        reviewer,
        items,
        decisions: st.store.decisions(project_id)?,
    })
}

/// The user's answer to an `ask_user` question.
pub async fn answer_decision(st: Arc<AppState>, sink: Sink, id: &str, answer: &str) -> Result<()> {
    let answer = answer.trim();
    if answer.is_empty() || answer.len() > 4000 {
        bail!("Give an answer (up to 4,000 characters)");
    }
    let request = st.store.decision(id)?;
    let d = if let Some(worker) = &request.signoff_for {
        // A deleted target has no verifiable HEAD. Resolve the card as
        // expired so the requester can proceed without any visual grant.
        let head = match st.store.thread(worker) {
            Ok(t) => super::current_head(&st, &t).await.ok(),
            Err(_) => None,
        };
        let (resolved, item) = st.store.resolve_signoff(id, answer, head.as_deref())?;
        if let Some(it) = item {
            for image in &resolved.images {
                if let Ok(v) = st.store.visual(image) {
                    sink("visual", json!({"visual": v}));
                }
            }
            emit_item(&sink, &it);
        }
        resolved
    } else {
        st.store.answer_decision(id, answer)?
    };
    // An expired approval must never reach a waiter or a resumed session as "Approve".
    let answer = d.answer.as_deref().context("Missing decision result")?;
    sink("decision", json!({"decision": d}));
    if !d.owner_review {
        let received = super::waiters::deliver(&st, &d.thread_id, id, answer).await?;
        if let Some(item) = st.store.route_answer(&d.thread_id, id, received)? {
            emit_item(&sink, &item);
        }
        crate::knowledge::decision_answered(&st, &d);
    }
    start_queued(&st, &sink).await;
    // An acknowledgment releases siblings, never the interrupted recipient.
    wake_project_answers(&st, &sink, &d.project_id, d.owner_review.then_some(d.thread_id.as_str())).await;
    Ok(())
}

pub(super) async fn wake_project_answers(st: &Arc<AppState>, sink: &Sink, project: &str, excluded: Option<&str>) {
    let Ok(ids) = st.store.answer_recipients() else { return };
    for id in ids {
        if excluded == Some(id.as_str()) || !st.store.thread(&id).is_ok_and(|t| t.project_id == project) {
            continue;
        }
        // Recheck all remaining holds and the manual pause inside answer_batch.
        // A failed launch must not strand the next independent recipient.
        if let Err(e) = wake_answers(st, sink, &id, true).await {
            eprintln!("Council could not deliver pending answers: {e:#}");
        }
    }
}

pub async fn wake_answers(st: &Arc<AppState>, sink: &Sink, id: &str, allow_start: bool) -> Result<()> {
    let mut deferred = st.queue_lock.lock().await;
    if st.store.answer_batch(id)?.is_empty() { return Ok(()); }
    let running = super::is_running(st, id).await;
    if !running && !allow_start { return Ok(()); }
    let t = st.store.thread(id)?;
    if matches!(t.status.as_str(), "done" | "queued" | "usage_limit") { return Ok(()); }
    if !admit(st, &t, Entry::Direct)? {
        if allow_start { deferred.answers.insert(id.into()); }
        return Ok(());
    }
    deferred.answers.remove(id);
    if !running {
        if t.cloud {
            super::start_cloud(st.clone(), sink.clone(), &t, None).await?;
        } else {
            launch_local(st, sink, &t, None).await?;
        }
    }
    // The single worker loop reads SQLite only when ready. Duplicate wake
    // signals are harmless, including a race with the startup idle event.
    super::command(st, id, super::worker::Cmd::PendingAnswers).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions() {
        assert!(mentions_reviewer("hey @Reviewer what do you think", None));
        assert!(mentions_reviewer("@chatgpt thoughts?", Some("ChatGPT")));
        assert!(!mentions_reviewer("no mention", Some("ChatGPT")));
    }
}
