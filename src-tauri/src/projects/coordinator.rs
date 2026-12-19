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
        out.push_str("\n\nReview before PRs: when a worker's work is ready, start a read_only worker (usually Codex) whose task is to review that worker's branch against its base; it records its verdict with record_review. If it fails, send the findings to the worker with message_worker and review again after the fix. When the latest review passed on the branch's current commit, call open_pr for that worker (or tell the worker to). Council refuses open_pr without a passing review of the current commit. Prefer edit_in_worktree for workers: edit_and_push lets them open PRs without review, and the repo may auto-merge PRs once CI passes.\n\nGraphical work (models, textures, animation, UI art, levels): start those workers with visual=true. They make concept art first and ask the user to approve it, post progress images as they go, and need the user's visual sign-off on the finished look as well as a passing review before open_pr works. You can share images too (share_media with the worker's id) and ask for sign-off (request_visual_signoff). Don't approve visuals yourself: only the user does.\n\nCloud workers: Codex workers can run as Codex cloud tasks (spawn_worker cloud=true; the project may make it the default). They build and test on OpenAI's machines instead of this computer, so prefer them for coding and testing. They can't use Council's tools or the user's local apps (Blender, Gaea, Cascadeur, Tripo in the browser), so graphical and local-tool work runs on this computer. A cloud worker pushes its branch; Council notes the branch and commit when it finishes. Review it with a read_only worker on this computer (it can read the pushed branch as origin/<branch> after `git fetch origin <branch>` if allowed, or ask the user), then open_pr.");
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
    let account = match kind {
        "reviewer" => project.reviewer_account_id.as_deref().context("Pick a second seat in the project chat first")?,
        "coordinator" => project.coordinator_account_id.as_deref().context("Pick the coordinator's account in the project chat first")?,
        _ => bail!("Unknown project seat"),
    };
    let t = match st.store.seat_thread(&project.id, kind)? {
        Some(t) => t,
        None => {
            let files = super::files::dir(&st.paths.data, &project.id);
            crate::paths::private_dir(&files)?;
            let dir = project.repo_path.as_deref().map(Path::new).unwrap_or(&files);
            st.store.acquire_seat(&project.id, kind, account, &dir.to_string_lossy())?
        }
    };
    if t.account_id.as_deref() == Some(account) {
        return Ok(t);
    }
    let workers = st.workers.try_lock().map_err(|_| anyhow::anyhow!("Seat is changing, retry the message"))?;
    if workers.contains_key(&t.id) {
        bail!("Stop the previous {kind} session before sending with the new account");
    }
    st.store.reassign_seat(&t, account)
}

/// Put an item on a thread's timeline and send text to its session, starting it if needed.
pub async fn deliver(st: &Arc<AppState>, sink: &Sink, thread_id: &str, item_kind: &str, label: &str, shown: &str, sent: &str, data: Option<serde_json::Value>) -> Result<()> {
    let it = st.store.add_item(thread_id, item_kind, label, shown, data.as_ref(), None, None)?;
    emit_item(sink, &it);
    enqueue(st, sink, thread_id, sent, || Ok(())).await
}

async fn enqueue(st: &Arc<AppState>, sink: &Sink, thread_id: &str, sent: &str, check: impl FnOnce() -> Result<()>) -> Result<()> {
    if super::is_running(st, thread_id).await {
        super::command_checked(st, thread_id, super::worker::Cmd::Send(sent.to_string()), check).await
    } else {
        let t = st.store.thread(thread_id)?;
        let spec = super::worker_spec(st, &t).await?;
        let owner = spec.account.id.clone();
        super::worker::spawn_checked(st.clone(), sink.clone(), &t, spec, Some(sent.to_string()), || {
            check()?;
            crate::outgoing::authorize(&st.store, thread_id, &owner)
        }).await
    }
}

// Compare whole stored names first. The longest current or former match
// wins, including names containing spaces or punctuation.
fn handle_matches(tail: &str, name: &str) -> bool {
    let Some(rest) = tail.strip_prefix(name) else { return false };
    static PROSE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"[\p{Terminal_Punctuation}\p{Pe}\p{Pf}…—]").unwrap()
    );
    for c in rest.chars() {
        // Prose can continue immediately after a sentence mark or closing
        // delimiter. Ambiguous ASCII punctuation still needs a boundary
        // (e.g. @Alex.old, @Alex:old and @Alex!old are not @Alex).
        if c.is_whitespace() || ")]}".contains(c)
            || (!c.is_ascii() && PROSE.is_match(c.encode_utf8(&mut [0; 4])))
        {
            return true;
        }
        if !mention_boundary(c) {
            return false;
        }
    }
    true
}

fn mention_boundary(c: char) -> bool {
    if c.is_whitespace() {
        return true;
    }
    if c.is_ascii() {
        return ".,:;!?()[]{}'\"".contains(c);
    }
    static PUNCTUATION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[\p{P}--\p{Pc}]").unwrap());
    PUNCTUATION.is_match(c.encode_utf8(&mut [0; 4]))
}

