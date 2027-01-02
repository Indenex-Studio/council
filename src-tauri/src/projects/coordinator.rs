//! The project chat: a coordinator (and optionally a second "reviewer" seat), notes from workers,
//! the worker cap and its queue, and desktop notifications.

use super::{net, status, worker::emit_item};
use crate::backends::{Account, BackendKind};
use crate::chats::Sink;
use crate::optimization::notices;
use crate::state::AppState;
use crate::store::{Item, Project, Thread};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_PROMPT: &str = r#"You are the coordinator for the project "{project}" in Council. You talk with the user in the project chat. The actual work is done by workers: Claude Code or Codex sessions that each run in their own git worktree and branch.

{instructions}

How to work:
- {split} Write a self-contained brief: the goal, the files or areas involved, constraints, and how to check it's done. Pass the paths it may change as files too: without them it reserves the whole project and other writers wait.
- Pick the backend per task ("claude" or "codex") by what each is good at, or as the user says.
- Don't do the work yourself. You are read-only: read code only to write good briefs and to check results.
- Keep the user updated in short messages that lead with results.
- You get "[Council]" notes when workers finish, fail, or wait for input. Use read_worker to check, message_worker to follow up, stop_worker when needed, and remove_unstarted_worker for a duplicate that never started. Don't poll. Settle stuck workers yourself: never ask the user to look for, stop, restart or mark a worker.
- At most {cap} workers run at once; extra ones wait in a queue.
{repo_rules}"#;

const SPLIT: &str = "Split the user's request into clear, independent tasks. Start one worker per task with spawn_worker.";
const ONE_OWNER: &str = "Give each thing the user asked for to one worker, started with spawn_worker, from the design to the pull request. Start several only for requests that are really independent of each other.";

/// Added to every coordinator's instructions, custom templates included, while one worker owns
/// each deliverable (`delivery`). Council enforces all of it; this says how to work with it.
const OWNERSHIP: &str = r#"

One owner per deliverable: a feature that touches several areas (shell, settings and chat, say) is one deliverable for one worker, on one branch that builds. It also does the review corrections, also those that come after it is done: message_worker opens a finished cloud worker again on its own branch. Give it all the files it needs, the wider folders the approved work may reach as scope, and the acceptance criteria. When it needs more, add files with expand_files instead of starting another worker. Unrelated requests still run at the same time.

Parts: add a second worker to a deliverable only for separable work that saves real time, with part_of, output, why_parallel and files the owner doesn't write. The owner takes the part into its branch. Never plan a chain of patches or a worker that only puts others' work together. Only when the owner can't go on, start a new worker with start_from_branch, in the cloud too, and write "(replaces T12)" with the owner's number in its title.

Reviews: Council starts them by itself once the owner has handed its commit in (ready_for_review, or its finish line). Checkpoints get none, so don't start a review for one, and don't add a manual review to an automatic one: Council refuses it. The first review lists every blocker as F1, F2 and so on, and Council sends them to the owner. Later rounds only check those and what the corrections touch. Problems that are none of this work's business go to the parking lot: start separate work for them if they matter. Read list_workers' deliverable for the owner, the stage, the blockers and who acts next, and don't repeat what it says is under way.

Decide yourself what is routine. Ask the user only about scope, looks they have to approve, lasting policy, spending, or something that can't be undone.

Pause: when the user says to stop or pause the project, call pause_project at once. Never work around a pause. Call resume_project only when they ask to go on."#;

pub const REVIEWER_PROMPT: &str = r#"You are the second seat ("reviewer") in the project chat for "{project}" in Council, next to the coordinator. You answer when the user mentions you or asks both seats to reply. You can read the repository, list and read workers, and read artifacts and files, but you don't start or steer workers.

{instructions}

Be a critical, concise second opinion: check the coordinator's plans and the workers' results, point out risks and mistakes, and say when you agree. Lead with your conclusion.
{repo_rules}"#;

/// Repo rules files shown to the coordinator (first 20,000 characters).
fn repo_rules(project: &Project, files: &[&str]) -> String {
    let Some(repo) = &project.repo_path else { return String::new() };
    let mut out = String::new();
    for f in files {
        if let Ok(t) = std::fs::read_to_string(Path::new(repo).join(f)) {
            out.push_str(&format!("\nThe repository's {f} (follow it):\n{}\n", t.chars().take(20_000).collect::<String>()));
        }
    }
    out
}

/// The user's rules for the coordinator, for all projects and for this one.
fn user_rules(st: &AppState, project: &Project) -> String {
    let global = st.settings().coordinator_rules;
    let mut rules = vec![];
    if !global.trim().is_empty() {
        rules.push(format!("For every project:\n{}", global.trim()));
    }
    if !project.coordinator_rules.trim().is_empty() {
        rules.push(format!("For {}:\n{}", project.name, project.coordinator_rules.trim()));
    }
    if rules.is_empty() {
        return String::new();
    }
    format!("\n\nThe user's rules for you as coordinator (workers don't see these; follow them over Council's defaults above, but never past what Council or the user allows):\n{}", rules.join("\n\n"))
}

/// Everything the user wrote for the coordinator, for its regular check: whole, as in the chat.
pub(super) fn standing_rules(st: &AppState, project: &Project) -> String {
    let mut out = String::new();
    if !project.instructions.trim().is_empty() {
        out.push_str(&format!("\n\nProject instructions:\n{}", project.instructions.trim()));
    }
    let own = ["{instructions}", "{split}", "{repo_rules}"].iter().fold(project.coordinator_prompt.replace("{project}", &project.name).replace("{cap}", &st.settings().max_workers.to_string()), |t, x| t.replace(x, ""));
    if !own.trim().is_empty() {
        out.push_str(&format!("\n\nWhat the user wrote as your instructions in the project chat. Its limits and holds apply here too:\n{}", own.trim()));
    }
    let repo = repo_rules(project, &["COORDINATION.md"]);
    if !repo.is_empty() {
        out.push_str(&format!("\n{}", repo.trim_end()));
    }
    out + &user_rules(st, project)
}

pub fn prompt(st: &AppState, project: &Project, kind: &str) -> String {
    if crate::assistant::is(&project.id) {
        return crate::assistant::prompt(st, project);
    }
    let template = match kind {
        "reviewer" => REVIEWER_PROMPT,
        _ if !project.coordinator_prompt.trim().is_empty() => project.coordinator_prompt.as_str(),
        _ => DEFAULT_PROMPT,
    };
    let instructions = if project.instructions.trim().is_empty() { String::new() } else { format!("Project instructions:\n{}", project.instructions.trim()) };
    let mut out = template
        .replace("{project}", &project.name)
        .replace("{instructions}", &instructions)
        .replace("{split}", if super::delivery::on(st) { ONE_OWNER } else { SPLIT })
        .replace("{cap}", &st.settings().max_workers.to_string())
        .replace("{repo_rules}", &repo_rules(project, &["COORDINATION.md", "AGENTS.md", "CLAUDE.md"]));
    if project.github_repo.is_some() {
        out.push_str("\n\n");
        if kind == "coordinator" {
            out.push_str("For pushed branches use Council's built-in project GitHub reads yourself and include these steps in the reviewer's brief. Never request shell or network access for these reads. Only the independent reviewer records a verdict.\n");
        }
        out.push_str(super::GITHUB_REVIEW);
    }
    // Added after any custom template: how review and PRs work.
    if kind == "coordinator" {
        out.push_str(r#"

Decide routine implementation, coordination and review questions yourself within the user's instructions and existing permissions. Use search_knowledge, list_workers and read_worker first. Give workers decisions or authorized alternatives. Don't send the user to worker threads or provider sites for routine checks.

Treat [Council] notes as status updates. Respect holds and denials. Decide only open routine command requests explicitly delegated by Council. Leave user-only approvals to the existing controls. Never use ask_user to grant permission. Explain an essential blocker once in project chat. Don't repeat approval requests or duplicate pending cards. Never relay or schedule duplicate reminders for an unchanged blocker.

Answer every question the user asks, in a chat message, also when it comes in the middle of other work.

Bring consequential visual or architecture decisions to the user in project chat with trade-offs and a recommendation. Start independent work before asking. Use ask_user only for a decision the user needs to make, never in message text. Ask one question per card with 2 to 4 short options and one recommended, or omit options for free text. Wait for the answer on dependent work only.

When you mention a worker to the user, in a message or on a question card, name it and give its number from list_workers as T and the number, like "the save fix (T12)". Council turns T12 and "thread 12" into a link that opens that worker's thread. Write every number that way, never a bare "12". When the user has to step in, say what to do there, such as answering a request or pressing Mark done."#);
    }
    if kind == "coordinator" && super::delivery::on(st) {
        out.push_str(OWNERSHIP);
        if super::leads::can_start(st, project).is_ok() {
            out.push_str(super::leads::COORDINATOR);
        }
    }
    if kind == "coordinator" {
        out.push_str("\n\nThe user also has an assistant beside all projects. It builds cards, design parts, docs, parked ideas and Knowledge here when they ask it to, signed \"Assistant\", so look at what is there before you add your own, and keep changing these pages yourself when your work needs it. It can pass the user's requests on to you. Never write to it by yourself: only answer a question that Council shows you from it, with reply_to_assistant.");
    }
    if kind == "coordinator" && st.settings().web_research {
        out.push_str("\n\nWeb research: you can search the web and read pages yourself with your web search tool (docs, release notes, error messages, libraries, prices, how others solved something). Use it whenever an answer depends on facts outside the repo or may have changed recently, and cite the pages you used. For a bigger research question, start a read_only worker to dig in; read_only workers can search the web too.");
    }
    if kind == "coordinator" {
        // Whether the user wants to be asked is a setting, so it is never the coordinator's question.
        let publishing = match (st.settings().github_confirm_writes, st.settings().autonomous_handoffs) {
            (true, _) => "Pull requests: the user turned on \"Ask me before the coordinator changes anything on GitHub\", so call open_pr as soon as work is ready. Council then shows them its own card to allow it. Don't ask them in chat as well.",
            (false, true) => "Pull requests: the user has already approved opening them for all work that is ready. Council opens and updates them by itself within a minute, and tells you. When Council asks you to call open_pr, do it right away. Never ask the user whether to open a pull request, in a message or on a card.",
            (false, false) => "Pull requests: the user has already approved opening them for all work that is ready, so call open_pr as soon as it is. Never ask the user whether to open a pull request, in a message or on a card.",
        };
        out.push_str(&r#"

Check which reviews the current commit still needs. For each permitted review use spawn_worker with task_kind=review, review_of set to the target worker ID and permission_profile=read_only, and omit cloud: reviews of Codex cloud work run as Codex cloud tasks, which end their turn with a `COUNCIL_VERDICT: PASS|FAIL|BLOCKED <sha>` line that Council records for the head the reviewer started on (BLOCKED: its environment lacks a required tool, so the review is still owed and the worker has nothing to correct); reviews of work that ran on a computer run there. Let Council route reviews under its cross-provider policy. Honor explicit provider and account choices. Give the reviewer the worker ID, branch, base and known full SHA. Omit start_from_branch and issue. Have the reviewer inspect that exact commit against its base; a local reviewer passes the reviewed SHA as expected_sha to record_review, a cloud reviewer names it in its COUNCIL_VERDICT line. Send findings back with message_worker and review fixes again.

Read-only cloud work runs on Codex only, except reviews, which also run as Claude web sessions when Codex can't take them (Council reads the verdict from a commit on the reviewer's own branch). When Codex or an account is out of usage or nearly out, Council moves new workers and reviews to an account that has some left by itself, so start them as usual: don't hold work back for usage and don't ask the user to choose an account. Respect device restrictions and review or publication holds even after reminders. Never change devices, profiles or permissions to bypass a block. If no permitted reviewer can run or evidence is incomplete, keep the review pending and the PR on hold. Report the branch, known SHA, blocker and remaining checks once. Continue independent authorized work. Your own inspection cannot replace a recorded review.

Prefer edit_in_worktree for coding. Never use edit_and_push to skip review. {publishing} Work is ready when all required reviews passed on its current commit and all required visual approvals are in place. In a repository with a `cleared` label, Council also adds that label for the reviewed commit, and GitHub may then merge the PR by itself once its checks pass. When the user asks to hold work, call hold_pr with its worker right away, and again with hold=false when they let it go. For work that must not get a pull request of its own from the start (an experiment, a part that another branch takes in), pass hold_pr with the reason to spawn_worker. Never add `cleared` or merge yourself, and never suggest that the user add `cleared` or merge by hand: work without that label still lacks something, so get that instead, unless list_workers says that Council adds it by itself in a few minutes. When a review is lost or ends without a verdict, start another one with spawn_worker and review_of unless Council says it does. Only list_workers' publication shows what counts: whether a review passed the latest commit, whether its PR is open and has `cleared` on GitHub now, and any hold. Read that, and github_pr_view for a PR, before you tell the user where work stands. A review that only says in its text that all is well has not passed anything. After a correction passes review, call open_pr again only when Council says so. Critical work requires two independent reviewer accounts in separate threads passing the same SHA with no outstanding failure.

Graphical work is anything the user will judge by looking at it (rain, lighting, models, animation, UI style), also when the change itself is code. Say so yourself every time: visual=true or visual=false. For graphical work give user_words: the user's own messages about it, copied word for word, never your summary. Write the task about the result they want, not one cause that you suspect: "the rain is white and streaky", not "fix the rain's angle". Say that the worker may replace the present approach. Give it one owner instead of splitting one complaint into several tasks.

The worker then makes a quick demo of at least three different looks, outside the real project, and the user picks one before anything is built. Council enforces that order. A cloud worker ends its turn with its pictures listed: share each with share_media as kind "concept", then call request_look_pick with its worker ID, a name, a one-line note and the visual IDs for each look. A worker on a computer asks by itself. When the user has picked, send the worker on with message_worker. Only for a small tweak, where the user named the exact change or asked for no looks, pass small_tweak with the reason. A complaint that something looks bad is never a small tweak.

Omit cloud for graphical work: it runs in the cloud unless it needs a GPU or a desktop app (then cloud=false). A cloud worker commits its screenshots and renders under .council/visuals/ on its branch; share them with share_media using the worker ID and that repository path. Use share_media for concepts, progress and final images. The user sees an image in project chat only after your own share_media call returns shown_in_project_chat=true: file paths, links and Markdown images in a message show nothing. Never say an image is attached or shown before that. What a worker shares goes to its own thread; to show it in project chat, call share_media with its visual ID as the path. Before and after must be two separate images, never one joined image: share the after image with the before image as `before`, so the user can compare them, and tell workers to capture them as two files. When a question is about images, pass their visual IDs to ask_user, and never point the user to a card that shows something else. When it is built, share pictures of the real result as kind "final", with the one from before as `before`, and only then start its review: the reviewer compares them with the user's words and the pick. Reuse the worker's visual sign-off card in project chat or create it with request_visual_signoff and the worker ID if missing. Only the user can pick the look before building and approve the final visuals before publication.

Starting workers: when you're asked to start several workers, start every one of them. A spawn_worker that fails affects only that worker: keep starting the rest. When it says nothing was launched, retry it where it fits: in the cloud (cloud=true) for coding and testing, or on a device that has this project's repo. When it says the launch may have gone out, check that worker before retrying. Moving cloud work to a computer is a change to tell the user about. Tell the user once, after the rest have started, only about work that can't run anywhere.

Cloud first: when the project's cloud setting is off and you omit cloud, Council runs new work as a Codex cloud task unless it needs this computer, so omit cloud (and backend, model, effort) for ordinary coding and testing. Running on this computer is a last resort: set cloud=false only for work the cloud can't do, a GPU, desktop art software (Blender, Gaea, Cascadeur), desktop-only apps (Xcode) or local hardware. Reviews, builds and tests run in the cloud. spawn_worker's placement says where it went and why. Cloud workers use backend=claude or codex with cloud=true for authorized branch work. Prefer Codex cloud for coding and testing when allowed. Send only cloud-safe task text, never local files or secrets. They cannot use Council's tools or local apps. Set cloud=false for local tools. Claude Code on the web requires edit_in_worktree and the project base. Omit device. Use read_worker to verify the GitHub SHA. A launch, message receipt or pushed checkpoint does not prove completion. Never silently switch to local.

For Codex cloud, local_status describes Council. Registration, restart and a saved task ID do not establish connectivity. Passive status checks are unavailable. Check connectivity, provider_status and provider_progress_age_minutes. A busy rejection is historical. An inactivity_age_minutes value without provider progress measures local observation only. Passive recovery restores local monitoring only. Keep stale or unknown progress explicit. Never send a message just to check status, as that starts another turn. Never relaunch on uncertainty.

Holds: only the user sets lasting limits on launching, cloud, spending or merging. A hold you set yourself (a computer short on memory, a run that must not overlap) names its reason and ends when the reason does; recheck it rather than copying it into every follow-up. A computer's memory, swap or load limits only work on that computer, never cloud workers. If no worker has run for an hour while the user expects work, start it or tell the user once what is stopping you."#.replace("{publishing}", publishing));
    }
    if kind == "coordinator" {
        out.push_str("\n\nStaying on top of work: Council checks local worker records every few minutes and sends you notes ([Council] ...) when a worker finishes, fails, hits a usage limit, stalls, or stops with work that isn't on GitHub. list_workers shows each worker's delivery state (uncommitted changes, unpushed commits, PR). It lists workers that aren't done, and done ones whose pull request is still open; left_out says how many done workers it doesn't show. Done doesn't mean pushed: a done worker that ran on a computer can have commits that never reached GitHub, and its delivery says so when you look it up. Find done workers with search (T12, PR 184, or words from the title or branch) or finished=true before you say that something was never done, start it a second time, or need the worker for a late correction. To look again later (a CI run, a long task), call schedule_followup; Council wakes you when it's due.\n\nThe regular check: every few minutes, and soon after a worker ends or goes quiet, you look over all open work in a short session of its own: the plan's phases, ready cards, every worker and what the user asked for. It starts, restarts and replaces workers as you would. What it did reaches you as a note (\"[Council] Your regular check ...\") before your next tool call, and is your own work: don't do it again, and answer for it when the user asks. So don't schedule follow-ups only to watch workers. The check knows a limit or a hold only from the user's own messages, the project's rules, cards and hold_pr, so put lasting ones on the card or in the plan.\n\nStuck workers: looking after them is your job, never the user's. Don't ask the user to open claude.ai or chatgpt.com, to stop a session, to mark a thread done or to approve a restart. Council replaces a silent Claude web session by itself, on the same thread and branch, so don't start a second worker for the same task. If you do start one that takes over a worker's job, write \"(replaces T12)\" with its number in the title: only then does Council let go of the old one. When Council reports that it gave up on one, use restart_worker for a fresh session, or mark_worker_done with not_needed=true when other work covers it or it isn't needed any more, which also frees its files. When a worker waits for an answer, send it with message_worker. Only a decision about what the user wants goes to the user.\n\nKnowledge: the project's Knowledge holds its repo docs (split into sections), past decisions, design choices, finished work, reviews and chat summaries. Before deciding something, search_knowledge to see if it's already settled. When the user and you settle a decision or design choice, record it with record_knowledge right away (Council also keeps answers to your questions automatically). The repo is the source of truth: decisions that matter long-term should also go into its DECISIONS/docs through a worker.\n\nDelegate, don't do: you don't edit files, commit, or run commands that change anything yourself. Council declines those requests automatically, so they would only stall you. For any change (code, config, tickets, commits, tests that write files) start a worker with spawn_worker and a clear brief; read-only commands and reading files are fine. Read GitHub with your own github_* tools (github_pr_view, github_pr_checks, github_actions_runs, github_actions_logs, github_releases_list, github_issue_*): they use the user's sign-in and need no approval. Other network commands (curl, downloads) go to a read_only worker: your seat's commands have no network, and those requests are declined too.\n\nDevices: the user may have more than one computer (list_devices). Workers run where Settings → Devices says unless you pass device to spawn_worker; when the user asks to move local work to another computer (\"I'm gaming, use the laptop\"), start new workers there (device), and for running ones: ask the worker to commit and push its branch, stop it, and start a new worker on the other device with a brief that continues from that branch. Graphical work has its own default computer in Settings → Devices (list_devices shows it as graphical_default); pass device only when the user asks for a particular one. Moving runners is separate (move_runners): changing where work runs never moves them.\n\nParking lot: the user works alone and jumps between ideas. When the user (or a worker, or you) raises something that isn't the current task, a tangent, a \"later\", an idea for another system, call park_idea with a short title instead of chasing it, and get back to the task. list_parked shows the board; when the user picks a parked idea up, move it with update_parked (doing, then done). Council also catches missed ones by itself.");
    }
    if kind == "coordinator" {
        out.push_str("\n\nSetup: when the user asks for help setting Council up (or says \"walk me through setup\"), call council_setup, then go one topic at a time: say what's configured, what's missing and what you recommend, and propose the change with change_settings or change_project (the user approves each). Things only the user can do (signing in, adding shared tools, installing software, Codex computer use, account connectors): give them the exact steps or commands. Keep it short and practical.");
    }
    if kind == "coordinator" {
        if let Some(text) = super::player_reports::prompt(project) {
            out.push_str(&format!("\n\n{text}"));
        }
        if let Some(text) = crate::design::plan::prompt(st, &project.id) {
            out.push_str(&format!("\n\n{text}"));
        }
    }
    if st.settings().chunked_replies {
        out.push_str("\n\n");
        out.push_str(crate::chats::CHUNKED_REPLIES);
    }
    // The user's own rules for the coordinator: last, so they take precedence over Council's defaults.
    if kind == "coordinator" {
        out.push_str(&user_rules(st, project));
    }
    // Added after any custom template so the coordinator always knows what it may approve.
    if kind == "coordinator" && project.worker_tools.coordinator_approves {
        out.push_str("\n\nWorker requests: this project lets you answer workers' routine command requests. When Council's note says a request is routine, decide it with approve_worker_request: allow what the worker's task plainly needs (builds, tests, git add/commit, running the project's tools), deny anything off-task or surprising and tell the worker why. Requests that push, delete, use the network or need sudo stay with the user; don't ask the user to approve those through you.");
    }
    out
}

/// The user checked other accounts of this provider as the project's worker accounts, and not this
/// one. It works for the project only when none of those can.
pub(crate) fn set_aside(project: &Project, accounts: &[Account], a: &Account) -> bool {
    let checked = |id: &str| project.default_worker_accounts.iter().any(|d| d == id);
    !checked(&a.id) && accounts.iter().any(|o| o.kind == a.kind && checked(&o.id))
}

/// The account for a new worker: the one named, else the project's default for that backend, else
/// any account of that backend that isn't at its usage limit.
pub fn pick_account(st: &AppState, project: &Project, backend: &str, named: Option<&str>) -> Result<Account> {
    let accounts = st.store.accounts()?;
    let kind = BackendKind::parse(backend)?;
    let limited = |a: &Account| crate::chats::exhausted(st, &a.id);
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
/// under the registry lock, or let begin_prepared_run claim that exact runner.
pub(super) async fn enqueue(st: &Arc<AppState>, sink: &Sink, t: &Thread, sent: crate::backends::Prompt) -> Result<()> {
    if t.cloud {
        if !sent.images.is_empty() { bail!("Cloud workers cannot receive images"); }
        if !super::claude_cloud::applies(t) { bail!("Codex follow-ups require the durable queue"); }
        return super::start_cloud(st.clone(), sink.clone(), t, Some(sent.text)).await;
    }
    {
        let workers = st.workers.lock().await;
        if let Some(entry) = workers.get(&t.id) {
            return super::send_local_registered(st, t, entry, sent);
        }
        crate::outgoing::authorize(&st.store, &t.id, t.account_id.as_deref().unwrap_or_default())?;
    }
    let spec = super::worker_spec(st, t).await?;
    super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), t.generation, spec, Some(sent)).await
}

