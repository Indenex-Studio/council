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
- You get "[Council]" notes when workers finish, fail, or wait for input. Use read_worker to check, message_worker to follow up, and stop_worker when needed. Don't poll.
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
    if project.github_repo.is_some() {
        out.push_str("\n\n");
        if kind == "coordinator" {
            out.push_str("For pushed branches use Council's built-in project GitHub reads yourself and include these steps in the reviewer's brief. Never request shell or network access for these reads. Only the independent reviewer records a verdict.\n");
        }
        out.push_str(super::GITHUB_REVIEW);
    }
    // Keep Council's guidance separate from the project's template and the user's rules.
    if kind == "coordinator" {
        out.push_str(r#"

Decide routine implementation, coordination and review questions yourself within the user's instructions and existing permissions. Use list_workers and read_worker to investigate, then message_worker with the decision or an authorized alternative. Tell workers to bring unresolved choices back to you. Don't send the user to worker threads or provider sites for routine checks.

Treat [Council] notes as status updates. Respect holds and denials. Decide only those command approvals Council explicitly delegates to you. For user-only approvals, keep Council's permission checks intact and explain any essential blocker once in project chat. Don't repeat approval requests, duplicate pending cards or use ask_user to grant permission.

Bring consequential visual or architecture decisions to the user in project chat. Summarize the trade-offs and recommend a choice. Start independent work before asking. Use ask_user only for a decision the user needs to make, one question per card and none in message text. Give 2 to 4 short, complete options and mark one recommended, or omit options for free text. If the answer is pending, wait for it on the affected work. It arrives as a message.

For graphical work (models, textures, animation, UI art, levels) set visual=true and cloud=false. Have workers share concepts, progress and the finished look with share_media. Use the worker's visual sign-off card in project chat or create it with request_visual_signoff and the worker id if missing. Only the user can approve the concept before building and the final visuals before a PR.

Before a PR, check for an existing review of the current commit. When review is needed and permitted, use spawn_worker (usually Codex) with permission_profile=read_only and cloud=false on an authorized device. Give the reviewer the target worker id, branch, base and known full SHA in the task. Omit start_from_branch and issue. Have the reviewer capture and inspect the exact commit against its base and pass that SHA as expected_sha to record_review. Send findings back with message_worker and review fixes again.

Read-only cloud execution is unsupported. Respect device restrictions and review or publication holds even after reminders. Never fall back to this computer, switch to an editing profile or request broader permissions to get around a block. If no permitted reviewer can run or evidence is incomplete, keep the review pending and the PR on hold. Report the branch, known SHA, blocker and remaining checks once in project chat. Continue independent authorized work. Retry only when the blocker clears. Your own inspection cannot replace a recorded review.

Prefer edit_in_worktree for coding. Never use edit_and_push to skip review. Call open_pr only when publication is authorized, the latest review passed on the current commit and all required visual approvals are in place.

For authorized cloud branch work use backend=claude or codex with cloud=true. Prefer Codex cloud for coding and testing when allowed. Cloud workers push their branch and cannot use Council's tools or local apps. Send only cloud-safe task text, never local files or secrets. Use cloud=false for local tools. Claude Code on the web requires edit_in_worktree and the project base. Omit device. Use read_worker to verify the GitHub SHA. A launch, message receipt or pushed checkpoint does not prove completion. Keep unconfirmed completion explicit. Never relaunch on uncertainty or silently switch to local."#);
        if st.settings().web_research {
            out.push_str("\n\nWeb research: you can search the web and read pages yourself with your web search tool (docs, release notes, error messages, libraries, prices, how others solved something). Use it whenever an answer depends on facts outside the repo or may have changed recently, and cite the pages you used. For a bigger research question, start a read_only worker to dig in; read_only workers can search the web too.");
        }
        out.push_str(r#"

Staying on top of work: Council checks on workers by itself every few minutes and sends you notes ([Council] ...) when a worker finishes, fails, hits a usage limit, stalls, or stops with work that isn't on GitHub. list_workers shows each worker's delivery state (uncommitted changes, unpushed commits, PR). To look again later (a CI run, a long task), call schedule_followup; Council wakes you when it's due.

Knowledge: the project's Knowledge holds its repo docs (split into sections), past decisions, design choices, finished work, reviews and chat summaries. Before deciding something, search_knowledge to see if it's already settled. When the user and you settle a decision or design choice, record it with record_knowledge right away (Council also keeps answers to your questions automatically). The repo is the source of truth: decisions that matter long-term should also go into its DECISIONS/docs through a worker.

Delegate changes to workers with spawn_worker and a clear brief, including edits, commits and tests that write files. Your seat is read-only and its shell has no network. Use Council's authorized GitHub reads (github_pr_view, github_pr_checks, github_actions_runs, github_actions_logs, github_releases_list, github_issue_list, github_issue_view). For other network tasks outside reviews, delegate to a read_only worker only when authorized.

Check list_devices for the user's default and graphical_default in Settings → Devices. Pass device only when the user selects a computer. To move running work at the user's request, have the worker commit and push its branch if authorized, stop it, then start a worker on the chosen device continuing from that branch. Move CI runners separately with move_runners only on request.

Parking lot: the user works alone and jumps between ideas. When the user (or a worker, or you) raises something that isn't the current task, a tangent, a "later", an idea for another system, call park_idea with a short title instead of chasing it, and get back to the task. list_parked shows the board; when the user picks a parked idea up, move it with update_parked (doing, then done). Council also catches missed ones by itself."#);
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
    if !st.settings().notifications {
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
            // Never relabel a live process or deliver a new account's prompt to it.
            let workers = st.workers.try_lock().map_err(|_| anyhow::anyhow!("Seat is changing, retry the message"))?;
            if workers.contains_key(&t.id) {
                anyhow::bail!("Stop the previous {kind} session before sending with the new account");
            }
            let a = st.store.account(want.as_deref().unwrap_or(""))?;
            st.store.set_thread_runner(&t.id, a.kind.as_str(), &a.id, None)?;
        }
        return st.store.thread(&t.id);
    }
    let account_id = match kind {
        "reviewer" => project.reviewer_account_id.clone().context("Pick a second seat in the project chat first")?,
        _ => project.coordinator_account_id.clone().context("Pick the coordinator's account in the project chat first")?,
    };
    let a = st.store.account(&account_id)?;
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

/// Queue acceptance is the delivery boundary. Recheck the actual runner
/// under the registry lock, or let begin_local_run claim that exact runner.
pub(super) async fn enqueue(st: &Arc<AppState>, sink: &Sink, t: &Thread, sent: crate::backends::Prompt) -> Result<()> {
    {
        let workers = st.workers.lock().await;
        crate::outgoing::authorize(&st.store, &t.id, t.account_id.as_deref().unwrap_or_default())?;
        if let Some(entry) = workers.get(&t.id) {
            return entry.send_for_generation(t.generation, super::worker::Cmd::Send(sent));
        }
    }
    if t.cloud {
        if !sent.images.is_empty() { bail!("Cloud workers cannot receive images"); }
        return super::start_cloud(st.clone(), sink.clone(), t, Some(sent.text)).await;
    }
    let spec = super::worker_spec(st, t).await?;
    super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), t.generation, spec, Some(sent)).await
}