fn starts_mention(before: &str) -> bool {
    let mut chars = before.chars().rev();
    let Some(last) = chars.next() else { return true };
    // Quotes and other email-local punctuation may follow an opening
    // delimiter, as in ('@reviewer'), but stay attached to a local part.
    if "!?'{}".contains(last) {
        return chars.find(|c| !"!?'{}".contains(*c))
            .map_or(true, |c| mention_boundary(c) && c != '.');
    }
    mention_boundary(last)
}

fn reviewer_mentions(text: &str, current: Option<&str>, former: &[&str], unknown: bool) -> Result<bool> {
    let text = text.to_lowercase();
    let current = current.map(str::to_lowercase);
    // The exact alias is reserved for the configured seat, even when an
    // old account had that name. Longer former handles still take priority.
    let former: Vec<_> = former.iter().filter(|n| !n.eq_ignore_ascii_case("reviewer"))
        .map(|old| old.to_lowercase()).collect();
    let mut mentioned = false;
    for (i, _) in text.match_indices('@') {
        // Embedded @ in email addresses and identifiers is ordinary text.
        if !starts_mention(&text[..i]) {
            continue;
        }
        let tail = &text[i + 1..];
        if tail.is_empty() || tail.starts_with(char::is_whitespace) {
            continue;
        }
        let active = current.as_deref().into_iter().chain(["reviewer"])
            .filter(|name| handle_matches(tail, name)).map(str::len).max();
        let stale = former.iter().filter(|name| handle_matches(tail, name)).map(String::len).max();
        if stale.is_some() && stale >= active {
            bail!("That reviewer changed. Check the recipient and update the mention before sending.");
        }
        if active.is_some() {
            mentioned = true;
        } else if unknown {
            bail!("A previous reviewer was removed. Check the mention before sending.");
        }
    }
    Ok(mentioned)
}

#[derive(Debug, PartialEq, Serialize)]
struct ProjectRoute {
    both: bool,
    recipients: Vec<(&'static str, String)>,
}

impl ProjectRoute {
    fn current(store: &crate::store::Store, project: &Project, text: &str) -> Result<Self> {
        let reviewer = project.reviewer_account_id.as_deref();
        let mentioned = if text.contains('@') {
            let name = reviewer.map(|id| store.account_name(id)).transpose()?.flatten();
            let former = store.former_reviewers(&project.id)?;
            let unknown = former.iter().any(|(_, old)| old.is_empty())
                || reviewer.is_some_and(|id| name.is_none() && !former.iter().any(|(a, _)| a == id));
            let stale: Vec<_> = former.iter()
                .filter(|(id, old)| !old.is_empty() && (reviewer != Some(id.as_str())
                    || !name.as_ref().is_some_and(|n| n.to_lowercase() == old.to_lowercase())))
                .map(|(_, old)| old.as_str()).collect();
            reviewer_mentions(text, name.as_deref(), &stale, unknown)?
        } else {
            false
        };
        let mut recipients = vec![];
        if project.both_reply || !mentioned {
            let id = project.coordinator_account_id.as_deref().context("Pick a coordinator account before sending")?;
            recipients.push(("coordinator", store.account(id)?.id));
        }
        if mentioned || (project.both_reply && reviewer.is_some()) {
            let id = reviewer.context("Pick a reviewer account before sending")?;
            recipients.push(("reviewer", store.account(id)?.id));
        }
        Ok(Self { both: project.both_reply, recipients })
    }