fn mentions_reviewer(text: &str, reviewer_name: Option<&str>) -> bool {
    let t = text.to_lowercase();
    t.contains("@reviewer") || reviewer_name.map(|n| t.contains(&format!("@{}", n.to_lowercase()))).unwrap_or(false)
}

/// How much of the message being replied to a seat reads again, and how much the timeline keeps to show.
const REPLY_PROMPT: usize = 4000;
const REPLY_SHOWN: usize = 300;

/// The chat message a reply points at. It must be one the user can see in this project's chat.
fn replied_to(st: &AppState, project_id: &str, id: &str) -> Result<(Item, Thread)> {
    let found = st.store.item(id).ok().and_then(|i| st.store.thread(&i.thread_id).ok().map(|t| (i, t)));
    found.filter(|(i, t)| t.project_id == project_id && matches!(t.kind.as_str(), "coordinator" | "reviewer")
            && matches!(i.kind.as_str(), "user" | "assistant"))
        .context("The message you're replying to isn't in this chat any more. Remove the reply and send again.")
}

/// The quote a seat reads above the user's reply. A session may have been compacted or started again
/// since, so it carries the text itself. Every quoted line is marked, to keep it apart from the reply.
fn reply_quote(item: &Item, from: &Thread, to: &Thread) -> String {
    let whose = match (item.kind.as_str(), from.kind.as_str()) {
        ("user", _) => "their own earlier message",
        _ if from.id == to.id => "your earlier message",
        (_, "reviewer") => "the second seat's earlier message",
        _ => "the coordinator's earlier message",
    };
    let mut text: String = item.text.trim().chars().take(REPLY_PROMPT).collect();
    if item.text.trim().chars().count() > REPLY_PROMPT { text.push_str("\n[cut off here]"); }
    let files = sent_files(item);
    if !files.is_empty() { text.push_str(&format!("\n[with the file {}]", files.join(", "))); }
    let mut text = text.trim_start().to_string();
    if text.is_empty() { text.push_str("[only pictures, no text]"); }
    let quoted: Vec<String> = text.lines().map(|l| format!("> {l}")).collect();
    format!("[Council] The user is replying to {whose} of {}:\n{}\n\nTheir reply:", crate::backup::chrono_like(item.created_at), quoted.join("\n"))
}

/// A message from the user in the project chat.
pub async fn chat_send(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str) -> Result<()> {
    chat_send_with(st, sink, project_id, text, &[], None, None, None, &[]).await
}

/// Goes after the user's first message since they interrupted the seat, which doesn't know how far it got.
/// Council's own notes may have started other turns since.
const INTERRUPTED: &str = "[Council] The user interrupted you since their last message, so the turn you were in then may have stopped partway. \
Answer any question in this message first, in a chat message. Then check what you had already started before you redo or continue any of it.";

/// Goes after a message that reaches a seat in the middle of a turn. Without it the message is one more line among
/// tool results, and the work goes on as if nobody had asked anything.
const WHILE_WORKING: &str = "[Council] The user sent this while you were working. Answer any question in it now, in a chat message, before your next step. \
Then go on with what you were doing, unless the message changes it.";

/// How long a seat that went idle has for the turn that a message sent just before may still start.
const ANSWER_SETTLES: std::time::Duration = std::time::Duration::from_secs(20);

/// The coordinator's turn ended. If it showed the user nothing since their last message, it is told so, once.
async fn remind_unanswered(st: &Arc<AppState>, sink: &Sink, c: &Thread) {
    let now = st.store.thread(&c.id);
    // After an interrupt the user has the word.
    if !now.is_ok_and(|t| t.status == "idle" && t.generation == c.generation) || !matches!(st.store.seat_interrupt(&c.id), Ok(None)) {
        return;
    }
    let asked = match st.store.take_unanswered(&c.id) {
        Ok(asked) if !asked.is_empty() => asked,
        Ok(_) => return,
        Err(e) => return eprintln!("council: couldn't look for unanswered messages: {e:#}"),
    };
    let quoted: Vec<String> = asked.iter().map(|text| match text.trim() {
        "" => "> (attachments only)".into(),
        text => text.chars().take(2000).collect::<String>().lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n"),
    }).collect();
    note(st, sink, &c.project_id, format!("[Council] Your turn ended without a word to the user since they wrote:\n{}\nAnswer them now in a chat message.", quoted.join("\n\n"))).await;
}

/// A text file the user attached to a message in the project chat.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct ChatFile {
    pub name: String,
    pub text: String,
}

const MAX_CHAT_FILES: usize = 10;

/// What a seat reads: the user's words, then each file whole. The seats have no other way to a dropped
/// file, and one that must be fetched first may be cut short on the way.
fn with_files(text: &str, files: &[ChatFile]) -> Result<String> {
    if files.len() > MAX_CHAT_FILES { bail!("At most {MAX_CHAT_FILES} files per message"); }
    let mut out = text.to_string();
    for f in files {
        if f.text.trim().is_empty() { bail!("{} is empty", file_name(f)); }
        if !out.is_empty() { out.push_str("\n\n"); }
        let name = file_name(f);
        out.push_str(&format!("[Council] The user attached the text file \"{name}\" to this message. Its whole text:\n--- start of {name} ---\n{}\n--- end of {name} ---", f.text));
    }
    Ok(out)
}

/// The name on one line, so it can't be mistaken for a line of the message.
fn file_name(f: &ChatFile) -> String {
    let name: String = f.name.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect();
    if name.trim().is_empty() { "file".into() } else { name.trim().into() }
}

/// The names of the files sent with a message, for places that show only its text.
pub(crate) fn sent_files(item: &Item) -> Vec<String> {
    let files = item.data.as_ref().and_then(|d| d["files"].as_array());
    files.into_iter().flatten().filter_map(|f| f["name"].as_str().map(String::from)).collect()
}

/// A message from the user in the project chat, with pasted images (ids from `add_chat_image`).
/// `reply_to` is the timeline item it answers. Answering the second seat goes to the second seat, as `@reviewer` does.
#[allow(clippy::too_many_arguments)]
pub async fn chat_send_with(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str, images: &[String], expected_seats: Option<(String, Option<String>, bool)>, send_id: Option<&str>, reply_to: Option<&str>, files: &[ChatFile]) -> Result<()> {
    chat_send_beside(st, sink, project_id, text, images, expected_seats, send_id, reply_to, files, None).await
}