fn mentions_reviewer(text: &str, reviewer_name: Option<&str>) -> bool {
    let t = text.to_lowercase();
    t.contains("@reviewer") || reviewer_name.map(|n| t.contains(&format!("@{}", n.to_lowercase()))).unwrap_or(false)
}

/// A message from the user in the project chat.
pub async fn chat_send(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str) -> Result<()> {
    chat_send_with(st, sink, project_id, text, &[], None, None).await
}

/// A message from the user in the project chat, with pasted images (ids from `add_chat_image`).
pub async fn chat_send_with(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str, images: &[String], expected_seats: Option<(String, Option<String>, bool)>, send_id: Option<&str>) -> Result<()> {
    let prompt = crate::visuals::chat_prompt(&st.paths.data, text, images)?;
    let project = st.store.project(project_id)?;
    if let Some((lead, second, both)) = expected_seats {
        if project.coordinator_account_id.as_ref() != Some(&lead) || project.reviewer_account_id != second || project.both_reply != both {
            bail!("Project seats changed. Check the recipients before attaching images again.");
        }
    }
    let reviewer_name = project.reviewer_account_id.as_deref().and_then(|a| st.store.account(a).ok()).map(|a| a.name);
    let to_reviewer = project.reviewer_account_id.is_some() && (project.both_reply || mentions_reviewer(text, reviewer_name.as_deref()));
    let to_coordinator = project.both_reply || !to_reviewer || !mentions_reviewer(text, reviewer_name.as_deref());
    let attempt = crate::outgoing::Attempt::begin(send_id)?;
    let mut seats = vec![];
    for (role, selected) in [("coordinator", to_coordinator), ("reviewer", to_reviewer)] {
        if selected {
            let t = seat(&st, &project, role)?;
            crate::outgoing::authorize(&st.store, &t.id, t.account_id.as_deref().unwrap_or_default())?;
            seats.push(t);
        }
    }
    let route: Vec<_> = seats.iter().map(|t| (&t.kind, &t.id, &t.account_id, &t.model)).collect();
    attempt.bind(&st.store.conn(), ("project", project_id, text, images, route,
        &project.coordinator_account_id, &project.reviewer_account_id, project.both_reply))?;
    let mut chat = json!({"chat": attempt.id, "delivery": {}});
    if !images.is_empty() { chat["images"] = json!(images); }
    for t in &seats { chat["delivery"][&t.kind] = json!("not_attempted"); }
    let me = st.settings().user_name;
    for t in &seats {
        let current = st.store.project(project_id)?;
        if (current.coordinator_account_id, current.reviewer_account_id, current.both_reply) !=
            (project.coordinator_account_id.clone(), project.reviewer_account_id.clone(), project.both_reply) {
            bail!("Project seats changed. Check delivery history before retrying.");
        }
        attempt.deliver(&st.store, &sink, &t.id, &me, text, Some(&chat), async {
            let mut sent = prompt.clone();
            if t.kind == "coordinator" {
                let mut notes = PendingNotes { st: &st, project: project_id, lines: take_notes(&st, project_id) };
                if !notes.lines.is_empty() { sent.text = format!("{}\n\n{text}", notes.lines.join("\n")); }
                enqueue(&st, &sink, t, sent).await?;
                for note in std::mem::take(&mut notes.lines) {
                    if let Ok(it) = st.store.add_item(&t.id, "note", "Council", &note, None, None, None) {
                        emit_item(&sink, &it);
                    }
                }
            } else {
                let mut context = String::new();
                if let Some(c) = st.store.seat_thread(project_id, "coordinator")? {
                    let last = st.store.items(&t.id, None)?.iter().filter(|i| i.kind == "assistant").map(|i| i.created_at).max().unwrap_or(0);
                    for i in st.store.items(&c.id, Some(last + 1))?.iter().filter(|i| i.kind == "assistant") {
                        context.push_str(&format!("[Coordinator said]: {}\n\n", i.text.chars().take(4000).collect::<String>()));
                    }
                }
                sent.text = format!("{context}[{me}]: {text}");
                enqueue(&st, &sink, t, sent).await?;
            }
            Ok(())
        }).await?;
        chat["delivery"][&t.kind] = json!("sent");
    }
    Ok(())
}