    fn check(&self, store: &crate::store::Store, project: &str, text: &str) -> Result<()> {
        if *self != Self::current(store, &store.project(project)?, text)? {
            bail!("Recipients changed during delivery. Check delivery history before retrying.");
        }
        Ok(())
    }
}

/// A message from the user in the project chat.
pub async fn chat_send(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str) -> Result<()> {
    chat_send_with(st, sink, project_id, text, &[]).await
}

/// A message from the user in the project chat, with pasted images (ids from `add_chat_image`).
pub async fn chat_send_with(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str, images: &[String]) -> Result<()> {
    chat_send_with_reply(st, sink, project_id, text, images, None, None).await
}

pub async fn chat_send_with_reply(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str, images: &[String], reply_to: Option<&crate::replies::Target>, send_id: Option<&str>) -> Result<()> {
    let reply = crate::replies::resolve(&st.store, crate::replies::Conversation::Project(project_id), reply_to)?;
    let files: Vec<std::path::PathBuf> = images.iter().map(|id| crate::visuals::chat_image(&st.paths.data, id).map(|(p, _)| p).context("A pasted image went missing; paste it again")).collect::<Result<_>>()?;
    if images.len() > 10 {
        bail!("At most 10 images per message");
    }
    if files.is_empty() {
        crate::chats::validate_prompt(text)?;
    }
    let marks: String = files.iter().map(|p| format!("\n{}", crate::backends::image_marker(p))).collect();
    let project = st.store.project(project_id)?;
    let route = ProjectRoute::current(&st.store, &project, text)?;
    let attempt = crate::outgoing::Attempt::begin(send_id, ("project", project_id, text, images, reply_to))?;
    st.store.bind_route(&attempt.id, Some(project_id), None, None, &serde_json::to_string(&route)?)?;
    let mut seats = Vec::new();
    for (role, account) in &route.recipients {
        let t = seat(&st, &project, role)?;
        crate::outgoing::authorize(&st.store, &t.id, account)?;
        seats.push(t);
    }
    let ids = seats.iter().map(|t| &t.id).collect::<Vec<_>>();
    st.store.bind_route(&format!("{}:seats", attempt.id), Some(project_id), None, None, &serde_json::to_string(&ids)?)?;
    let roles = seats.iter().map(|t| &t.kind).collect::<Vec<_>>();
    let mut names = json!({});
    let mut delivery = json!({});
    for (role, account) in &route.recipients {
        delivery[*role] = json!("not_attempted");
        names[*role] = json!(st.store.account(account)?.name);
    }
    let mut chat = json!({"chat": attempt.id, "recipients": roles, "recipient_names": names, "delivery": delivery});
    if !images.is_empty() {
        chat["images"] = json!(images);
    }
    let me = st.settings().user_name;
    let body = crate::replies::context(text, reply.as_ref());
    if let Some(q) = reply {
        chat["reply"] = json!(q);
    }
    if let Some(c) = seats.iter().find(|t| t.kind == "coordinator") {
        route.check(&st.store, project_id, text)?;
        attempt.deliver(&st.store, &sink, &c.id, &me, text, Some(&chat), async {
            let notes = PendingNotes::take(&st, c);
            let sent = if notes.lines.is_empty() { format!("{body}{marks}") } else { format!("{}\n\n{body}{marks}", notes.lines.join("\n")) };
            enqueue(&st, &sink, &c.id, &sent, || route.check(&st.store, project_id, text)).await?;
            notes.accepted(&sink, &c.id);
            Ok(())
        }).await?;
        chat["delivery"]["coordinator"] = json!("sent");
    }
    if let Some(r) = seats.iter().find(|t| t.kind == "reviewer") {
        route.check(&st.store, project_id, text)?;
        // The reviewer sees what the coordinator said since the reviewer last spoke.
        let mut context = String::new();
        if let Some(c) = st.store.seat_thread(project_id, "coordinator")? {
            let last_r = st.store.items(&r.id, None)?.iter().filter(|i| i.kind == "assistant").map(|i| i.created_at).max().unwrap_or(0);
            for i in st.store.items(&c.id, Some(last_r + 1))?.iter().filter(|i| i.kind == "assistant") {
                context.push_str(&format!("[Coordinator said]: {}\n\n", i.text.chars().take(4000).collect::<String>()));
            }
        }
        let sent = format!("{context}[{me}]: {body}{marks}");
        attempt.deliver(&st.store, &sink, &r.id, &me, text, Some(&chat), enqueue(&st, &sink, &r.id, &sent, || route.check(&st.store, project_id, text))).await?;
    }
    route.check(&st.store, project_id, text)
}

pub(super) fn note_key(c: &Thread) -> (String, Option<String>) {
    (c.project_id.clone(), c.account_id.clone())
}

// While a send is awaiting its queue, other notes can arrive. Return the
// reserved batch ahead of them on failure or cancellation. Once the queue
// accepts it, history errors must never cause a second delivery.
struct PendingNotes<'a> {
    st: &'a AppState,
    key: (String, Option<String>),
    lines: Vec<String>,
}

impl<'a> PendingNotes<'a> {
    fn take(st: &'a AppState, c: &Thread) -> Self {
        let key = note_key(c);
        let lines = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).remove(&key).unwrap_or_default();
        Self { st, key, lines }
    }

    fn accepted(mut self, sink: &Sink, thread: &str) {
        for line in std::mem::take(&mut self.lines) {
            match self.st.store.add_item(thread, "note", "Council", &line, None, None, None) {
                Ok(item) => emit_item(sink, &item),
                Err(e) => eprintln!("council: could not record delivered note: {e:#}"),
            }
        }
    }
}

impl Drop for PendingNotes<'_> {
    fn drop(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        let mut pending = self.st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
        let newer = pending.entry(self.key.clone()).or_default();
        self.lines.append(newer);
        *newer = std::mem::take(&mut self.lines);
    }
}