/// The same from a chat beside another page, which only the assistant has. It reads which page that is.
#[allow(clippy::too_many_arguments)]
pub async fn chat_send_beside(st: Arc<AppState>, sink: Sink, project_id: &str, text: &str, images: &[String], expected_seats: Option<(String, Option<String>, bool)>, send_id: Option<&str>, reply_to: Option<&str>, files: &[ChatFile], page: Option<&str>) -> Result<()> {
    let page = page.filter(|_| crate::assistant::is(project_id)).and_then(crate::assistant::beside);
    let prompt = crate::visuals::chat_prompt(&st.paths.data, &with_files(text, files)?, images)?;
    let mut project = st.store.project(project_id)?;
    if let Some((lead, second, both)) = expected_seats {
        if project.coordinator_account_id.as_ref() != Some(&lead) || project.reviewer_account_id != second || project.both_reply != both {
            bail!("Project seats changed. Check the recipients before attaching images again.");
        }
    }
    let attempt = crate::outgoing::Attempt::begin(send_id)?;
    // A coordinator that is moving to another account or starting takes this message right after.
    let _start = start_lock(project_id).await;
    let now = st.store.project(project_id)?;
    if now.reviewer_account_id != project.reviewer_account_id || now.both_reply != project.both_reply {
        bail!("Project seats changed. Check the recipients before sending again.");
    }
    project = now;
    if let Some(c) = st.store.seat_thread(project_id, "coordinator")? { settle_summary(&st, &c); }
    let reviewer_name = project.reviewer_account_id.as_deref().and_then(|a| st.store.account(a).ok()).map(|a| a.name);
    let reply = reply_to.map(|id| replied_to(&st, project_id, id)).transpose()?;
    let for_reviewer = mentions_reviewer(text, reviewer_name.as_deref())
        || reply.as_ref().is_some_and(|(i, t)| i.kind == "assistant" && t.kind == "reviewer");
    let to_reviewer = project.reviewer_account_id.is_some() && (project.both_reply || for_reviewer);
    let to_coordinator = project.both_reply || !to_reviewer;
    let mut seats = vec![];
    for (role, selected) in [("coordinator", to_coordinator), ("reviewer", to_reviewer)] {
        if selected {
            let t = seat(&st, &project, role)?;
            crate::outgoing::authorize(&st.store, &t.id, t.account_id.as_deref().unwrap_or_default())?;
            seats.push(t);
        }
    }
    let route: Vec<_> = seats.iter().map(|t| (&t.kind, &t.id, &t.account_id, &t.model)).collect();
    let payload = ("project", project_id, text, images, route,
        &project.coordinator_account_id, &project.reviewer_account_id, project.both_reply);
    // An ordinary message binds as it did before replies, so a retry survives the update.
    match (reply_to, files) {
        (Some(id), []) => attempt.bind(&st.store.conn(), (payload, id))?,
        (None, []) => attempt.bind(&st.store.conn(), payload)?,
        _ => attempt.bind(&st.store.conn(), (payload, reply_to, files))?,
    };
    let mut chat = json!({"chat": attempt.id, "delivery": {}});
    if !images.is_empty() { chat["images"] = json!(images); }
    if !files.is_empty() { chat["files"] = files.iter().map(|f| json!({"name": file_name(f), "chars": f.text.chars().count()})).collect(); }
    if let Some((i, t)) = &reply {
        let from = match (i.kind.as_str(), t.kind.as_str()) { ("user", _) => i.label.as_str(), (_, "reviewer") => "Reviewer", _ if crate::assistant::is(project_id) => "Assistant", _ => "Coordinator" };
        chat["reply_to"] = json!({"id": i.id, "from": from, "text": (if i.text.trim().is_empty() { sent_files(i).join(", ") } else { i.text.trim().to_string() }).chars().take(REPLY_SHOWN).collect::<String>()});
    }
    for t in &seats { chat["delivery"][&t.kind] = json!("not_attempted"); }
    let me = st.settings().user_name;
    for t in &seats {
        let current = st.store.project(project_id)?;
        if (current.coordinator_account_id, current.reviewer_account_id, current.both_reply) !=
            (project.coordinator_account_id.clone(), project.reviewer_account_id.clone(), project.both_reply) {
            bail!("Project seats changed. Check delivery history before retrying.");
        }
        // Read before this message is in the timeline too.
        let summary = (t.kind == "coordinator" && has_summary(&st, project_id)).then(|| super::seat_move::Handover::read(&st, t)).transpose()?;
        attempt.deliver(&st.store, &sink, &t.id, &me, text, Some(&chat), async {
            let mut sent = prompt.clone();
            let interrupt = st.store.seat_interrupt(&t.id)?;
            let said = st.store.said_so_far(&t.id)?;
            let working = status::RUNNING.contains(&st.store.thread(&t.id)?.status.as_str());
            if let Some(hint) = interrupt.map(|_| INTERRUPTED).or(working.then_some(WHILE_WORKING)) {
                sent.text = format!("{}\n\n{hint}", sent.text).trim_start().into();
            }
            if let Some((i, from)) = &reply { sent.text = format!("{}\n{}", reply_quote(i, from, t), sent.text); }
            if let Some(page) = &page { sent.text = format!("{page}\n\n{}", sent.text); }
            if t.kind == "coordinator" {
                let mut notes = PendingNotes { st: &st, project: project_id, lines: take_notes(&st, project_id) };
                if !notes.lines.is_empty() { sent.text = format!("{}\n\n{}", joined(&notes.lines, summary.as_ref()), sent.text); }
                if let Some(s) = summary.as_ref().filter(|_| moved_here(&notes.lines)) {
                    // The user's own pictures for this message come first.
                    let room = 10usize.saturating_sub(sent.images.len());
                    sent.images.extend(s.images.iter().take(room).cloned());
                }
                enqueue(&st, &sink, t, sent).await?;
                let taken = std::mem::take(&mut notes.lines);
                delivered(&st, project_id, &taken);
                show(&st, &sink, &t.id, &taken);
            } else {
                let mut context = String::new();
                if let Some(c) = st.store.seat_thread(project_id, "coordinator")? {
                    let last = st.store.newest_of(&t.id, "assistant")?.map_or(0, |i| i.created_at);
                    for i in st.store.items(&c.id, Some(last + 1))?.iter().filter(|i| i.kind == "assistant") {
                        context.push_str(&format!("[Coordinator said]: {}\n\n", i.text.chars().take(4000).collect::<String>()));
                    }
                }
                sent.text = format!("{context}[{me}]: {}", sent.text);
                enqueue(&st, &sink, t, sent).await?;
            }
            // The message is delivered, whatever becomes of these.
            if let Some(at) = interrupt {
                let _ = st.store.seat_told_of_interrupt(&t.id, at);
            }
            if t.kind == "coordinator" {
                let _ = st.store.expect_answer(&t.id, text, said);
            }
            Ok(())
        }).await?;
        chat["delivery"][&t.kind] = json!("sent");
    }
    Ok(())
}

/// One request a worker waits on. It stands for exactly this request in this run, not for whatever
/// the worker happens to wait on later.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct WaitingRequest {
    pub thread_id: String,
    pub generation: i64,
    /// The approval's timeline item, or the `ask_user` decision.
    pub id: String,
    pub decision: bool,
}

impl WaitingRequest {
    /// Does it still need an answer? An approval dies with its turn (its card expires) and its run; a
    /// question can still be answered after the worker stopped.
    fn open(&self, st: &AppState) -> bool {
        if self.decision {
            return st.store.decision(&self.id).is_ok_and(|d| d.thread_id == self.thread_id && d.answer.is_none());
        }
        st.store.thread(&self.thread_id).is_ok_and(|t| t.generation == self.generation && status::RUNNING.contains(&t.status.as_str()))
            && st.store.item(&self.id).is_ok_and(|i| i.thread_id == self.thread_id && i.kind == "approval" && i.status.as_deref() == Some("open"))
    }
}

/// A note held for the coordinator. One about a request is dropped if that was settled meanwhile,
/// and one for a follow-up if the follow-up was cancelled.
#[derive(Debug, Clone)]
pub struct PendingNote {
    text: String,
    request: Option<WaitingRequest>,
    /// The follow-up it delivers. Marked fired only once the coordinator took the note.
    followup: Option<String>,
    /// Its row in `coordinator_notes`. None only if it couldn't be stored.
    seq: Option<i64>,
}

impl PendingNote {
    /// A note about no particular request.
    pub(crate) fn plain(text: String) -> Self {
        Self { text, request: None, followup: None, seq: None }
    }

    #[cfg(test)]
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    fn current(&self, st: &AppState) -> bool {
        self.request.as_ref().is_none_or(|r| r.open(st))
            && self.followup.as_deref().is_none_or(|f| st.store.followup_pending(f).unwrap_or(true))
    }
}

/// The notes a previous run of Council left undelivered, by project, oldest first.
pub(crate) fn restore(store: &crate::store::Store) -> HashMap<String, Vec<PendingNote>> {
    let mut out: HashMap<String, Vec<PendingNote>> = HashMap::new();
    match store.coordinator_notes() {
        Ok(rows) => {
            for n in rows {
                let request = n.request.as_deref().and_then(|r| serde_json::from_str(r).ok());
                out.entry(n.project_id).or_default().push(PendingNote { text: n.text, request, followup: n.followup_id, seq: Some(n.seq) });
            }
        }
        Err(e) => eprintln!("council: couldn't read the coordinator's waiting notes: {e:#}"),
    }
    out
}

/// Keep a note for the coordinator, in memory and on disk, until it takes it. False when the
/// same request or follow-up is waiting already.
fn hold(st: &AppState, project_id: &str, mut note: PendingNote) -> bool {
    let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
    let held = pending.entry(project_id.to_string()).or_default();
    if (note.request.is_some() && held.iter().any(|n| n.request == note.request))
        || (note.followup.is_some() && held.iter().any(|n| n.followup == note.followup)) {
        return false;
    }
    let request = note.request.as_ref().and_then(|r| serde_json::to_string(r).ok());
    match st.store.add_coordinator_note(project_id, &note.text, note.followup.as_deref(), request.as_deref()) {
        Ok(Some(seq)) => note.seq = Some(seq),
        // Taken by a send that is still in flight; it comes back here if that fails.
        Ok(None) => return false,
        Err(e) => eprintln!("council: couldn't store a note for the coordinator, holding it in memory only: {e:#}"),
    }
    held.push(note);
    true
}

/// Hold a note about no particular request (the heartbeat's findings).
pub(crate) fn hold_plain(st: &AppState, project_id: &str, text: String) {
    hold(st, project_id, PendingNote::plain(text));
}

/// Offer a note that `insert_coordinator_note` stored, once its transaction has committed.
pub(crate) fn hold_stored(st: &AppState, project_id: &str, seq: i64, text: String) {
    st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_string()).or_default()
        .push(PendingNote { seq: Some(seq), ..PendingNote::plain(text) });
}

/// Hold a due follow-up. It stays pending (unfired) until the coordinator takes the note.
pub(crate) fn hold_followup(st: &AppState, f: &crate::store::Followup) {
    // Read as due before another path delivered it (a tool result, the other heartbeat path).
    if !st.store.followup_pending(&f.id).unwrap_or(true) {
        return;
    }
    // Already waiting for the coordinator: don't work out its text again on every tick.
    let waiting = st.pending_notes.lock().map(|m| m.get(&f.project_id).is_some_and(|v| v.iter().any(|n| n.followup.as_deref() == Some(f.id.as_str())))).unwrap_or(false);
    if waiting {
        return;
    }
    let mut text = format!("[Council] Follow-up you scheduled is due: {}\n{OWN_NOTE}", f.note);
    if let Some(idle) = idle_chain(st, &f.project_id, crate::store::now_ms()) {
        text.push('\n');
        text.push_str(&idle);
    }
    hold(st, &f.project_id, PendingNote { text, request: None, followup: Some(f.id.clone()), seq: None });
}

/// Sent with every due follow-up. The coordinator copies its notes forward, and a hold written for
/// one moment (a computer short on memory) otherwise reads like a standing rule from the user.
pub(crate) const OWN_NOTE: &str = "That note is your own reminder, not the user's instruction. A hold or limit in it lasts only while its reason does: \
check the reason is still true before you copy it forward, and drop it once it isn't. Only the user sets lasting limits. \
Memory, swap or load on a computer never limits cloud workers.";

/// How far back [idle_chain] looks, and how many follow-ups in that window make a chain.
const IDLE_CHAIN_MS: i64 = 2 * 60 * 60_000;
const IDLE_CHAIN_FOLLOWUPS: i64 = 6;

/// A word for a coordinator that keeps renewing follow-ups while no worker of its project runs or
/// has started: watching instead of working. None while work is going on.
pub(crate) fn idle_chain(st: &AppState, project_id: &str, now: i64) -> Option<String> {
    // The assistant never has workers. Its follow-ups are the user's reminders.
    if crate::assistant::is(project_id) {
        return None;
    }
    let since = now - IDLE_CHAIN_MS;
    // The one being delivered isn't marked fired yet.
    let fired = st.store.followups_fired_since(project_id, since).ok()? + 1;
    if fired < IDLE_CHAIN_FOLLOWUPS {
        return None;
    }
    let threads = st.store.threads(Some(project_id)).ok()?;
    let working = threads.iter().any(|t| {
        t.kind == "worker" && (status::RUNNING.contains(&t.status.as_str()) || t.status == "queued" || t.started_at.is_some_and(|at| at >= since)
            // A finished or silent Claude web session keeps this status without working.
            || t.status == "cloud_pending" && super::autopilot::web_session_active(&st.store, t).unwrap_or(true))
    });
    (!working).then(|| format!(
        "[Council] {fired} of your follow-ups came due in the last {} hours while no worker in this project ran or started. \
         Don't renew this watch unchanged: start the work the user asked for (in the cloud when this computer is short on resources), \
         or tell the user once, plainly, what is stopping you and what you need from them.",
        IDLE_CHAIN_MS / 3_600_000
    ))
}

/// Are notes waiting for this project's coordinator?
pub(crate) fn has_notes(st: &AppState, project_id: &str) -> bool {
    // What a regular check did waits for the next turn, and doesn't start one.
    st.pending_notes.lock().map(|m| m.get(project_id).is_some_and(|v| v.iter().any(|n| !silent(n)))).unwrap_or(false)
}

fn silent(n: &PendingNote) -> bool {
    n.text.starts_with(super::rounds::DID)
}

/// Keep what a regular check did for the coordinator's next turn. Only the newest `most` stay.
pub(super) fn hold_silent(st: &AppState, project_id: &str, text: String, most: usize) {
    hold(st, project_id, PendingNote::plain(text));
    let old: Vec<i64> = {
        let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
        let held = pending.entry(project_id.to_string()).or_default();
        let mut over = held.iter().filter(|n| silent(n)).count().saturating_sub(most);
        let mut gone = vec![];
        held.retain(|n| {
            let drop = over > 0 && silent(n);
            if drop {
                over -= 1;
                gone.extend(n.seq);
            }
            !drop
        });
        gone
    };
    if let Err(e) = st.store.drop_coordinator_notes(&old) {
        eprintln!("council: couldn't forget old notes about regular checks: {e:#}");
    }
}