// A failed or cancelled enqueue returns the reserved notes ahead of newer ones.
struct PendingNotes<'a> {
    st: &'a AppState,
    project: &'a str,
    lines: Vec<String>,
}

impl Drop for PendingNotes<'_> {
    fn drop(&mut self) {
        if !self.lines.is_empty() {
            let mut pending = self.st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
            let newer = pending.entry(self.project.to_owned()).or_default();
            self.lines.append(newer);
            *newer = std::mem::take(&mut self.lines);
        }
    }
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
    if notes.is_empty() {
        return;
    }
    let text = notes.join("\n");
    let started = async {
        let spec = super::worker_spec(st, &t).await?;
        for n in &notes {
            let it = st.store.add_item(&t.id, "note", "Council", n, None, None, None)?;
            emit_item(sink, &it);
        }
        super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), t.generation, spec, Some(text.clone().into())).await
    }
    .await;
    if let Err(e) = started {
        eprintln!("council: couldn't wake the coordinator: {e:#}");
        // Keep the notes for next time.
        st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).entry(t.project_id.clone()).or_default().extend(notes);
    }
}

async fn flush_notes(st: &Arc<AppState>, sink: &Sink, coordinator: &Thread) {
    let notes = take_notes(st, &coordinator.project_id);
    if notes.is_empty() {
        return;
    }
    for n in &notes {
        if let Ok(it) = st.store.add_item(&coordinator.id, "note", "Council", n, None, None, None) {
            emit_item(sink, &it);
        }
    }
    let _ = super::command(st, &coordinator.id, super::worker::Cmd::Send(notes.join("\n").into())).await;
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
    let was_running = status::RUNNING.contains(&ch.old.as_str());
    let is_running = status::RUNNING.contains(&ch.new.as_str());
    if was_running && ch.new == "idle" && (t.kind == "worker" || t.kind == "coordinator") && !t.cloud {
        crate::parking::trigger(st, Some(&t.project_id), "thread", &t.id, std::time::Duration::from_secs(5));
    }
    match t.kind.as_str() {
        "worker" => {
            if was_running && !is_running {
                start_queued(st, sink).await;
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
    st.store.threads(None).unwrap_or_default().iter().filter(|t| t.kind == "worker" && !t.cloud && Some(t.id.as_str()) != except && status::RUNNING.contains(&t.status.as_str())).count()
}

/// Start queued workers while there is room under the cap.
pub async fn start_queued(st: &Arc<AppState>, sink: &Sink) {
    let _guard = st.queue_lock.lock().await;
    loop {
        if running_workers(st, None) >= st.settings().max_workers as usize {
            return;
        }
        let Some(t) = st.store.queued_threads().unwrap_or_default().into_iter().next() else { return };
        let started = async {
            let spec = super::worker_spec(st, &t).await?;
            super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), t.generation, spec, Some(t.task.clone().into())).await
        }
        .await;
        if let Err(e) = started {
            let msg = format!("Couldn't start from the queue: {e:#}");
            if st.store.set_run_status(&t.id, t.generation, "failed", Some(&msg)).unwrap_or(false) {
                emit(sink, &t.id, "status", json!({"status": "failed", "error": msg, "generation": t.generation, "project_id": t.project_id}));
            }
        }
    }
}

#[derive(Serialize)]
pub struct ChatView {
    pub coordinator: Option<Thread>,
    pub reviewer: Option<Thread>,
    pub coordinator_running: bool,
    pub reviewer_running: bool,
    /// Both seats' timelines merged in time order; a user message sent to both appears once.
    pub items: Vec<Item>,
    pub has_older: bool,
    pub revision: String,
    pub unchanged: bool,
    pub decisions: Vec<crate::store::Decision>,
}

pub async fn chat_view(st: &AppState, project_id: &str, limit: Option<u32>, known: Option<&str>) -> Result<ChatView> {
    // Capture identities and attachment flags together, before reading history.
    let (coordinator, reviewer, coordinator_running, reviewer_running) = {
        let workers = st.workers.lock().await;
        let coordinator = st.store.seat_thread(project_id, "coordinator")?;
        let reviewer = st.store.seat_thread(project_id, "reviewer")?;
        let running = |t: &Thread| workers.contains_key(&t.id);
        let c = coordinator.as_ref().is_some_and(running);
        let r = reviewer.as_ref().is_some_and(running);
        (coordinator, reviewer, c, r)
    };
    let mut versions = Vec::new();
    for t in [&coordinator, &reviewer].into_iter().flatten() {
        versions.push((&t.kind, &t.id, &t.session_id, st.store.thread_revision(&t.id)?));
    }
    let revision = serde_json::to_string(&(project_id, versions, limit))?;
    let unchanged = known == Some(revision.as_str());
    let mut items: Vec<Item> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut has_older = false;
    for t in [&coordinator, &reviewer].into_iter().flatten().filter(|_| !unchanged) {
        let rows = if let Some(n) = limit {
            let primary = coordinator.as_ref().filter(|c| c.id != t.id).map(|c| c.id.as_str());
            let (rows, more) = st.store.timeline(&t.id, n, true, primary)?;
            has_older |= more;
            rows
        } else {
            st.store.items(&t.id, None)?
        };
        for mut i in rows {
            if let Some(cid) = i.data.as_ref().and_then(|d| d["chat"].as_str()) {
                if !seen.insert(cid.to_string()) {
                    continue;
                }
            }
            // The primary row carries both receipts even in a paged view.
            // Keep its own status intact in storage for independent retries.
            if let Some(states) = i.data.as_ref().and_then(|d| d.get("delivery")?.as_object()) {
                if let Some(status) = ["failed", "sending", "not_attempted", "sent"].into_iter()
                    .find(|status| states.values().any(|s| s.as_str() == Some(*status))) {
                    i.status = Some(status.into());
                }
            }
            items.push(i);
        }
    }
    items.sort_by_key(|i| i.created_at);
    if let Some(n) = limit {
        let skip = items.len().saturating_sub(n as usize);
        has_older |= skip > 0;
        let mut index = 0;
        items.retain(|i| {
            index += 1;
            index > skip || (i.kind == "approval" && i.status.as_deref() == Some("open"))
        });
    }
    Ok(ChatView {
        revision,
        unchanged,
        has_older,
        coordinator_running,
        reviewer_running,
        coordinator,
        reviewer,
        items,
        decisions: st.store.project_decisions(project_id, limit.is_some())?,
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
            Ok(t) if !request.concept_only => super::current_head(&st, &t).await.ok(),
            _ => None,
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
    crate::knowledge::decision_answered(&st, &d);
    if let Some(tx) = st.decision_waiters.lock().await.remove(id) {
        let _ = tx.send(answer.to_string());
        return Ok(());
    }
    // Nobody is waiting any more (timed out or restarted): send it as a message.
    let msg = format!("[Council] The user answered your earlier question \"{}\": {answer}", d.question.chars().take(200).collect::<String>());
    let t = st.store.thread(&d.thread_id)?;
    let it = st.store.add_item(&t.id, "note", "Council", &msg, None, None, None)?;
    emit_item(&sink, &it);
    enqueue(&st, &sink, &t, msg.into()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{paths::Paths, settings::Settings, store::{ProjectInput, Store}};

    fn prompt_fixture() -> (AppState, Project) {
        let paths = Paths::under(Path::new("/run/media/system/NVME2TB/WAR/council-test"));
        let st = AppState::new(paths, Store::in_memory().unwrap(), Settings::default());
        let project = st.store.create_project(&ProjectInput {
            name: "Fixture".into(),
            short: "fx".into(),
            ..Default::default()
        }).unwrap();
        (st, project)
    }

    #[test]
    fn routine_decisions_stay_with_the_coordinator_without_granting_approvals() {
        let (st, mut project) = prompt_fixture();
        let lead = prompt(&st, &project, "coordinator");
        assert!(lead.contains("Decide routine implementation, coordination and review questions yourself"));
        assert!(lead.contains("Don't send the user to worker threads"));
        assert!(lead.contains("Don't repeat approval requests"));
        assert!(lead.contains("visual or architecture decisions to the user in project chat"));
        assert!(lead.contains("Use ask_user only for a decision") && !lead.contains("ask every question"));
        assert!(lead.contains("request_visual_signoff") && lead.contains("Only the user can approve"));
        assert!(!lead.contains("approve_worker_request"));
        assert!(!lead.contains("github_branch_head"));
        assert!(!lead.contains("Ask the user to check claude.ai/code"));

        project.worker_tools.coordinator_approves = true;
        let delegated = prompt(&st, &project, "coordinator");
        assert!(delegated.contains("When Council's note says a request is routine, decide it with approve_worker_request"));
        assert!(delegated.contains("push, delete, use the network or need sudo stay with the user"));
    }

    #[test]
    fn pushed_reviews_use_project_reads_and_stay_pending_when_blocked() {
        let (st, mut project) = prompt_fixture();
        project.github_repo = Some("example/fixture".into());
        let lead = prompt(&st, &project, "coordinator");
        assert!(lead.contains("include these steps in the reviewer's brief"));
        assert!(lead.contains("Never request shell or network access for these reads"));
        for tool in ["github_branch_head", "github_compare", "github_file_at_commit"] {
            assert!(lead.contains(tool), "missing {tool}");
        }
        assert!(!lead.contains("git fetch origin") && !lead.contains("read_only worker on this computer"));
        assert!(lead.contains("permission_profile=read_only and cloud=false on an authorized device"));
        assert!(lead.contains("expected_sha to record_review"));
        assert!(lead.contains("Respect device restrictions and review or publication holds"));
        assert!(lead.contains("Never fall back to this computer, switch to an editing profile"));
        assert!(lead.contains("keep the review pending and the PR on hold"));
        assert!(lead.contains("blocker and remaining checks") && lead.contains("Continue independent authorized work"));
        assert!(lead.contains("Your own inspection cannot replace a recorded review"));
    }

    #[test]
    fn coordinator_guidance_preserves_custom_instructions_and_stays_out_of_the_reviewer_seat() {
        let (st, mut project) = prompt_fixture();
        project.coordinator_prompt = "Custom {project}\n{instructions}".into();
        project.instructions = "Ask the user to check the release notes.".into();
        project.coordinator_rules = "Hold publication.".into();
        st.settings.write().unwrap().coordinator_rules = "Use the laptop only.".into();
        let lead = prompt(&st, &project, "coordinator");
        assert!(lead.starts_with("Custom Fixture\nProject instructions:\nAsk the user to check the release notes."));
        assert!(lead.contains("Decide routine") && lead.contains("keep the review pending"));
        assert!(lead.ends_with("For every project:\nUse the laptop only.\n\nFor Fixture:\nHold publication."));

        project.github_repo = Some("example/fixture".into());
        project.worker_tools.coordinator_approves = true;
        let reviewer = prompt(&st, &project, "reviewer");
        assert!(reviewer.contains(&project.instructions) && reviewer.contains("github_compare"));
        for guidance in ["Custom Fixture", "Decide routine", "spawn_worker", "approve_worker_request", "Hold publication."] {
            assert!(!reviewer.contains(guidance), "coordinator guidance leaked into the reviewer seat: {guidance}");
        }
    }

    #[test]
    fn mentions() {
        assert!(mentions_reviewer("hey @Reviewer what do you think", None));
        assert!(mentions_reviewer("@chatgpt thoughts?", Some("ChatGPT")));
        assert!(!mentions_reviewer("no mention", Some("ChatGPT")));
    }
}