/// Tell the coordinator something happened. Delivered now if it is idle, otherwise held until it is.
pub async fn note(st: &Arc<AppState>, sink: &Sink, project_id: &str, text: String) {
    let Ok(Some(c)) = st.store.seat_thread(project_id, "coordinator") else { return };
    st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).entry(note_key(&c)).or_default().push(text);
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
    // Reject stale seats before preparing a launch, then repeat the check
    // under the worker lock after asynchronous setup.
    let Some(owner) = t.account_id.as_deref() else { return };
    if crate::outgoing::authorize(&st.store, &t.id, owner).is_err() {
        return;
    }
    let notes = PendingNotes::take(st, &t);
    if notes.lines.is_empty() {
        return;
    }
    let started = async {
        let spec = super::worker_spec(st, &t).await?;
        anyhow::ensure!(spec.account.id == owner, "Coordinator account changed");
        super::worker::spawn_checked(st.clone(), sink.clone(), &t, spec, Some(notes.lines.join("\n")),
            || crate::outgoing::authorize(&st.store, &t.id, owner)).await
    }.await;
    match started {
        Ok(()) => notes.accepted(sink, &t.id),
        Err(e) => eprintln!("council: couldn't wake the coordinator: {e:#}"),
    }
}

async fn flush_notes(st: &Arc<AppState>, sink: &Sink, coordinator: &Thread) {
    let notes = PendingNotes::take(st, coordinator);
    if !notes.lines.is_empty() && super::command_checked(st, &coordinator.id, super::worker::Cmd::Send(notes.lines.join("\n")), || {
        crate::outgoing::authorize(&st.store, &coordinator.id, coordinator.account_id.as_deref().unwrap_or_default())
    }).await.is_ok() {
        notes.accepted(sink, &coordinator.id);
    }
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
            super::worker::spawn(st.clone(), sink.clone(), &t, spec, Some(t.task.clone())).await
        }
        .await;
        if let Err(e) = started {
            let msg = format!("Couldn't start from the queue: {e:#}");
            let _ = st.store.set_thread_status(&t.id, "failed", Some(&msg));
            emit(sink, &t.id, "status", json!({"status": "failed", "error": msg}));
        }
    }
}

#[derive(Serialize)]
pub struct ChatView {
    pub coordinator: Option<Thread>,
    pub reviewer: Option<Thread>,
    pub coordinator_running: bool,
    pub reviewer_running: bool,
    pub coordinator_runner: Option<super::seat_control::Runner>,
    pub reviewer_runner: Option<super::seat_control::Runner>,
    /// Both seats' timelines merged in time order; a user message sent to both appears once.
    pub items: Vec<Item>,
    pub decisions: Vec<crate::store::Decision>,
}

pub async fn chat_view(st: &AppState, project_id: &str) -> Result<ChatView> {
    let [(coordinator, coordinator_runner), (reviewer, reviewer_runner)] =
        super::seat_control::snapshot(st, project_id).await?;
    let mut rows = Vec::new();
    for t in [&coordinator, &reviewer].into_iter().flatten() {
        rows.extend(st.store.items(&t.id, None)?.into_iter().map(|i| (t.kind.as_str(), i)));
    }
    let items = crate::outgoing::merge_project(rows);
    Ok(ChatView {
        coordinator_running: coordinator_runner.is_some(),
        reviewer_running: reviewer_runner.is_some(),
        coordinator_runner,
        reviewer_runner,
        coordinator,
        reviewer,
        items,
        decisions: st.store.decisions(project_id)?,
    })
}

/// The user's answer to an `ask_user` question.
/// The user answered a visual sign-off: mark its images, and record it on the worker (with the commit it
/// covers, so open_pr can require a sign-off of the current work).
pub fn apply_signoff(st: &AppState, sink: &Sink, d: &crate::store::Decision, answer: &str) -> Result<()> {
    let Some(worker_id) = &d.signoff_for else { return Ok(()) };
    let approved = answer == "Approve";
    let feedback = (!approved && answer != "Request changes").then_some(answer);
    st.store.set_visuals_status(&d.images, if approved { "approved" } else { "changes" }, feedback)?;
    for v in &d.images {
        if let Ok(v) = st.store.visual(v) {
            sink("visual", json!({"visual": v}));
        }
    }
    let t = st.store.thread(worker_id)?;
    let commit = t.worktree_path.as_deref().and_then(|w| super::git::git(Path::new(w), &["rev-parse", "HEAD"]).ok()).map(|c| c.trim().to_string());
    let text = if approved { "You approved the visuals.".to_string() } else { format!("You asked for changes{}", feedback.map(|f| format!(": {f}")).unwrap_or_default()) };
    let it = st.store.add_item(worker_id, "signoff", "You", &text, Some(&json!({"approved": approved, "commit": commit, "images": d.images})), Some(if approved { "approved" } else { "changes" }), None)?;
    crate::projects::worker::emit(sink, worker_id, "item", json!({"item": it}));
    Ok(())
}