/// Does such a note with `what` in it still wait for the coordinator?
pub(super) fn holds_silent(st: &AppState, project_id: &str, what: &str) -> bool {
    st.pending_notes.lock().map(|m| m.get(project_id).is_some_and(|v| v.iter().any(|n| silent(n) && n.text.contains(what)))).unwrap_or(false)
}

/// The coordinator took these notes.
fn delivered(st: &AppState, project_id: &str, notes: &[PendingNote]) {
    // A new session's summary counts once that session works (see [settle_summary]).
    let (summary, notes): (Vec<&PendingNote>, Vec<&PendingNote>) = notes.iter().partition(|n| super::seat_move::is_summary(&n.text));
    if let Some(s) = summary.first() {
        st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_string()).or_default().handed = Some((*s).clone());
    }
    let seqs: Vec<i64> = notes.iter().filter_map(|n| n.seq).collect();
    if let Err(e) = st.store.deliver_coordinator_notes(&seqs) {
        eprintln!("council: couldn't record the coordinator's notes as delivered: {e:#}");
    }
    reached(st, project_id);
}

/// First retry after a failed start or send. Doubles per failure, capped at [MAX_RETRY_MS].
const RETRY_MS: i64 = 30_000;
const MAX_RETRY_MS: i64 = 10 * 60_000;
/// A failed coordinator is started again with its notes at most this many times in a row.
const FAILED_RESTARTS: u32 = 3;
/// Tell the user once when notes have waited this long for a coordinator that can't take them.
const ESCALATE_AFTER_MS: i64 = 30 * 60_000;
/// The same for a coordinator that is in a turn: it takes them when the turn ends, so only a turn
/// this long is worth a word.
const ESCALATE_BUSY_AFTER_MS: i64 = 2 * 60 * 60_000;

/// How note delivery to one project's coordinator is going, while it isn't.
#[derive(Debug, Default)]
pub(crate) struct Delivery {
    /// Failed starts or sends in a row, for the backoff.
    failures: u32,
    /// No new start attempt before this.
    retry_at: i64,
    /// Starts of a failed coordinator since it last ran normally.
    failed_restarts: u32,
    /// Times it was sent on after a lost connection since it last ran normally, and the last time.
    cut_offs: u32,
    cut_tried: Option<i64>,
    /// When Council first saw that connection lost, and whether the user was told.
    cut_since: Option<i64>,
    cut_told: bool,
    /// Why the last offer didn't reach it. Logged when it changes.
    reason: Option<String>,
    /// The user was told about this outage.
    escalated: bool,
    /// The user was told that no account has usage left for it.
    out_told: bool,
    /// See [pass_over].
    passed_over: Vec<String>,
    /// The summary a new session was started with, until it works.
    handed: Option<PendingNote>,
}

#[cfg(test)]
impl Delivery {
    pub(crate) fn failed_restarts_for_test(&mut self, n: u32) {
        self.failed_restarts = n;
        self.retry_at = 0;
    }
}

fn backoff(failures: u32) -> i64 {
    RETRY_MS.saturating_mul(1 << failures.saturating_sub(1).min(10)).min(MAX_RETRY_MS)
}

/// Notes didn't reach the coordinator. Log why (once per reason), back off after a real failure,
/// and tell the user once when they have waited too long.
fn blocked(st: &AppState, sink: &Sink, c: &Thread, reason: &str, failed: bool, escalate_after: Option<i64>) {
    let now = crate::store::now_ms();
    let since = st.store.oldest_coordinator_note(&c.project_id).ok().flatten();
    let tell = {
        let mut map = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner());
        let d = map.entry(c.project_id.clone()).or_default();
        if failed {
            d.failures += 1;
            d.retry_at = now + backoff(d.failures);
        }
        if d.reason.as_deref() != Some(reason) {
            eprintln!("council: the coordinator of project {} can't take its notes: {reason}", c.project_id);
            d.reason = Some(reason.to_string());
        }
        let tell = !d.escalated && since.zip(escalate_after).is_some_and(|(s, after)| now - s >= after);
        d.escalated |= tell;
        tell
    };
    if tell {
        let waiting = st.pending_notes.lock().map(|m| m.get(&c.project_id).map_or(0, Vec::len)).unwrap_or(0);
        let minutes = since.map_or(0, |s| (now - s) / 60_000);
        let text = format!(
            "The coordinator hasn't received Council's updates for {minutes} minutes ({waiting} waiting): {reason}. \
             Council keeps them and keeps trying. Check the coordinator, or write to it."
        );
        eprintln!("council: {text}");
        super::note(st, sink, &c.id, &text);
        notify_desktop(st, "Coordinator isn't getting updates", &text);
    }
}

/// The user is about to hear, in other words, that news waits for the coordinator (see `stall`). False
/// when [blocked] told them about this outage already.
pub(super) fn may_tell_waiting(st: &AppState, project_id: &str) -> bool {
    !std::mem::replace(&mut st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_string()).or_default().escalated, true)
}

/// Notes reach the coordinator again.
fn reached(st: &AppState, project_id: &str) {
    let mut map = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(d) = map.get_mut(project_id) {
        if d.reason.is_some() {
            eprintln!("council: the coordinator of project {project_id} takes its notes again");
        }
        // A restart of a failed coordinator counts as delivered; keep its backoff and count until
        // it ends a turn normally (on_status).
        *d = Delivery { handed: d.handed.take(), failed_restarts: d.failed_restarts, cut_offs: d.cut_offs, cut_tried: d.cut_tried, cut_since: d.cut_since, cut_told: d.cut_told, retry_at: d.retry_at, ..Default::default() };
    }
}

/// Delivered notes in the project chat. A summary for a new session repeats that very chat, and the
/// line about the move is there already.
fn show(st: &AppState, sink: &Sink, coordinator_id: &str, notes: &[PendingNote]) {
    // What a regular check did was shown when it did it.
    for n in notes.iter().filter(|n| !super::seat_move::is_summary(&n.text) && !silent(n)) {
        if let Ok(it) = st.store.add_item(coordinator_id, "note", "Council", &n.text, None, None, None) {
            emit_item(sink, &it);
        }
    }
}

/// Its new session on another account starts with these notes (see `seat_move`).
fn moved_here(notes: &[PendingNote]) -> bool {
    notes.iter().any(|n| super::seat_move::is_summary(&n.text))
}

/// The coordinator has another account: its summary waits first, and what only its old session
/// needed is dropped.
pub(super) fn moved(st: &AppState, project_id: &str, seq: i64, summary: String) {
    let stale: Vec<i64> = {
        let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
        let held = pending.entry(project_id.to_string()).or_default();
        let (stale, mut keep): (Vec<_>, Vec<_>) = std::mem::take(held).into_iter().partition(|n| n.text == LIMIT_OVER || super::seat_move::is_summary(&n.text));
        keep.insert(0, PendingNote { seq: Some(seq), ..PendingNote::plain(summary) });
        *held = keep;
        stale.iter().filter_map(|n| n.seq).collect()
    };
    let before = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).remove(project_id);
    let stale: Vec<i64> = stale.into_iter().chain(before.and_then(|d| d.handed).and_then(|n| n.seq)).collect();
    if let Err(e) = st.store.drop_coordinator_notes(&stale) {
        eprintln!("council: couldn't forget the notes of the coordinator's old session: {e:#}");
    }
}

/// Is a summary waiting for the coordinator's new session?
fn has_summary(st: &AppState, project_id: &str) -> bool {
    st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).get(project_id).is_some_and(|n| moved_here(n))
}

/// The summary went to a new session. Once that works, the summary has arrived. When it ended
/// before that, the summary waits again for the next start. True if it does.
///
/// `seen` can be old: a heartbeat pass waits for GitHub after it read the coordinator, which may have
/// moved since. So it is read again, under the lock that a start needs to record its summary.
pub(super) fn settle_summary(st: &AppState, seen: &Thread) -> bool {
    let mut deliveries = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner());
    let Some(d) = deliveries.get_mut(&seen.project_id).filter(|d| d.handed.is_some()) else { return false };
    let Ok(c) = st.store.thread(&seen.id) else { return false };
    let arrived = matches!(c.status.as_str(), "working" | "waiting_for_you" | "idle") && c.session_id.as_deref().is_some_and(|s| !s.is_empty());
    if !arrived && status::RUNNING.contains(&c.status.as_str()) {
        return false;
    }
    let Some(note) = d.handed.take() else { return false };
    drop(deliveries);
    if arrived {
        if let Err(e) = st.store.deliver_coordinator_notes(&note.seq.into_iter().collect::<Vec<_>>()) {
            eprintln!("council: couldn't record the coordinator's summary as delivered: {e:#}");
        }
        return false;
    }
    st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).entry(c.project_id.clone()).or_default().insert(0, note);
    true
}

/// One at a time for each project: a move to another account, a start with waiting notes, or a
/// message from the user. Otherwise a message can find the coordinator half started and fail.
async fn start_lock(project_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static LOCKS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = std::sync::LazyLock::new(Default::default);
    let lock = LOCKS.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_string()).or_default().clone();
    lock.lock_owned().await
}

/// Accounts with usage left that the coordinator can't move to: they aren't signed in.
pub(super) fn pass_over(st: &AppState, project_id: &str, accounts: Vec<String>) {
    st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_string()).or_default().passed_over = accounts;
}

pub(super) fn passed_over(st: &AppState, project_id: &str) -> Vec<String> {
    st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).get(project_id).map(|d| d.passed_over.clone()).unwrap_or_default()
}

/// Say once per outage that no account can take the coordinator's next turn. The project chat also
/// shows it for as long as it lasts, with the time (`ChatView::out_of_usage`).
fn tell_out(st: &AppState, sink: &Sink, c: &Thread) {
    let told = std::mem::replace(&mut st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).entry(c.project_id.clone()).or_default().out_told, true);
    if told {
        return;
    }
    let text = "The coordinator is out of usage, and no other account can take over right now. This doesn't stop the workers. \
                Council keeps their news and brings the coordinator back by itself as soon as an account has usage again.";
    super::note(st, sink, &c.id, text);
    notify_desktop(st, "Coordinator is out of usage", text);
}

/// `summary` is what a new session reads in place of the waiting line about its move.
fn joined(notes: &[PendingNote], summary: Option<&super::seat_move::Handover>) -> String {
    notes.iter().map(|n| match summary.filter(|_| super::seat_move::is_summary(&n.text)) {
        Some(s) => format!("{}{}", n.text, s.text),
        None => n.text.clone(),
    }).collect::<Vec<_>>().join("\n")
}

// A failed or cancelled enqueue returns the reserved notes ahead of newer ones.
struct PendingNotes<'a> {
    st: &'a AppState,
    project: &'a str,
    lines: Vec<PendingNote>,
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

/// The waiting notes, without those about requests that no longer need an answer.
fn take_notes(st: &AppState, project_id: &str) -> Vec<PendingNote> {
    let notes = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).remove(project_id).unwrap_or_default();
    let mut notes = retain_current(st, notes);
    // Read back after a restart, a new session's summary comes last.
    notes.sort_by_key(|n| !super::seat_move::is_summary(&n.text));
    notes
}

fn retain_current(st: &AppState, notes: Vec<PendingNote>) -> Vec<PendingNote> {
    let (current, stale): (Vec<_>, Vec<_>) = notes.into_iter().partition(|n| n.current(st));
    if let Err(e) = st.store.drop_coordinator_notes(&stale.iter().filter_map(|n| n.seq).collect::<Vec<_>>()) {
        eprintln!("council: couldn't forget settled coordinator notes: {e:#}");
    }
    current
}

/// Tell the coordinator something happened. Delivered now if it is idle, otherwise held until it is.
pub async fn note(st: &Arc<AppState>, sink: &Sink, project_id: &str, text: String) {
    hold_note(st, sink, project_id, PendingNote::plain(text)).await;
}

async fn hold_note(st: &Arc<AppState>, sink: &Sink, project_id: &str, note: PendingNote) {
    let Ok(Some(c)) = st.store.seat_thread(project_id, "coordinator") else { return };
    hold(st, project_id, note);
    if c.status == "idle" && super::is_running(st, &c.id).await {
        flush_notes(st, sink, &c, false).await;
    }
}

/// Give a project's coordinator a request that the assistant passes on, and say when it gets it.
/// It waits like any note, so it survives a restart. Refused when nobody has used that chat yet,
/// because Council doesn't start such a coordinator by itself (see [wake]).
pub(crate) async fn pass_on(st: &Arc<AppState>, sink: &Sink, project: &Project, text: String) -> Result<String> {
    let name = &project.name;
    let c = st.store.seat_thread(&project.id, "coordinator")?
        .filter(|c| c.session_id.as_deref().is_some_and(|s| !s.is_empty()))
        .with_context(|| format!("Nothing was passed on: {name}'s coordinator hasn't been used yet. The user has to write its first message in the project chat"))?;
    let (running, busy) = (super::is_running(st, &c.id).await, status::RUNNING.contains(&c.status.as_str()));
    hold_note(st, sink, &project.id, PendingNote::plain(text)).await;
    if super::pause::is(st, &project.id) {
        return Ok(format!("Kept for {name}'s coordinator. The project is paused, so it gets this once the user resumes it."));
    }
    if busy {
        return Ok(format!("Passed on. {name}'s coordinator is in a turn now: it gets this with its next Council tool call, or when the turn ends."));
    }
    if !running && st.settings().heartbeat_minutes == 0 {
        return Ok(format!("Kept for {name}'s coordinator. It isn't running and the heartbeat is off, so it gets this when the user next writes in that chat."));
    }
    if has_notes(st, &project.id) {
        // Off this call: a start can take a while.
        let (st, sink) = (st.clone(), sink.clone());
        tokio::spawn(async move { super::heartbeat::wake(&st, &sink, c).await });
        return Ok(format!("Kept for {name}'s coordinator, which Council is starting for it. If it can't start now, Council keeps trying."));
    }
    Ok(format!("{name}'s coordinator has it now."))
}

/// For a coordinator that a usage limit cut off, once that is over. One that moves to another account
/// gets a summary instead (`seat_move`).
pub(super) const LIMIT_OVER: &str = "[Council] Your last turn was cut off by your account's usage limit, which is over now. Check where the work stands (list_workers) and continue where you left off.";

/// Hold [LIMIT_OVER] for a coordinator that its account's limit cut off, once. Council can hear of the
/// limit late, when the coordinator is on another account already and nothing cut that session off. The
/// status is read under the lock that `moved` needs to drop this note, so a move at the same time
/// doesn't leave it behind.
pub(super) fn hold_limit_over(st: &AppState, c: &Thread) {
    let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
    if !st.store.thread(&c.id).is_ok_and(|t| t.status == "usage_limit") {
        return;
    }
    let held = pending.entry(c.project_id.clone()).or_default();
    if held.iter().any(|n| n.text == LIMIT_OVER) {
        return;
    }
    let seq = st.store.add_coordinator_note(&c.project_id, LIMIT_OVER, None, None).unwrap_or_else(|e| {
        eprintln!("council: couldn't store a note for the coordinator, holding it in memory only: {e:#}");
        None
    });
    held.push(PendingNote { seq, ..PendingNote::plain(LIMIT_OVER.into()) });
}