pub async fn answer_decision(st: Arc<AppState>, sink: Sink, id: &str, answer: &str) -> Result<()> {
    let answer = answer.trim();
    if answer.is_empty() || answer.len() > 4000 {
        bail!("Give an answer (up to 4,000 characters)");
    }
    let d = st.store.answer_decision(id, answer)?;
    sink("decision", json!({"decision": d}));
    crate::knowledge::decision_answered(&st, &d);
    if d.signoff_for.is_some() {
        apply_signoff(&st, &sink, &d, answer)?;
    }
    if let Some(tx) = st.decision_waiters.lock().await.remove(id) {
        let _ = tx.send(answer.to_string());
        return Ok(());
    }
    // Nobody is waiting any more (timed out or restarted): send it as a message.
    let msg = format!("[Council] The user answered your earlier question \"{}\": {answer}", d.question.chars().take(200).collect::<String>());
    deliver(&st, &sink, &d.thread_id, "note", "Council", &msg, &msg, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn automatic_notes_wait_for_the_original_authorized_owner() {
        use crate::{paths::Paths, store::{ProjectInput, Store}, projects::worker::Cmd};
        let root = Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = Arc::new(AppState::new(Paths::under(root), Store::in_memory().unwrap(), Default::default()));
        let s = &st.store;
        let a = s.add_account(BackendKind::Claude, "Original", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Replacement", None).unwrap();
        let mut input = ProjectInput {
            name: "Pinned".into(), short: "pn".into(), coordinator_account_id: Some(a.id.clone()), ..Default::default()
        };
        let p = s.create_project(&input).unwrap();
        let c = s.create_thread_kind(&p.id, "C", "-", "claude", &a.id, None, "read_only", "user", "coordinator").unwrap();
        s.set_thread_session(&c.id, Some("fixture")).unwrap();
        s.set_thread_status(&c.id, "stopped", None).unwrap();
        note(&st, &st.sink(), &p.id, "private".into()).await;
        for current in [None, Some(b.id.clone())] {
            input.coordinator_account_id = current;
            s.update_project(&p.id, &input).unwrap();
            wake(&st, &st.sink(), &c).await;
            assert!(st.workers.lock().await.is_empty());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(c.id.clone(), (a.id.clone(), c.generation, tx));
            flush_notes(&st, &st.sink(), &c).await;
            assert!(rx.try_recv().is_err());
            st.workers.lock().await.remove(&c.id);
            assert_eq!(st.pending_notes.lock().unwrap()[&note_key(&c)], ["private"]);
        }
        // Even moving the stored seat must not retarget the original batch.
        for account in [&b, &a] {
            input.coordinator_account_id = Some(account.id.clone());
            let project = s.update_project(&p.id, &input).unwrap();
            let current = seat(&st, &project, "coordinator").unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            st.workers.lock().await.insert(c.id.clone(), (account.id.clone(), current.generation, tx));
            flush_notes(&st, &st.sink(), &current).await;
            if account.id == a.id {
                assert!(matches!(rx.try_recv(), Ok(Cmd::Send(m)) if m == "private"));
            }
            assert!(rx.try_recv().is_err());
            st.workers.lock().await.remove(&c.id);
        }
        assert!(st.pending_notes.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_enqueue_restores_notes_once_and_preserves_newer_notes() {
        use crate::{paths::Paths, store::{ProjectInput, Store}, projects::worker::Cmd};
        use tokio::sync::mpsc::unbounded_channel;
        let root = Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = Arc::new(AppState::new(Paths::under(root), Store::in_memory().unwrap(), Default::default()));
        let a = st.store.add_account(BackendKind::Claude, "Fixture", None).unwrap();
        let p = st.store.create_project(&ProjectInput {
            name: "Notes".into(), short: "nt".into(), coordinator_account_id: Some(a.id.clone()), ..Default::default()
        }).unwrap();
        let c = st.store.create_thread_kind(&p.id, "C", "-", "claude", &a.id, None, "read_only", "user", "coordinator").unwrap();
        let (closed, rx) = unbounded_channel();
        drop(rx);
        st.workers.lock().await.insert(c.id.clone(), (a.id.clone(), c.generation, closed));
        let token = uuid::Uuid::new_v4().to_string();
        let send = || chat_send_with_reply(st.clone(), st.sink(), &p.id, "hello", &[], None, Some(&token));
        st.pending_notes.lock().unwrap().insert(note_key(&c), vec!["older".into()]);
        {
            let _reserved = PendingNotes::take(&st, &c);
            st.pending_notes.lock().unwrap().insert(note_key(&c), vec!["newer".into()]);
        }
        assert!(send().await.is_err());
        flush_notes(&st, &st.sink(), &c).await;
        assert_eq!(st.pending_notes.lock().unwrap()[&note_key(&c)], ["older", "newer"]);
        assert!(!st.store.items(&c.id, None).unwrap().iter().any(|i| i.kind == "note"));

        let (tx, mut rx) = unbounded_channel();
        st.workers.lock().await.insert(c.id.clone(), (a.id.clone(), c.generation, tx));
        send().await.unwrap();
        send().await.unwrap();
        flush_notes(&st, &st.sink(), &c).await;
        assert!(matches!(rx.try_recv(), Ok(Cmd::Send(m)) if m == "older\nnewer\n\nhello"));
        assert!(rx.try_recv().is_err());
        let notes: Vec<_> = st.store.items(&c.id, None).unwrap().into_iter().filter(|i| i.kind == "note").map(|i| i.text).collect();
        assert_eq!(notes, ["older", "newer"]);
        assert!(!st.pending_notes.lock().unwrap().contains_key(&note_key(&c)));
    }

    #[tokio::test]
    async fn partial_delivery_survives_reload_and_rejects_changed_recipients() {
        use crate::{paths::Paths, store::{ProjectInput, Store}};
        use tokio::sync::mpsc::unbounded_channel;
        let root = Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = Arc::new(AppState::new(Paths::under(root), Store::in_memory().unwrap(), Default::default()));
        let s = &st.store;
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let mut settings = ProjectInput {
            name: "Fixture".into(), short: "fx".into(), both_reply: true,
            coordinator_account_id: Some(a.id.clone()), reviewer_account_id: Some(b.id.clone()),
            ..Default::default()
        };
        let project = s.create_project(&settings).unwrap();
        let c = s.create_thread_kind(&project.id, "C", "-", "claude", &a.id, None, "read_only", "user", "coordinator").unwrap();
        let r = s.create_thread_kind(&project.id, "R", "-", "codex", &b.id, None, "read_only", "user", "reviewer").unwrap();
        let (tx, mut first) = unbounded_channel();
        st.workers.lock().await.insert(c.id.clone(), (a.id.clone(), c.generation, tx));
        let (closed, rx) = unbounded_channel();
        drop(rx);
        st.workers.lock().await.insert(r.id.clone(), (b.id.clone(), r.generation, closed));
        let token = uuid::Uuid::new_v4().to_string();
        let send = || chat_send_with_reply(st.clone(), st.sink(), &project.id, "hello", &[], None, Some(&token));
        assert!(send().await.is_err());
        assert!(first.try_recv().is_ok());
        let history = chat_view(&st, &project.id).await.unwrap().items;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].status.as_deref(), Some("failed"));
        let primary = s.items(&c.id, None).unwrap().remove(0);
        assert_eq!(primary.data.as_ref().unwrap()["delivery"]["reviewer"], "failed");
        assert_eq!(history[0].data.as_ref().unwrap()["delivery"], json!({"coordinator":"sent","reviewer":"failed"}));

        let (tx, mut second) = unbounded_channel();
        st.workers.lock().await.insert(r.id.clone(), (b.id.clone(), r.generation, tx));
        settings.both_reply = false;
        s.update_project(&project.id, &settings).unwrap();
        assert!(send().await.unwrap_err().to_string().contains("Recipients changed"));
        settings.both_reply = true;
        settings.reviewer_account_id = Some(a.id.clone());
        s.update_project(&project.id, &settings).unwrap();
        assert!(send().await.is_err());
        settings.coordinator_account_id = None;
        s.update_project(&project.id, &settings).unwrap();
        assert!(send().await.is_err());
        assert!(first.try_recv().is_err() && second.try_recv().is_err());

        settings.coordinator_account_id = Some(a.id.clone());
        settings.reviewer_account_id = Some(b.id.clone());
        s.update_project(&project.id, &settings).unwrap();
        let row = s.items(&r.id, None).unwrap().remove(0);
        // Simulate interruption after reserving a row, before recording the result.
        s.update_item(&row.id, None, None, Some("sending")).unwrap();
        assert!(send().await.unwrap_err().to_string().contains("uncertain"));
        let history = chat_view(&st, &project.id).await.unwrap().items;
        assert_eq!(history[0].data.as_ref().unwrap()["delivery"]["reviewer"], "sending");
        assert!(second.try_recv().is_err());
        s.update_item(&row.id, None, None, Some("failed")).unwrap();
        // The settings now match, but the old receiver was invalidated.
        assert!(send().await.unwrap_err().to_string().contains("Runner changed"));
        assert!(second.try_recv().is_err());
        let (tx, mut second) = unbounded_channel();
        st.workers.lock().await.insert(r.id.clone(), (b.id.clone(), s.thread(&r.id).unwrap().generation, tx));
        send().await.unwrap();
        assert!(first.try_recv().is_err() && second.try_recv().is_ok());
        let history = chat_view(&st, &project.id).await.unwrap().items;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].data.as_ref().unwrap()["delivery"], json!({"coordinator":"sent","reviewer":"sent"}));
        s.remove_account(&b.id).unwrap();
        assert!(send().await.is_err());
        assert!(first.try_recv().is_err() && second.try_recv().is_err());
    }

    #[test]
    fn legacy_missing_reviewer_stays_protected_after_clear_and_replacement() {
        use crate::store::{ProjectInput, Store};
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Third", None).unwrap();
        let mut settings = ProjectInput {
            name: "Legacy".into(), short: "lg".into(), coordinator_account_id: Some(a.id.clone()),
            reviewer_account_id: Some("deleted-before-upgrade".into()), both_reply: false, ..Default::default()
        };
        let mut p = s.create_project(&settings).unwrap();
        assert!(s.former_reviewers(&p.id).unwrap().is_empty());
        for reviewer in [settings.reviewer_account_id.clone(), None, Some(b.id.clone())] {
            settings.reviewer_account_id = reviewer;
            p = s.update_project(&p.id, &settings).unwrap();
            for text in ["@Second private", "only (@sEcOnD)", "@Third and @Second"] {
                assert!(ProjectRoute::current(&s, &p, text).is_err());
            }
            for text in ["ordinary", "Second draft", "contact me@Second.example", "meet @ noon"] {
                assert_eq!(ProjectRoute::current(&s, &p, text).unwrap().recipients, [("coordinator", a.id.clone())]);
            }
        }
        for text in ["@Third-old private", "@Third.old private", "@Third+old private"] {
            assert!(ProjectRoute::current(&s, &p, text).is_err());
        }
        for text in ["@reviewer check", "@Third check"] {
            assert_eq!(ProjectRoute::current(&s, &p, text).unwrap().recipients, [("reviewer", b.id.clone())]);
        }
        let other = s.create_project(&ProjectInput {
            name: "Other".into(), short: "ot".into(), coordinator_account_id: Some(a.id.clone()), ..Default::default()
        }).unwrap();
        assert!(ProjectRoute::current(&s, &other, "@Second").is_ok());
    }

    #[test]
    fn only_selected_project_recipients_must_still_exist() {
        use crate::store::{ProjectInput, Store};
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let mut p = s.create_project(&ProjectInput {
            name: "Routing".into(), short: "rt".into(), coordinator_account_id: Some(a.id.clone()),
            reviewer_account_id: Some(b.id.clone()), both_reply: false, ..Default::default()
        }).unwrap();
        p.coordinator_account_id = None;
        for text in ["@reviewer hello", "@second hello"] {
            assert_eq!(ProjectRoute::current(&s, &p, text).unwrap().recipients, [("reviewer", b.id.clone())]);
        }
        s.remove_account(&b.id).unwrap();
        p = s.project(&p.id).unwrap();
        assert_eq!(p.reviewer_account_id.as_ref(), Some(&b.id));
        for text in ["ordinary message", "contact me@example.org", "mail me@Second.example", "@Secondary", "@other"] {
            assert_eq!(ProjectRoute::current(&s, &p, text).unwrap().recipients, [("coordinator", a.id.clone())]);
        }
        for text in ["@reviewer check", "@Second private", "only (@sEcOnD), please"] {
            assert!(ProjectRoute::current(&s, &p, text).is_err());
        }
        let other = s.create_project(&ProjectInput {
            name: "Other".into(), short: "ot".into(), coordinator_account_id: Some(a.id.clone()), ..Default::default()
        }).unwrap();
        assert!(ProjectRoute::current(&s, &other, "@Second").is_ok());
        p.reviewer_account_id = None;
        assert!(ProjectRoute::current(&s, &p, "@Second private").is_err());
        p.reviewer_account_id = Some(b.id.clone());
        p.both_reply = true;
        assert!(ProjectRoute::current(&s, &p, "both").is_err());
    }

    #[test]
    fn reserved_alias_survives_a_former_account_named_reviewer() {
        use crate::store::{ProjectInput, Store};
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let old = s.add_account(BackendKind::Codex, "Reviewer", None).unwrap();
        let mut input = ProjectInput {
            name: "Alias".into(), short: "al".into(), coordinator_account_id: Some(a.id.clone()),
            reviewer_account_id: Some(old.id.clone()), both_reply: false, ..Default::default()
        };
        let p = s.create_project(&input).unwrap();
        s.remove_account(&old.id).unwrap();
        assert!(ProjectRoute::current(&s, &p, "@reviewer").is_err());
        let new = s.add_account(BackendKind::Codex, "Alex", None).unwrap();
        input.reviewer_account_id = Some(new.id.clone());
        let p = s.update_project(&p.id, &input).unwrap();
        for text in ["@reviewer check", "Hey (@REVIEWER), check", "@Alex: check"] {
            assert_eq!(ProjectRoute::current(&s, &p, text).unwrap().recipients, [("reviewer", new.id.clone())]);
        }
        for text in ["@reviewer-old", "@Reviewer.legacy", "@Reviewer+old", "@reviewer old"] {
            assert!(reviewer_mentions(text, Some("Alex"), &["Reviewer", "Reviewer old"], true).is_err());
        }
        assert!(!reviewer_mentions("me@reviewer.test", Some("Alex"), &["Reviewer"], true).unwrap());
        assert!(reviewer_mentions("@Reviewer!", Some("Alex"), &["Reviewer"], true).unwrap());
    }

    #[tokio::test]
    async fn punctuation_routes_to_only_the_mentioned_seat() {
        use crate::{paths::Paths, projects::worker::Cmd, store::{ProjectInput, Store}};
        use tokio::sync::mpsc::unbounded_channel;
        let root = Path::new("/run/media/system/NVME2TB/WAR/council-test");
        let st = Arc::new(AppState::new(Paths::under(root), Store::in_memory().unwrap(), Default::default()));
        let s = &st.store;
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Alex-old", None).unwrap();
        let p = s.create_project(&ProjectInput {
            name: "Fixture".into(), short: "fx".into(), both_reply: false,
            coordinator_account_id: Some(a.id.clone()), reviewer_account_id: Some(b.id.clone()),
            ..Default::default()
        }).unwrap();
        let c = s.acquire_seat(&p.id, "coordinator", &a.id, "-").unwrap();
        let r = s.acquire_seat(&p.id, "reviewer", &b.id, "-").unwrap();
        let (tx, mut coordinator) = unbounded_channel();
        st.workers.lock().await.insert(c.id, (a.id, c.generation, tx));
        let (tx, mut reviewer) = unbounded_channel();
        st.workers.lock().await.insert(r.id, (b.id, r.generation, tx));

        for text in [
            "Please check—@reviewer", "確認：@reviewer。", "確認：@Alex-old，", "「@Alex-old」", "…@REVIEWER!",
            "確認：@reviewer。次の質問", "('@reviewer')", "確認：@Alex-old，続き", "('@Alex-old')",
        ] {
            chat_send(st.clone(), st.sink(), &p.id, text).await.unwrap();
            assert!(matches!(reviewer.try_recv(), Ok(Cmd::Send(m)) if m.contains(text)));
            assert!(coordinator.try_recv().is_err());
        }
        for text in [
            "me+tag@reviewer", "me-@Alex-old", "id_@reviewer", "私@reviewer", "me!@reviewer。",
            "me'@reviewer", "me!'@Alex-old。続き", "me@reviewer。次の質問",
        ] {
            chat_send(st.clone(), st.sink(), &p.id, text).await.unwrap();
            assert!(matches!(coordinator.try_recv(), Ok(Cmd::Send(m)) if m == text));
            assert!(reviewer.try_recv().is_err());
        }

        let replacement = s.add_account(BackendKind::Codex, "Alex", None).unwrap();
        s.update_project(&p.id, &ProjectInput {
            name: "Fixture".into(), short: "fx".into(), both_reply: false,
            coordinator_account_id: p.coordinator_account_id, reviewer_account_id: Some(replacement.id),
            ..Default::default()
        }).unwrap();
        for text in ["確認：@Alex-old。", "—@Alex-old！", "確認：@Alex-old。次の質問", "('@Alex-old')"] {
            assert!(chat_send(st.clone(), st.sink(), &p.id, text).await.unwrap_err().to_string().contains("reviewer changed"));
            assert!(coordinator.try_recv().is_err());
            assert!(reviewer.try_recv().is_err());
        }
    }

    #[test]
    fn complete_reviewer_handles_preserve_punctuation_and_prose() {
        let alex = |text: &str| reviewer_mentions(text, Some("Alex"), &[], true);
        for text in ["Please check—@Alex-old", "…@reviewer.old", "@Alex-old private", "@Alex.old", "@alex+old", "@Alex/old", "@reviewer-old",
                     "(@Alex:old)", "@Alex!old", "@Alex·old", "@Alex‐old", "@Alex, @Alex-old", "@Alex#old", "@Alex🦀"] {
            assert!(alex(text).is_err(), "{text}");
        }
        for text in ["hey @Reviewer what do you think", "(@aLex), please", "@Alex: check", "@Alex!"] {
            assert!(alex(text).unwrap(), "{text}");
        }
        for text in ["please contact me@Alex-old.test", "a+tag@Alex", "meet @ noon", "no mention"] {
            assert!(!alex(text).unwrap(), "{text}");
        }
        assert!(reviewer_mentions("@Alex。旧。続き", Some("Alex"), &["Alex。旧"], false).is_err());
        assert!(reviewer_mentions("@Alex。旧。続き", Some("Alex。旧"), &["Alex"], false).unwrap());
        assert!(reviewer_mentions("@Alex-old private", Some("Alex-old"), &["Alex"], true).unwrap());
        assert!(reviewer_mentions("@Alex Smith, check", Some("Alex Smith"), &["Alex"], true).unwrap());
        assert!(reviewer_mentions("@Alex Smith, check", Some("Alex"), &["Alex Smith"], false).is_err());
    }
}