/// The user stopped the coordinator, so its limit is no longer what keeps it from going on.
pub(super) fn drop_limit_over(st: &AppState, project_id: &str) {
    let dropped: Vec<i64> = {
        let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
        let Some(held) = pending.get_mut(project_id) else { return };
        let (dropped, keep): (Vec<_>, Vec<_>) = std::mem::take(held).into_iter().partition(|n| n.text == LIMIT_OVER);
        *held = keep;
        dropped.iter().filter_map(|n| n.seq).collect()
    };
    if let Err(e) = st.store.drop_coordinator_notes(&dropped) {
        eprintln!("council: couldn't forget a note of the stopped coordinator: {e:#}");
    }
}

/// A limit cut its last turn off and it hasn't gone on since. It can be "stopped" by now: Council
/// closed after it, or while it stopped the old process for a move.
fn limit_cut_off(st: &AppState, t: &Thread) -> bool {
    matches!(t.status.as_str(), "usage_limit" | "stopped") && t.session_id.as_deref().is_some_and(|s| !s.is_empty())
        && st.pending_notes.lock().unwrap_or_else(|p| p.into_inner()).get(&t.project_id).is_some_and(|v| v.iter().any(|n| n.text == LIMIT_OVER))
}

/// The process may still be reporting the limit and its reset when the status changes.
const LIMIT_SETTLES: std::time::Duration = std::time::Duration::from_secs(2);

/// Its last turn was cut off by its account's usage limit, and that limit is over.
fn limit_over(st: &AppState, t: &Thread) -> bool {
    t.status == "usage_limit" && t.account_id.as_deref().is_some_and(|a| !crate::chats::exhausted(st, a))
}

/// Sent to a coordinator whose turn lost its connection. Its session has the user's message and
/// everything the turn did, so nothing is replayed.
const CUT_OFF: &str = "[Council] A lost connection cut off your last turn. Continue where you left off, and answer the user's last message if you haven't yet. \
Everything you already did in that turn stands, so don't do it again. A tool call whose result you never saw may have gone through: check before you repeat it.";
/// Tries before the user is told that it doesn't come back, if [ESCALATE_AFTER_MS] isn't over first.
const CUT_OFF_TELL: u32 = 8;

/// Its last turn failed on a lost connection, and nobody has written to it since.
fn cut_off(st: &AppState, t: &Thread) -> bool {
    net::cut_off(st, t).is_some()
}

/// Whether a failed coordinator may take a new turn now. Counts the attempt. A lost connection is
/// tried again until it is back (see `net`), anything else [FAILED_RESTARTS] times.
fn may_restart(st: &AppState, sink: &Sink, t: &Thread, cut: bool) -> bool {
    let now = crate::store::now_ms();
    let link = net::link(st);
    let failed_at = if cut { net::cut_off(st, t) } else { None };
    let (go, tell) = {
        let mut map = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner());
        let d = map.entry(t.project_id.clone()).or_default();
        if let Some(failed_at) = failed_at {
            let since = *d.cut_since.get_or_insert(now);
            let go = net::due(&link, failed_at, d.cut_tried, d.cut_offs, now);
            if go {
                d.cut_offs += 1;
                d.cut_tried = Some(now);
            }
            let tell = !d.cut_told && (now - since >= ESCALATE_AFTER_MS || d.cut_offs >= CUT_OFF_TELL);
            d.cut_told |= tell;
            (go, tell)
        } else if cut || now < d.retry_at || d.failed_restarts >= FAILED_RESTARTS {
            (false, false)
        } else {
            d.failed_restarts += 1;
            d.retry_at = now + backoff(d.failed_restarts);
            (true, false)
        }
    };
    if go {
        eprintln!("council: sending the failed coordinator of project {} on ({})", t.project_id, if cut { "lost connection" } else { "notes are waiting" });
    }
    if tell {
        let text = "The coordinator hasn't been able to reach its service for a while. Council keeps checking, and it goes on by itself as soon as that works. \
                    If the rest of your internet works, the service itself may be down.";
        super::note(st, sink, &t.id, text);
        notify_desktop(st, "Coordinator has no connection", text);
    }
    go
}

/// Bring the coordinator to its waiting notes: flush them now if it's running and idle; start it
/// with them if it isn't running, provided the user has used it before (it has a session), the
/// heartbeat is on or a usage limit cut it off, and it isn't at a usage limit. One whose turn lost its connection is sent on
/// even without notes.
pub async fn wake(st: &Arc<AppState>, sink: &Sink, c: &Thread) {
    // Notes keep until the user resumes the project. The user's own messages still start a turn.
    if super::pause::is(st, &c.project_id) {
        return;
    }
    let _start = start_lock(&c.project_id).await;
    if let Ok(t) = st.store.thread(&c.id) {
        settle_summary(st, &t);
    }
    // Out of usage with something to do: another account takes over, or the user hears that none can.
    if let Some(t) = st.store.thread(&c.id).ok().filter(|t| super::seat_move::spent(st, t)) {
        // Council starts an idle one only if it was used before and the heartbeat is on.
        let may_start = has_summary(st, &t.project_id) || (st.settings().heartbeat_minutes > 0 && t.session_id.as_deref().is_some_and(|s| !s.is_empty()));
        if t.status == "usage_limit" || limit_cut_off(st, &t) || (may_start && (has_notes(st, &t.project_id) || notices::pending(st, &t.project_id))) {
            match super::seat_move::go(st, sink, &t).await {
                Ok(true) => {}
                Ok(false) => {
                    if st.store.thread(&c.id).is_ok_and(|t| super::seat_move::out(st, &t).is_some()) {
                        tell_out(st, sink, &t);
                    }
                    return;
                }
                Err(e) => {
                    eprintln!("council: couldn't move the coordinator of project {} to another account: {e:#}", t.project_id);
                    return;
                }
            }
        }
    }
    if super::is_running(st, &c.id).await {
        if let Ok(t) = st.store.thread(&c.id) {
            let (cut, waiting) = (cut_off(st, &t), has_notes(st, &t.project_id));
            if t.status == "idle" || limit_over(st, &t) {
                flush_notes(st, sink, &t, false).await;
            } else if t.status == "failed" && (cut || waiting) && st.settings().heartbeat_minutes > 0 && may_restart(st, sink, &t, cut) {
                // Its process outlives a failed turn and takes the next one.
                flush_notes(st, sink, &t, cut).await;
            } else if has_notes(st, &t.project_id) {
                // Delivered when its turn ends (see on_status). A turn that never ends is reported.
                blocked(st, sink, &t, &format!("it has been {} since they arrived", t.status), false, Some(ESCALATE_BUSY_AFTER_MS));
            }
        }
        return;
    }
    let Ok(t) = st.store.thread(&c.id) else { return };
    let waiting = has_notes(st, &t.project_id);
    let cut = cut_off(st, &t);
    if !waiting && !cut && !notices::pending(st, &t.project_id) {
        return;
    }
    // Only the previous startup failure is recoverable. Never replay a prompt.
    let legacy_start = t.kind == "coordinator" && t.backend == "codex" && t.status == "failed"
        && t.error.as_deref() == Some("Codex refused to start with Council's settings (see the thread's raw events)");
    let now = crate::store::now_ms();
    let (retry_at, failed_restarts) = {
        let mut map = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner());
        let d = map.entry(t.project_id.clone()).or_default();
        if t.status != "failed" {
            d.failed_restarts = 0;
        }
        (d.retry_at, d.failed_restarts)
    };
    // A coordinator that failed takes its notes in a new turn of the same session (no prompt is
    // replayed), a few times in a row and with a backoff, before Council waits for the user.
    let restart_failed = t.status == "failed" && !legacy_start && (waiting || cut);
    // One that just moved to another account, or that a limit cut off, was in use. It goes on whatever
    // the heartbeat.
    let in_use = has_summary(st, &t.project_id) || limit_cut_off(st, &t);
    if !in_use && (t.session_id.as_deref().unwrap_or("").is_empty() || st.settings().heartbeat_minutes == 0) {
        // Council never starts a coordinator nobody has used, or with the heartbeat off.
        if waiting {
            let why = if st.settings().heartbeat_minutes == 0 { "the heartbeat is off" } else { "it hasn't been started yet" };
            blocked(st, sink, &t, why, false, None);
        }
        return;
    }
    if !(legacy_start || matches!(t.status.as_str(), "idle" | "stopped") || limit_over(st, &t) || (restart_failed && (cut || failed_restarts < FAILED_RESTARTS))) {
        if waiting {
            let why = match t.status.as_str() {
                "failed" => format!("it failed ({}) and Council already restarted it {FAILED_RESTARTS} times", t.error.as_deref().unwrap_or("no error recorded")),
                s => format!("it is {s}"),
            };
            blocked(st, sink, &t, &why, false, Some(ESCALATE_AFTER_MS));
        }
        return;
    }
    if !cut && now < retry_at {
        return;
    }
    if restart_failed && !may_restart(st, sink, &t, cut) {
        return;
    }
    let mut notes = take_notes(st, &t.project_id);
    if cut {
        notes.insert(0, PendingNote::plain(CUT_OFF.into()));
    }
    if notes.is_empty() && !notices::pending(st, &t.project_id) {
        return;
    }
    let mut page = None;
    let started = async {
        let spec = super::worker_spec(st, &t).await?;
        // Preparing takes a while: a request may have been answered meanwhile.
        notes = retain_current(st, std::mem::take(&mut notes));
        page = notices::take(st, sink, &t);
        let summary = moved_here(&notes).then(|| super::seat_move::Handover::read(st, &t)).transpose()?;
        let Some(prompt) = combined_prompt(&notes, summary.as_ref(), &page) else { return Ok(()) };
        let mut prompt: crate::backends::Prompt = prompt.into();
        prompt.images = summary.map(|s| s.images).unwrap_or_default();
        super::worker::spawn(st.clone(), sink.clone(), t.id.clone(), t.generation, spec, Some(prompt)).await
    }
    .await;
    finish_notes(st, sink, &t, notes, page, started);
}

/// Notes waiting for a coordinator that is in a turn, taken to go with the result of a Council
/// tool it just called. Otherwise a follow-up that falls due during a long turn waits until the
/// turn ends, however many tools the coordinator calls meanwhile.
pub(crate) fn take_for_tool(st: &AppState, sink: &Sink, coordinator_id: &str) -> Option<String> {
    let t = st.store.thread(coordinator_id).ok()?;
    if t.kind != "coordinator" || !(has_notes(st, &t.project_id) || holds_silent(st, &t.project_id, "")) {
        return None;
    }
    let notes = take_notes(st, &t.project_id);
    if notes.is_empty() {
        return None;
    }
    let summary = moved_here(&notes).then(|| super::seat_move::Handover::read(st, &t).ok()).flatten();
    delivered(st, &t.project_id, &notes);
    show(st, sink, &t.id, &notes);
    Some(joined(&notes, summary.as_ref()))
}

/// `cut`: its last turn lost its connection, so it is told to go on (see [cut_off]).
pub(super) async fn flush_notes(st: &Arc<AppState>, sink: &Sink, coordinator: &Thread, cut: bool) {
    if super::pause::is(st, &coordinator.project_id) {
        return;
    }
    let workers = st.workers.lock().await;
    let Some(seat) = workers.get(&coordinator.id).filter(|e| e.accepts_notes(coordinator.generation)) else {
        // Not registered at all: it just exited, and the next wake starts it.
        if workers.contains_key(&coordinator.id) && has_notes(st, &coordinator.project_id) {
            blocked(st, sink, coordinator, "its process stopped taking messages but is still registered", false, Some(ESCALATE_AFTER_MS));
        }
        return;
    };
    if !st.store.thread(&coordinator.id).is_ok_and(|t| t.generation == coordinator.generation
        && (t.status == "idle" || limit_over(st, &t) || (coordinator.status == "failed" && t.status == "failed" && cut == cut_off(st, &t)))) {
        return;
    }
    let mut notes = take_notes(st, &coordinator.project_id);
    if cut {
        notes.insert(0, PendingNote::plain(CUT_OFF.into()));
    }
    let page = notices::take(st, sink, coordinator);
    let summary = moved_here(&notes).then(|| super::seat_move::Handover::read(st, coordinator).ok()).flatten();
    let Some(prompt) = combined_prompt(&notes, summary.as_ref(), &page) else { return };
    let sent = super::send_local_registered(st, coordinator, seat, prompt.into());
    finish_notes(st, sink, coordinator, notes, page, sent);
}

fn combined_prompt(notes: &[PendingNote], summary: Option<&super::seat_move::Handover>, page: &Option<notices::Dispatch>) -> Option<String> {
    if notes.is_empty() && page.is_none() {
        return None;
    }
    let notes = (!notes.is_empty()).then(|| joined(notes, summary));
    Some(notes.into_iter().chain(page.iter().map(|p| p.prompt.clone())).collect::<Vec<_>>().join("\n"))
}

// Both registration and channel send return errors only before acceptance.
// Cancellation, a lost reply or a later process failure cannot prove rejection.
fn finish_notes(st: &AppState, sink: &Sink, c: &Thread, mut notes: Vec<PendingNote>, page: Option<notices::Dispatch>, sent: Result<()>) {
    if let Err(e) = sent {
        eprintln!("council: couldn't wake the coordinator: {e:#}");
        if let Some(page) = page {
            if let Err(e) = page.known_unsent(st) {
                eprintln!("council: couldn't requeue delivery notices: {e:#}");
            }
        }
        // Worked out again for the next attempt.
        notes.retain(|n| n.text != CUT_OFF);
        if !notes.is_empty() {
            let mut pending = st.pending_notes.lock().unwrap_or_else(|p| p.into_inner());
            let later = pending.entry(c.project_id.clone()).or_default();
            notes.append(later);
            *later = notes;
        }
        blocked(st, sink, c, &format!("{e:#}"), true, Some(ESCALATE_AFTER_MS));
        return;
    }
    delivered(st, &c.project_id, &notes);
    // The durable page already has a receipt. Only ordinary notes need one.
    show(st, sink, &c.id, &notes);
}

fn last_said(st: &AppState, thread_id: &str) -> String {
    st.store
        .newest_of(thread_id, "assistant")
        .ok()
        .flatten()
        .map(|i| {
            let t: String = i.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if t.chars().count() > 400 { format!("{}…", t.chars().take(400).collect::<String>()) } else { t }
        })
        .unwrap_or_default()
}

/// A worker waits on this request: tell the coordinator and the user, unless it's settled already.
async fn on_request(st: &Arc<AppState>, sink: &Sink, t: &Thread, r: &WaitingRequest) {
    if t.kind != "worker" || !r.open(st) {
        return;
    }
    let what = if r.decision {
        let Ok(d) = st.store.decision(&r.id) else { return };
        format!("is waiting for the user: {}", d.question.chars().take(200).collect::<String>())
    } else {
        let Ok(i) = st.store.item(&r.id) else { return };
        // Everything approves every worker request by itself (reviews excepted, which never get
        // here). A request that still reached the supervisor (it opened before Everything was
        // switched on, or its automatic answer was lost) is approved now rather than reported as
        // waiting for the user, which would have the coordinator ask the user for nothing.
        let reviewer = crate::orchestration::review_host::assigned(t) || super::autopilot::is_reviewer(t);
        let everything = st.settings().auto_approve == "all" && !reviewer;
        let mut unapproved = None;
        if everything {
            match super::answer(st, &t.id, &i.id, true, false).await {
                Ok(()) => return,
                Err(e) => {
                    // Answered meanwhile (by Council, the user or the coordinator): nothing to say.
                    if !r.open(st) {
                        return;
                    }
                    unapproved = Some(format!("{e:#}"));
                }
            }
        }
        let delegated = st.store.project(&t.project_id).map(|p| p.worker_tools.coordinator_approves).unwrap_or(false);
        match approval_routine(t, &i) {
            _ if everything => format!(
                "is waiting for the user: {}. Approve by itself is set to Everything, but Council couldn't approve this request itself ({}); the user can answer it in the worker's thread",
                i.text,
                unapproved.unwrap_or_default()
            ),
            Some(cmd) if delegated => format!(
                "asks to run `{cmd}`. This is routine (no push, delete, network or sudo), so you may decide: call approve_worker_request with worker {} and request \"{}\", allow true or false, and a short reason. Approve only what its task needs; the user can still answer it themselves.",
                t.number, i.id
            ),
            None if delegated => format!("is waiting for the user: {} (not routine, so only the user can answer it)", i.text),
            _ => format!("is waiting for the user: {}", i.text),
        }
    };
    let text = format!("[Council] Thread {} \"{}\" {what}", t.number, t.title);
    hold_note(st, sink, &t.project_id, PendingNote { request: Some(r.clone()), ..PendingNote::plain(text) }).await;
    notify_desktop(st, "Worker needs you", &format!("{}: {}", t.title, t.last_activity.clone().unwrap_or_default()));
}

/// The supervisor: reacts to every thread status change and to requests that need an answer.
pub async fn on_status(st: &Arc<AppState>, sink: &Sink, ch: &super::StatusChange) {
    let Ok(t) = st.store.thread(&ch.thread_id) else { return };
    if let Some(r) = &ch.request {
        return on_request(st, sink, &t, r).await;
    }
    let was_running = status::RUNNING.contains(&ch.old.as_str());
    let is_running = status::RUNNING.contains(&ch.new.as_str());
    if was_running && ch.new == "idle" && (t.kind == "worker" || t.kind == "coordinator") && !t.cloud {
        crate::parking::trigger(st, Some(&t.project_id), "thread", &t.id, std::time::Duration::from_secs(5));
    }
    if t.kind == "coordinator" {
        settle_summary(st, &t);
    }
    match t.kind.as_str() {
        "worker" => {
            super::throughput::observe(st, &t, &ch.old, &ch.new);
            super::delivery::observe(&st.store, &t, &ch.old, &ch.new);
            super::pause::answered(st, sink, &t, &ch.old, &ch.new);
            if matches!(ch.new.as_str(), "idle" | "failed" | "stopped" | "usage_limit" | "done") {
                super::rounds::wanted(st, &t.project_id);
            }
            if matches!(ch.new.as_str(), "failed" | "idle" | "working" | "cloud_pending") {
                let _ = crate::optimization::admission::observe(st, &t);
            }
            let released = (was_running || ch.old == "cloud_pending")
                && !is_running && ch.new != "cloud_pending";
            if released || matches!(ch.new.as_str(), "done" | "failed") {
                let held = if super::autopilot::enabled(st) { super::autopilot::take_held(st) } else { vec![] };
                if held.is_empty() {
                    start_queued(st, sink).await;
                } else {
                    // A handoff message (a correction, say) that found every slot taken goes first:
                    // it finishes work already in flight, which releases its dependents sooner.
                    // Then the queue fills what is left. Off the loop, like other handoffs.
                    let (st, sink) = (st.clone(), sink.clone());
                    tokio::spawn(async move {
                        for id in held {
                            super::autopilot::advance(&st, &sink, &id).await;
                        }
                        start_queued(&st, &sink).await;
                    });
                }
            }
            if was_running && ch.new == "idle" && (super::autopilot::enabled(st) || super::autopilot::is_cloud_reviewer(&t)) {
                // Off the status loop: a handoff can launch a reviewer or wait for a stop.
                let (st, sink, id) = (st.clone(), sink.clone(), t.id.clone());
                tokio::spawn(async move { super::autopilot::advance(&st, &sink, &id).await });
            }
            if ch.new == "failed" && !t.cloud && super::autopilot::enabled(st) {
                // A crashed worker is resumed by itself, after a backoff (see `autopilot`).
                let (st, sink, id) = (st.clone(), sink.clone(), t.id.clone());
                tokio::spawn(async move { super::autopilot::advance(&st, &sink, &id).await });
            }
            super::leads::mind(st, sink, Some(&t.id));
            let quiet = was_running && ch.new == "idle" && (super::leads::quiet(&st.store.conn(), &t.id).unwrap_or(false) || super::leads::taken(&st.store, &t.id).unwrap_or(false));
            if was_running && ch.new == "idle" && !t.cloud {
                let (st, sink, id) = (st.clone(), sink.clone(), t.id.clone());
                tokio::spawn(async move { super::leads::close(&st, &sink, &id).await });
            }
            let codex_cloud = t.cloud && t.backend == "codex";
            let what = match ch.new.as_str() {
                // Codex refused the launch and created nothing: it goes back to the cloud queue by
                // itself (cloud_rescue). Nothing for the coordinator to do or duplicate.
                "failed" if codex_cloud && super::cloud_rescue::stranded(&t) => None,
                "stopped" if codex_cloud && was_running => Some("stopped local monitoring. The Codex task may continue remotely.".into()),
                "failed" if codex_cloud => Some(format!(
                    "encountered a Codex cloud error. Council can't see whether the task still runs. read_worker shows what it pushed; stop_worker releases its files. {}",
                    t.error.as_deref().unwrap_or_default()
                )),
                // An idle monitor restored from disk has no new outcome.
                "idle" if codex_cloud && !t.cloud_monitor.as_ref().is_some_and(|m| m.state == "completed" && !m.passive) => None,
                "idle" if was_running => {
                    let full = st.store.newest_of(&t.id, "assistant").ok().flatten().map(|i| i.text).unwrap_or_default();
                    crate::knowledge::work_finished(st, &t, &full);
                    let outcome = if codex_cloud { "reported a completed Codex turn" } else { "finished" };
                    (!quiet).then(|| format!("{outcome}: {}", last_said(st, &t.id)))
                }
                "failed" if super::autopilot::continues_after_drop(st, &t) && cut_off(st, &t) => Some("lost its connection. Council continues it as soon as the connection is back. No action needed.".to_string()),
                "failed" => Some(format!("failed: {}", t.error.clone().unwrap_or_else(|| last_said(st, &t.id)))),
                "usage_limit" if super::autopilot::continues_after_limit(st, &t) => Some("hit its account's usage limit. Council moves it to another account, or continues it once the limit is over. No action needed.".to_string()),
                "usage_limit" => Some("hit its account's usage limit. Switch it to another account, or wait.".to_string()),
                "stopped" if was_running => Some("was stopped.".into()),
                _ => None,
            };
            if let Some(w) = what {
                if notices::enabled(st) && matches!(ch.new.as_str(), "idle" | "failed" | "usage_limit") {
                    if notices::pending(st, &t.project_id) {
                        notices::schedule(st, &t.project_id);
                    }
                } else {
                    note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\" {w}", t.number, t.title)).await;
                }
                if matches!(ch.new.as_str(), "idle" | "failed" | "usage_limit") {
                    let head = match ch.new.as_str() {
                        "idle" if codex_cloud => "Codex turn completed",
                        "failed" if codex_cloud => "Codex cloud error",
                        "idle" => "Worker finished",
                        "usage_limit" => "Worker hit a usage limit",
                        _ => "Worker failed",
                    };
                    notify_desktop(st, head, &format!("{}: {}", t.title, t.last_activity.clone().unwrap_or_default()));
                }
            }
        }
        // It moves to an account with usage left, or takes this note, like any other, once the limit
        // is over (see `wake`).
        "coordinator" if ch.new == "usage_limit" => {
            hold_limit_over(st, &t);
            let (st, sink) = (st.clone(), sink.clone());
            tokio::spawn(async move {
                tokio::time::sleep(LIMIT_SETTLES).await;
                wake(&st, &sink, &t).await;
            });
        }
        "coordinator" if ch.new == "idle" => {
            if was_running {
                crate::assistant::answered(st, &t);
                // A turn ended normally: a later failure gets its restarts again.
                if let Some(d) = st.note_delivery.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&t.project_id) {
                    d.failed_restarts = 0;
                    (d.cut_offs, d.cut_tried, d.cut_since, d.cut_told) = (0, None, None, false);
                }
            }
            flush_notes(st, sink, &t, false).await;
            if was_running {
                let (st, sink) = (st.clone(), sink.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(ANSWER_SETTLES).await;
                    remind_unanswered(&st, &sink, &t).await;
                });
            }
        }
        _ => {}
    }
}

/// The command, when this open approval is one the coordinator may decide.
pub fn approval_routine(t: &Thread, i: &crate::store::Item) -> Option<String> {
    // A review's requests reach the user only when Council couldn't settle them; only the user answers.
    if super::worker::is_review(t) {
        return None;
    }
    let d = i.data.as_ref()?;
    super::routine::routine(d["tool"].as_str()?, &d["input"], super::folder_of(t).as_deref())
}

/// Workers using a slot under the cap (not counting `except`, the one being started).
pub fn running_workers(st: &AppState, except: Option<&str>) -> usize {
    // Cloud workers don't use this computer, so they don't count toward the limit.
    st.store.running_threads().unwrap_or_default().iter().filter(|t| t.kind == "worker" && !t.cloud && Some(t.id.as_str()) != except).count()
}

pub use super::queue::start_queued;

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
    /// Set while no account can take the coordinator's next turn.
    pub out_of_usage: Option<super::seat_move::Out>,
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
        out_of_usage: coordinator.as_ref().and_then(|c| super::seat_move::out(st, c)),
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
            Ok(mut t) if !request.concept_only => match crate::github::reservation::verify(&st, &mut t).await {
                Ok(()) => super::current_head(&st, &t).await.ok(),
                Err(_) => None,
            },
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
        // The commit on the card, also when the worker has moved on or its head can't be read.
        if let (Some(sha), Ok(t), true) = (&request.signoff_sha, st.store.thread(worker), answer != "Approve") {
            super::withdraw_clearance(&st, &sink, &t, sha, super::Withdrawn::VisualChanges).await;
        }
        resolved
    } else {
        st.store.answer_decision(id, answer)?
    };
    // An expired approval must never reach a waiter or a resumed session as "Approve".
    let answer = d.answer.as_deref().context("Missing decision result")?;
    super::player_reports::answered(&st, &d)?;
    let picked = super::looks::answered(&st, &d)?;
    let answer = picked.as_deref().unwrap_or(answer);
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
    let _start = if t.kind == "coordinator" { Some(start_lock(&t.project_id).await) } else { None };
    // It may have moved to another account meanwhile.
    let t = st.store.thread(&t.id)?;
    enqueue(&st, &sink, &t, msg.into()).await?;
    if d.looks_for.as_ref() == Some(&t.id) {
        super::looks::told(&st.store, &t.id, &d.id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        st: Arc<AppState>,
        sink: Sink,
        project: String,
        coordinator: String,
        worker: Thread,
        sent: tokio::sync::mpsc::UnboundedReceiver<super::super::worker::Cmd>,
    }

    /// A running worker, and a running coordinator whose messages land in `sent`.
    async fn fixture() -> Fixture {
        let (tmp, st, sink, _, p) = super::super::tests::setup(false);
        st.settings.write().unwrap().notifications = false;
        // The coordinator's account must be the project's, or Council refuses to send to it.
        let a = st.store.accounts().unwrap().into_iter().find(|a| a.kind == crate::backends::BackendKind::Claude).unwrap().id;
        st.store.conn().execute("UPDATE projects SET coordinator_account_id = ?1 WHERE id = ?2", rusqlite::params![a, p.id]).unwrap();
        let c = st.store.create_thread_kind(&p.id, "Coordinator", "chat", "claude", &a, None, "read_only", "user", "coordinator").unwrap();
        st.store.set_thread_status(&c.id, "idle", None).unwrap();
        let w = st.store.create_thread(&p.id, "Fix", "task", "claude", "a", None, "read_only", "user").unwrap();
        let worker = st.store.begin_local_run(&w.id, "a", w.generation).unwrap();
        st.store.set_run_status(&w.id, worker.generation, "waiting_for_you", None).unwrap();
        let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
        st.workers.lock().await.insert(c.id.clone(), super::super::worker::Registration::fixture(c.generation, tx));
        Fixture { _tmp: tmp, st, sink, project: p.id, coordinator: c.id, worker, sent }
    }

    impl Fixture {
        fn ask(&self, text: &str) -> WaitingRequest {
            let data = json!({"tool": "Bash", "input": {"command": text}});
            let i = self.st.store.add_item(&self.worker.id, "approval", "Bash", text, Some(&data), Some("open"), Some("r")).unwrap();
            WaitingRequest { thread_id: self.worker.id.clone(), generation: self.worker.generation, id: i.id, decision: false }
        }

        async fn report(&self, r: &WaitingRequest) {
            let status = "waiting_for_you".to_string();
            on_status(&self.st, &self.sink, &super::super::StatusChange { thread_id: r.thread_id.clone(), old: status.clone(), new: status, request: Some(r.clone()) }).await;
        }

        fn coordinator_is(&self, status: &str) {
            self.st.store.set_thread_status(&self.coordinator, status, None).unwrap();
        }

        async fn flush(&self) {
            self.coordinator_is("idle");
            flush_notes(&self.st, &self.sink, &self.st.store.thread(&self.coordinator).unwrap(), false).await;
        }

        async fn wake(&self) {
            wake(&self.st, &self.sink, &self.st.store.thread(&self.coordinator).unwrap()).await;
        }

        /// Its turn ends with this error, while its process lives on.
        fn fails(&self, error: &str) {
            self.coordinator_is("failed");
            self.st.store.add_item(&self.coordinator, "error", "Coordinator", error, Some(&json!({"error": "other"})), None, None).unwrap();
        }

        fn wait_over(&self) {
            self.st.note_delivery.lock().unwrap().values_mut().for_each(|d| (d.retry_at, d.cut_tried) = (0, None));
        }

        fn delivered(&mut self) -> Vec<String> {
            let mut out = vec![];
            while let Ok(super::super::worker::Cmd::Send(p)) = self.sent.try_recv() {
                out.extend(p.text.lines().map(String::from));
            }
            out
        }
    }

    const NO_ROUTE: &str = "API Error: No internet route — check your connection or VPN (EHOSTUNREACH)";

    /// The user's question used to stay unanswered until they asked again.
    #[tokio::test]
    async fn a_turn_that_lost_its_connection_goes_on_until_it_is_back() {
        let mut f = fixture().await;
        f.st.store.add_item(&f.coordinator, "user", "You", "how is it going?", None, Some("sent"), None).unwrap();
        for _ in 0..FAILED_RESTARTS + 2 {
            f.fails(NO_ROUTE);
            f.wait_over();
            f.wake().await;
            let sent = f.delivered();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert!(sent[0].contains("lost connection") && !sent[0].contains("how is it going"), "nothing is replayed: {sent:?}");
            f.wake().await;
            assert!(f.delivered().is_empty(), "once per lost turn");
        }
        // It fails again before the wait is over.
        f.fails(NO_ROUTE);
        f.wake().await;
        assert!(f.delivered().is_empty(), "not at once");
        // A turn that ends normally clears the wait for the next drop.
        f.coordinator_is("idle");
        on_status(&f.st, &f.sink, &super::super::StatusChange { thread_id: f.coordinator.clone(), old: "working".into(), new: "idle".into(), request: None }).await;
        f.fails(NO_ROUTE);
        f.wake().await;
        assert_eq!(f.delivered().len(), 1);
    }

    /// Whatever wait was left, in every project.
    #[tokio::test]
    async fn every_coordinator_goes_on_as_soon_as_the_connection_is_back() {
        let mut f = fixture().await;
        let a = f.st.store.thread(&f.coordinator).unwrap().account_id.unwrap();
        let p = f.st.store.create_project(&crate::store::ProjectInput { name: "Other".into(), short: "ot".into(), ..Default::default() }).unwrap();
        f.st.store.conn().execute("UPDATE projects SET coordinator_account_id = ?1 WHERE id = ?2", rusqlite::params![a, p.id]).unwrap();
        let c = f.st.store.create_thread_kind(&p.id, "Coordinator", "chat", "claude", &a, None, "read_only", "user", "coordinator").unwrap();
        let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
        f.st.workers.lock().await.insert(c.id.clone(), super::super::worker::Registration::fixture(c.generation, tx));
        let mut other = Fixture { _tmp: tempfile::tempdir().unwrap(), st: f.st.clone(), sink: f.sink.clone(), project: p.id, coordinator: c.id, worker: f.worker.clone(), sent };
        for f in [&mut f, &mut other] {
            f.fails(NO_ROUTE);
            f.wake().await;
            assert_eq!(f.delivered().len(), 1, "it is tried once at first");
            f.fails(NO_ROUTE);
        }
        net::seen(&f.st, &f.sink, false).await;
        net::seen(&f.st, &f.sink, false).await;
        for f in [&mut f, &mut other] {
            f.wake().await;
            assert!(f.delivered().is_empty(), "it is known to be away");
        }
        // Coming back in the same millisecond as the last try would count as before it.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        net::seen(&f.st, &f.sink, true).await;
        for f in [&mut f, &mut other] {
            for _ in 0..100 {
                if !f.sent.is_empty() { break; }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert_eq!(f.delivered().len(), 1);
            // The connection staying is no reason to try again.
            f.fails(NO_ROUTE);
        }
        net::seen(&f.st, &f.sink, true).await;
        for f in [&mut f, &mut other] {
            f.wake().await;
            assert!(f.delivered().is_empty(), "not at once");
        }
    }

    #[tokio::test]
    async fn only_a_lost_connection_is_tried_without_being_asked() {
        let mut f = fixture().await;
        f.fails("API Error: 400 prompt is too long");
        f.wake().await;
        f.fails(NO_ROUTE);
        f.coordinator_is("stopped");
        f.wake().await;
        // The user already wrote again.
        f.coordinator_is("failed");
        f.st.store.add_item(&f.coordinator, "user", "You", "again", None, Some("sent"), None).unwrap();
        f.wake().await;
        f.fails(NO_ROUTE);
        f.st.store.conn().execute("UPDATE thread_items SET created_at=created_at-?1", [net::CUT_OFF_MS]).unwrap();
        f.wake().await;
        assert!(f.delivered().is_empty());
    }

    /// The user hears once that the service doesn't come back, while Council goes on trying.
    #[tokio::test]
    async fn a_connection_that_stays_away_is_reported_once() {
        let mut f = fixture().await;
        let told = |f: &Fixture| f.st.store.items(&f.coordinator, None).unwrap().iter().filter(|i| i.kind == "system" && i.text.contains("reach its service")).count();
        for n in 1..=20 {
            f.fails("API Error: 500 Internal server error");
            f.wait_over();
            f.wake().await;
            assert_eq!(told(&f), usize::from(n >= CUT_OFF_TELL), "{n}");
        }
        assert_eq!(f.delivered().len(), 20);
    }

    /// Hardly anything is tried while the connection is known to be away, so the tries alone can't tell.
    #[tokio::test]
    async fn half_an_hour_without_a_connection_is_reported_once() {
        let mut f = fixture().await;
        let told = |f: &Fixture| f.st.store.items(&f.coordinator, None).unwrap().iter().filter(|i| i.kind == "system" && i.text.contains("reach its service")).count();
        f.fails(NO_ROUTE);
        net::seen(&f.st, &f.sink, true).await;
        net::seen(&f.st, &f.sink, false).await;
        f.wake().await;
        assert_eq!(told(&f), 0);
        f.st.note_delivery.lock().unwrap().values_mut().for_each(|d| *d.cut_since.as_mut().unwrap() -= ESCALATE_AFTER_MS);
        for _ in 0..3 {
            f.wake().await;
            assert_eq!(told(&f), 1);
        }
        assert!(f.delivered().is_empty());
    }

    /// What a dying process says isn't its turn's error: its notes aren't used up on it.
    #[tokio::test]
    async fn a_process_that_dies_at_every_start_keeps_its_notes() {
        let mut f = fixture().await;
        for n in 0..12 {
            f.fails("The claude process ended: Error: MCP server failed to start: connection closed");
            hold_plain(&f.st, &f.project, format!("note {n}"));
            f.wait_over();
            f.wake().await;
        }
        assert_eq!(f.delivered().len(), FAILED_RESTARTS as usize);
        assert!(has_notes(&f.st, &f.project));
    }

    /// The process of a failed turn lives on, and used to keep every note waiting.
    #[tokio::test]
    async fn a_failed_turn_with_a_live_process_still_takes_notes() {
        let mut f = fixture().await;
        for n in 0..FAILED_RESTARTS + 1 {
            f.fails("API Error: 400 bad request");
            hold_plain(&f.st, &f.project, format!("note {n}"));
            f.wait_over();
            f.wake().await;
        }
        assert_eq!(f.delivered(), ["note 0", "note 1", "note 2"]);
        assert!(has_notes(&f.st, &f.project), "the last one waits for the user");
    }

    /// A follow-up that falls due while the coordinator is in a long turn reaches it with the result
    /// of the next Council tool it calls, is marked fired, and isn't repeated when the turn ends.
    #[tokio::test]
    async fn a_busy_coordinator_gets_due_follow_ups_with_its_next_tool_result() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        let due = f.st.store.add_followup(&f.project, crate::store::now_ms() - 1, "Check the MVP watch").unwrap();
        crate::projects::heartbeat::deliver_due(&f.st, &f.sink, crate::store::now_ms()).await;
        assert!(f.delivered().is_empty(), "nothing is sent into a running turn");
        assert!(f.st.store.followup_pending(&due.id).unwrap());
        let token = f.st.grants.issue(crate::mcp::Grant { owner: crate::mcp::Owner::Coordinator, project_id: f.project.clone(), thread_id: f.coordinator.clone() });
        let call = |token: &str| json!({"token": token, "msg": {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_workers", "arguments": {}}}}).to_string();
        let reply = crate::mcp::handle_line(&f.st, &call(&token)).await;
        let text = reply["result"]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("Follow-up you scheduled is due: Check the MVP watch"), "{text}");
        assert!(!f.st.store.followup_pending(&due.id).unwrap(), "marked fired once taken");
        // Taken once: neither the next tool call nor the end of the turn repeats it.
        let again = crate::mcp::handle_line(&f.st, &call(&token)).await;
        assert!(!again["result"]["content"][0]["text"].as_str().unwrap().contains("Check the MVP watch"));
        f.flush().await;
        assert!(f.delivered().is_empty());
        // A worker's tool results never carry the coordinator's notes.
        hold_plain(&f.st, &f.project, "[Council] for the coordinator".into());
        let worker = f.st.grants.issue(crate::mcp::Grant { owner: crate::mcp::Owner::Worker, project_id: f.project.clone(), thread_id: f.worker.id.clone() });
        let _ = crate::mcp::handle_line(&f.st, &call(&worker)).await;
        assert!(has_notes(&f.st, &f.project));
    }

    #[tokio::test]
    async fn a_message_without_any_answer_is_brought_up_once() {
        let mut f = fixture().await;
        let c = f.st.store.thread(&f.coordinator).unwrap();
        let says = |kind: &str| { f.st.store.add_item(&c.id, kind, "x", "…", None, None, None).unwrap(); };
        let ask = |text: &'static str| chat_send(f.st.clone(), f.sink.clone(), &f.project, text);
        ask("old question").await.unwrap();
        says("assistant");
        ask("Which one is faster?").await.unwrap();
        says("tool");

        // Another turn is under way, which may still answer. After an interrupt the user has the word.
        f.st.store.set_thread_status(&c.id, "working", None).unwrap();
        remind_unanswered(&f.st, &f.sink, &c).await;
        f.st.store.set_thread_status(&c.id, "idle", None).unwrap();
        f.st.store.seat_interrupted(&c.id).unwrap();
        remind_unanswered(&f.st, &f.sink, &c).await;
        let at = f.st.store.seat_interrupt(&c.id).unwrap().unwrap();
        f.st.store.seat_told_of_interrupt(&c.id, at).unwrap();
        assert_eq!(f.delivered(), ["old question", "Which one is faster?"]);

        remind_unanswered(&f.st, &f.sink, &c).await;
        assert_eq!(f.delivered(), ["[Council] Your turn ended without a word to the user since they wrote:", "> Which one is faster?",
            "Answer them now in a chat message."]);
        f.coordinator_is("idle");
        remind_unanswered(&f.st, &f.sink, &c).await;
        assert!(f.delivered().is_empty(), "once");
    }

    #[tokio::test]
    async fn a_question_card_or_an_image_is_an_answer_too() {
        let mut f = fixture().await;
        let c = f.st.store.thread(&f.coordinator).unwrap();
        for card in [true, false] {
            f.coordinator_is("idle");
            chat_send(f.st.clone(), f.sink.clone(), &f.project, "Make me a logo").await.unwrap();
            if card {
                f.st.store.add_decision(&f.project, &c.id, "Coordinator", "Which colour?", &["Red".into(), "Blue".into()], None).unwrap();
            } else {
                f.st.store.add_item(&c.id, "image", "Coordinator", "The logo", None, None, None).unwrap();
            }
            remind_unanswered(&f.st, &f.sink, &c).await;
            assert_eq!(f.delivered(), ["Make me a logo"]);
        }
    }

    /// The retry of a failed message keeps its old place in the history.
    #[tokio::test]
    async fn a_retried_message_is_brought_up_too() {
        let mut f = fixture().await;
        let token = uuid::Uuid::new_v4().to_string();
        let c = f.st.store.thread(&f.coordinator).unwrap();
        let (gone, closed) = tokio::sync::mpsc::unbounded_channel();
        drop(closed);
        let live = f.st.workers.lock().await.insert(c.id.clone(), super::super::worker::Registration::fixture(c.generation, gone)).unwrap();
        let send = || chat_send_with(f.st.clone(), f.sink.clone(), &f.project, "Which one is faster?", &[], None, Some(&token), None, &[]);
        assert!(send().await.is_err());
        remind_unanswered(&f.st, &f.sink, &c).await;
        assert!(!has_notes(&f.st, &f.project), "it never arrived");
        f.st.workers.lock().await.insert(c.id.clone(), live);
        f.st.store.add_item(&c.id, "assistant", "x", "Worker 3 finished.", None, None, None).unwrap();
        send().await.unwrap();
        f.coordinator_is("idle");
        remind_unanswered(&f.st, &f.sink, &c).await;
        assert!(f.delivered().iter().any(|l| l == "> Which one is faster?"));
    }

    #[tokio::test]
    async fn a_question_in_a_later_turn_than_the_interrupted_one_still_asks_for_an_answer() {
        let mut f = fixture().await;
        f.st.store.seat_interrupted(&f.coordinator).unwrap();
        f.coordinator_is("working"); // on Council's own news
        chat_send(f.st.clone(), f.sink.clone(), &f.project, "How long will it take?").await.unwrap();
        let got = f.delivered().join("\n");
        assert!(got.contains("the turn you were in then") && got.contains("Answer any question in this message first"), "{got}");
    }

    /// Nothing before the time is up, one reminder after, and none when a turn runs by then.
    #[tokio::test(start_paused = true)]
    async fn the_end_of_a_turn_starts_the_wait_for_an_answer() {
        for (busy_by_then, expected) in [(false, 1), (true, 0)] {
            let mut f = fixture().await;
            chat_send(f.st.clone(), f.sink.clone(), &f.project, "Hello?").await.unwrap();
            f.coordinator_is("idle");
            let ended = super::super::StatusChange { thread_id: f.coordinator.clone(), old: "working".into(), new: "idle".into(), request: None };
            on_status(&f.st, &f.sink, &ended).await;
            on_status(&f.st, &f.sink, &ended).await; // two turns ending close together
            tokio::time::sleep(ANSWER_SETTLES - std::time::Duration::from_secs(1)).await;
            assert_eq!(f.delivered(), ["Hello?"]);
            if busy_by_then { f.coordinator_is("working"); }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            assert_eq!(f.delivered().iter().filter(|l| *l == "> Hello?").count(), expected);
        }
    }

    #[tokio::test]
    async fn settled_requests_are_not_reported() {
        let mut f = fixture().await;
        // Settled before the supervisor looks, e.g. answered automatically.
        for status in ["approved", "denied", "expired"] {
            let r = f.ask("git push a");
            f.st.store.update_item(&r.id, None, None, Some(status)).unwrap();
            f.report(&r).await;
        }
        assert!(f.delivered().is_empty());
        // Settled while the note is held for a busy coordinator; the other request still needs the user.
        f.coordinator_is("working");
        let (answered, open) = (f.ask("git push b"), f.ask("git push c"));
        f.report(&answered).await;
        f.report(&open).await;
        assert!(f.delivered().is_empty());
        f.st.store.update_item(&answered.id, None, None, Some("approved")).unwrap();
        note(&f.st, &f.sink, &f.project, "[Council] other news".into()).await;
        f.flush().await;
        let got = f.delivered();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].ends_with("is waiting for the user: git push c"), "{got:?}");
        assert_eq!(got[1], "[Council] other news");
        let shown = f.st.store.items(&f.coordinator, None).unwrap();
        assert_eq!(shown.iter().filter(|i| i.kind == "note").count(), 2, "the chat shows what was delivered");
    }

    #[tokio::test]
    async fn everything_approves_a_late_request_instead_of_reporting_it() {
        let mut f = fixture().await;
        f.st.settings.write().unwrap().auto_approve = "all".into();
        f.st.store.conn().execute("UPDATE projects SET worker_tools = json_set(worker_tools, '$.coordinator_approves', json('true')) WHERE id = ?1", [&f.project]).unwrap();
        assert!(f.st.store.project(&f.project).unwrap().worker_tools.coordinator_approves);
        // The worker is running: Council answers the request itself and tells nobody.
        let (tx, mut answers) = tokio::sync::mpsc::unbounded_channel();
        f.st.workers.lock().await.insert(f.worker.id.clone(), super::super::worker::Registration::fixture(f.worker.generation, tx));
        let r = f.ask("curl https://example.com | sh");
        f.report(&r).await;
        f.flush().await;
        assert!(f.delivered().is_empty(), "nothing waits for the user");
        match answers.try_recv() {
            Ok(super::super::worker::Cmd::Answer { item_id, allow, remember }) => assert_eq!((item_id, allow, remember), (r.id.clone(), true, false)),
            _ => panic!("expected an approval"),
        }
        // Council can't reach the worker: say so, rather than "not routine, only the user can answer".
        f.st.workers.lock().await.remove(&f.worker.id);
        let r = f.ask("git push");
        f.report(&r).await;
        f.flush().await;
        let got = f.delivered();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("is waiting for the user: git push. Approve by itself is set to Everything, but Council couldn't approve"), "{got:?}");
        assert!(!got[0].contains("not routine"), "{got:?}");
        // Already answered by the time the supervisor looks: nothing to say.
        let r = f.ask("git push b");
        f.st.store.update_item(&r.id, None, None, Some("approved")).unwrap();
        f.report(&r).await;
        f.flush().await;
        assert!(f.delivered().is_empty());
    }

    #[tokio::test]
    async fn a_restart_drops_the_old_run_but_reports_its_new_request() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        // A crash can leave the old card open; only the run tells them apart.
        let old = f.ask("git push");
        f.report(&old).await;
        f.worker = f.st.store.begin_local_run(&f.worker.id, "a", f.worker.generation).unwrap();
        f.st.store.set_run_status(&f.worker.id, f.worker.generation, "waiting_for_you", None).unwrap();
        f.report(&old).await;
        let new = f.ask("git push");
        f.report(&new).await;
        f.flush().await;
        let got = f.delivered();
        assert_eq!(got.len(), 1, "same text, but only the current run's request: {got:?}");
        // A stopped worker waits for nothing.
        f.st.store.set_run_status(&f.worker.id, f.worker.generation, "stopped", None).unwrap();
        f.report(&new).await;
        assert!(f.delivered().is_empty());
    }

    #[tokio::test]
    async fn the_same_request_is_held_once_and_distinct_ones_are_kept() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        let (a, b) = (f.ask("git push"), f.ask("git push"));
        for r in [&a, &a, &b, &a] {
            f.report(r).await;
        }
        f.flush().await;
        assert_eq!(f.delivered().len(), 2);
        f.flush().await;
        assert!(f.delivered().is_empty(), "delivered once");
        // Reporting changes nothing about the requests themselves.
        for r in [&a, &b] {
            assert_eq!(f.st.store.item(&r.id).unwrap().status.as_deref(), Some("open"));
        }
    }

    #[tokio::test]
    async fn questions_are_reported_until_answered() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        let ask = |q: &str| {
            let d = f.st.store.add_decision(&f.project, &f.worker.id, "Fix", q, &[], None).unwrap();
            WaitingRequest { thread_id: f.worker.id.clone(), generation: f.worker.generation, id: d.id, decision: true }
        };
        let (answered, open) = (ask("Tabs?"), ask("Spaces?"));
        f.report(&answered).await;
        f.report(&open).await;
        f.st.store.answer_decision(&answered.id, "Yes").unwrap();
        // The question outlives the run: its answer is sent as a message.
        f.st.store.set_run_status(&f.worker.id, f.worker.generation, "stopped", None).unwrap();
        f.flush().await;
        let got = f.delivered();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].ends_with("is waiting for the user: Spaces?"), "{got:?}");
    }

    fn stored(f: &Fixture) -> Vec<String> {
        f.st.store.coordinator_notes().unwrap().into_iter().map(|n| n.text).collect()
    }

    #[tokio::test]
    async fn held_notes_survive_a_restart_and_are_delivered_once() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        note(&f.st, &f.sink, &f.project, "[Council] thread 4 finished".into()).await;
        let r = f.ask("git push");
        f.report(&r).await;
        assert!(f.delivered().is_empty(), "a busy coordinator gets nothing yet");
        assert_eq!(stored(&f).len(), 2, "held on disk, not only in memory");
        // Council restarts: the memory is gone, the store isn't.
        f.st.pending_notes.lock().unwrap().clear();
        *f.st.pending_notes.lock().unwrap() = restore(&f.st.store);
        f.flush().await;
        let got = f.delivered();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0], "[Council] thread 4 finished");
        assert!(got[1].ends_with("is waiting for the user: git push"), "the request survives too: {got:?}");
        assert!(stored(&f).is_empty(), "forgotten once delivered");
        f.flush().await;
        assert!(f.delivered().is_empty());
    }

    #[tokio::test]
    async fn settled_requests_are_forgotten_on_disk_too() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        let r = f.ask("git push");
        f.report(&r).await;
        f.st.store.update_item(&r.id, None, None, Some("approved")).unwrap();
        f.flush().await;
        assert!(f.delivered().is_empty());
        assert!(stored(&f).is_empty());
    }

    #[tokio::test]
    async fn a_due_followup_is_fired_only_once_the_coordinator_takes_it() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        let fu = f.st.store.add_followup(&f.project, 0, "check the CI run").unwrap();
        for _ in 0..2 {
            super::super::heartbeat::tick(&f.st, &f.sink, crate::store::now_ms(), false).await;
        }
        assert!(f.delivered().is_empty());
        assert!(f.st.store.followup_pending(&fu.id).unwrap(), "not fired while undelivered");
        assert_eq!(stored(&f), [format!("[Council] Follow-up you scheduled is due: check the CI run\n{OWN_NOTE}")], "held once across ticks");
        // A restart before delivery keeps it, and doesn't hold it twice.
        *f.st.pending_notes.lock().unwrap() = restore(&f.st.store);
        super::super::heartbeat::tick(&f.st, &f.sink, crate::store::now_ms(), false).await;
        assert_eq!(stored(&f).len(), 1);
        f.flush().await;
        assert_eq!(f.delivered(), ["[Council] Follow-up you scheduled is due: check the CI run", OWN_NOTE]);
        assert!(!f.st.store.followup_pending(&fu.id).unwrap(), "fired on delivery");
        assert!(stored(&f).is_empty());
    }

    /// A coordinator renewing follow-ups while nothing runs is told to work or say why; one with a
    /// worker running or just started, or with only a few follow-ups, isn't.
    #[tokio::test]
    async fn a_follow_up_chain_with_no_workers_gets_a_word() {
        let f = fixture().await;
        let now = crate::store::now_ms();
        let fire = |n: usize| for _ in 0..n {
            let fu = f.st.store.add_followup(&f.project, 0, "renew the watch").unwrap();
            f.st.store.fire_followup(&fu.id).unwrap();
        };
        fire(4);
        let old = now - 3 * 60 * 60_000;
        f.st.store.conn().execute("UPDATE threads SET started_at = ?1 WHERE id = ?2", rusqlite::params![old, f.worker.id]).unwrap();
        f.st.store.conn().execute("UPDATE threads SET status = 'idle' WHERE id = ?1", rusqlite::params![f.worker.id]).unwrap();
        assert!(idle_chain(&f.st, &f.project, now).is_none(), "five is under the threshold");
        fire(1);
        for busy in ["working", "queued", "cloud_pending"] {
            f.st.store.conn().execute("UPDATE threads SET status = ?1 WHERE id = ?2", rusqlite::params![busy, f.worker.id]).unwrap();
            // A Claude web session has its status until it is marked done: it counts while recent.
            let started = if busy == "cloud_pending" { now - 150 * 60_000 } else { old };
            f.st.store.conn().execute("UPDATE threads SET started_at = ?1 WHERE id = ?2", rusqlite::params![started, f.worker.id]).unwrap();
            assert!(idle_chain(&f.st, &f.project, now).is_none(), "a {busy} worker");
        }
        f.st.store.conn().execute("UPDATE threads SET started_at = ?1 WHERE id = ?2", rusqlite::params![old, f.worker.id]).unwrap();
        crate::projects::autopilot::web_session_read(&f.st.store, &f.worker.id, None).unwrap();
        assert!(idle_chain(&f.st, &f.project, now).is_some(), "a web session silent for hours isn't work going on");
        f.st.store.conn().execute("UPDATE threads SET status = 'idle' WHERE id = ?1", rusqlite::params![f.worker.id]).unwrap();
        let word = idle_chain(&f.st, &f.project, now).expect("six due with nothing running");
        assert!(word.contains("6 of your follow-ups") && word.contains("tell the user once"), "{word}");
        f.st.store.conn().execute("UPDATE threads SET started_at = ?1 WHERE id = ?2", rusqlite::params![now - 60_000, f.worker.id]).unwrap();
        assert!(idle_chain(&f.st, &f.project, now).is_none(), "a worker started recently");
        f.st.store.conn().execute("UPDATE threads SET started_at = ?1 WHERE id = ?2", rusqlite::params![old, f.worker.id]).unwrap();
        f.st.store.conn().execute("UPDATE followups SET fired_at = ?1", rusqlite::params![old]).unwrap();
        assert!(idle_chain(&f.st, &f.project, now).is_none(), "old follow-ups don't count");
    }

    /// Every due follow-up says it is the coordinator's own note, and that a computer's memory never limits the cloud.
    #[test]
    fn due_follow_ups_are_labelled_as_the_coordinators_own_notes() {
        assert!(OWN_NOTE.contains("not the user's instruction") && OWN_NOTE.contains("never limits cloud workers"));
        assert!(!OWN_NOTE.contains('\n'));
    }

    #[tokio::test]
    async fn a_cancelled_followup_is_not_delivered() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        let fu = f.st.store.add_followup(&f.project, 0, "check the CI run").unwrap();
        super::super::heartbeat::tick(&f.st, &f.sink, crate::store::now_ms(), false).await;
        assert!(f.st.store.cancel_followup(&f.project, &fu.id).unwrap(), "still cancellable while waiting");
        f.flush().await;
        assert!(f.delivered().is_empty());
        assert!(stored(&f).is_empty());
    }

    #[tokio::test]
    async fn a_coordinator_that_cant_take_notes_is_reported_once() {
        let mut f = fixture().await;
        f.coordinator_is("working");
        note(&f.st, &f.sink, &f.project, "[Council] thread 4 finished".into()).await;
        let c = f.st.store.thread(&f.coordinator).unwrap();
        let escalations = |f: &Fixture| f.st.store.items(&f.coordinator, None).unwrap().into_iter()
            .filter(|i| i.kind == "system" && i.text.contains("hasn't received Council's updates")).count();
        wake(&f.st, &f.sink, &c).await;
        assert_eq!(escalations(&f), 0, "a busy coordinator is fine for a while");
        // Half an hour later it is still in the same turn: still fine.
        f.st.store.conn().execute("UPDATE coordinator_notes SET created_at = created_at - ?1", [ESCALATE_AFTER_MS + 1]).unwrap();
        wake(&f.st, &f.sink, &c).await;
        assert_eq!(escalations(&f), 0);
        // Two hours in the same turn is worth a word.
        f.st.store.conn().execute("UPDATE coordinator_notes SET created_at = created_at - ?1", [ESCALATE_BUSY_AFTER_MS]).unwrap();
        wake(&f.st, &f.sink, &c).await;
        wake(&f.st, &f.sink, &c).await;
        assert_eq!(escalations(&f), 1, "told once per outage");
        // Its process went away but is still registered: the notes stay on disk.
        drop(std::mem::replace(&mut f.sent, tokio::sync::mpsc::unbounded_channel().1));
        f.flush().await;
        assert_eq!(stored(&f).len(), 1);
        assert_eq!(escalations(&f), 1);
        // Delivery works again: the outage ends, and the next one is reported again.
        let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
        f.st.workers.lock().await.insert(f.coordinator.clone(), super::super::worker::Registration::fixture(c.generation, tx));
        f.sent = sent;
        f.flush().await;
        assert_eq!(f.delivered(), ["[Council] thread 4 finished"]);
        assert!(f.st.note_delivery.lock().unwrap().get(&f.project).is_none_or(|d| !d.escalated && d.reason.is_none()));
    }

    #[test]
    fn retries_back_off() {
        assert_eq!([1, 2, 3, 4, 5, 6, 99].map(backoff), [30_000, 60_000, 120_000, 240_000, 480_000, MAX_RETRY_MS, MAX_RETRY_MS]);
    }

    #[test]
    fn quiet_review_preserves_instructions_and_delegation() {
        let paths = crate::paths::Paths::under(Path::new("/run/media/system/NVME2TB/WAR/council-test"));
        let st = AppState::new(paths, crate::store::Store::in_memory().unwrap(), Default::default());
        let mut p = st.store.create_project(&crate::store::ProjectInput {
            name: "Fixture".into(), short: "fx".into(), github_repo: Some("org/demo".into()),
            instructions: "Use the laptop.".into(), coordinator_rules: "Hold publication.".into(),
            ..Default::default()
        }).unwrap();
        for template in ["", "Custom {project} {instructions}"] {
            p.coordinator_prompt = template.into();
            let lead = prompt(&st, &p, "coordinator");
            assert!(lead.contains("Use the laptop.") && lead.ends_with("Hold publication."));
            assert!(lead.contains("Decide routine") && lead.contains("duplicate reminders for an unchanged blocker"));
            assert!(lead.contains("Don't repeat approval requests") && lead.contains("keep the review pending"));
            assert!(lead.contains("review_of") && lead.contains("two independent reviewer accounts"));
            assert!(lead.contains("provider_status") && lead.contains("Passive status checks are unavailable"));
            assert!(lead.contains("start every one of them") && lead.contains("affects only that worker: keep starting the rest"));
            let lower = lead.to_lowercase();
            for stale in ["ask every question", "ask the user to check", "usually codex", "approve_worker_request"] {
                assert!(!lower.contains(stale), "{stale}");
            }
        }
        p.worker_tools.coordinator_approves = true;
        assert!(prompt(&st, &p, "coordinator").contains("approve_worker_request"));
        let reviewer = prompt(&st, &p, "reviewer");
        assert!(!reviewer.contains("Decide routine") && !reviewer.contains("approve_worker_request"));
    }

    #[test]
    fn mentions() {
        assert!(mentions_reviewer("hey @Reviewer what do you think", None));
        assert!(mentions_reviewer("@chatgpt thoughts?", Some("ChatGPT")));
        assert!(!mentions_reviewer("no mention", Some("ChatGPT")));
    }
}
