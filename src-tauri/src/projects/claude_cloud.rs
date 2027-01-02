//! Only create() may start a session. All other paths require its persisted receipt.
use super::{cloud, git, note, web_turns, web_watch, AppState, Project, Sink, Thread};
use crate::{
    backends::{
        claude::cloud::{seed_folder, valid_id, Client, NoSession},
        Account, BackendKind,
    },
    github,
    orchestration::web_refusal,
};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, Ordering::SeqCst}, Arc},
    time::Duration,
};

fn launcher_key(account: &Account, repo: &str) -> String {
    let mut key = Sha256::new();
    key.update(repo.to_ascii_lowercase());
    key.update([0]);
    key.update(&account.id);
    key.update([0]);
    if let Some(folder) = &account.folder {
        key.update(folder.as_os_str().as_encoded_bytes());
    }
    format!("{:x}", key.finalize())
}

/// A large repository takes minutes to download, even at depth 1.
const CLONE_LIMIT: Duration = Duration::from_secs(300);

/// Trust belongs to a path. Serialize only the local launch, across processes,
/// leaving each web session independent after its launcher exits.
struct LaunchSlot {
    _lock: File,
    path: PathBuf,
}

impl LaunchSlot {
    async fn acquire(data: &Path, account: &Account, repo: &str) -> Result<Self> {
        let root = data.join("claude-launchers");
        let slot = root.join(launcher_key(account, repo));
        for dir in [&root, &slot] {
            if let Err(e) = fs::DirBuilder::new().mode(0o700).create(dir) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(e.into());
                }
            }
            let meta = fs::symlink_metadata(dir)?;
            ensure!(
                meta.is_dir() && !meta.is_symlink(),
                "Invalid Claude launcher directory"
            );
        }
        let lock = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&slot)?;
        tokio::time::timeout(Duration::from_secs(900), async {
            loop {
                // SAFETY: the directory descriptor remains open for the lifetime of the slot.
                if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    return Ok::<_, std::io::Error>(());
                }
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("Claude launcher is busy. No new session requested")??;
        Ok(Self {
            _lock: lock,
            path: slot.join("repo"),
        })
    }

    fn fresh(&self) -> Result<tempfile::TempDir> {
        // Remove only an empty placeholder. Files here come from a launch that Council's exit cut
        // off, or from the owner's setup of this folder, and nothing says which. Never adopt or
        // delete them, but move them aside: left in place they would refuse every later launch of
        // this account and repository. The lock is held, so no launch is using them.
        let parent = self.path.parent().context("Missing launcher directory")?;
        if let Err(e) = fs::remove_dir(&self.path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                let real = fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_dir() && !m.is_symlink());
                ensure!(real, "Inspect the unsafe Claude launch path {} manually before retrying", self.path.display());
                let aside = parent.join(format!("leftover-{}", crate::store::now_ms()));
                ensure!(fs::symlink_metadata(&aside).is_err(), "Cannot move the files left in {} aside", self.path.display());
                fs::rename(&self.path, &aside)
                    .with_context(|| format!("Cannot move the files left in {} aside", self.path.display()))?;
                eprintln!("council: moved what an earlier Claude launch left in {} to {}", self.path.display(), aside.display());
            }
        }
        Ok(tempfile::Builder::new().prefix("repo").rand_bytes(0).tempdir_in(parent)?)
    }
}

impl Drop for LaunchSlot {
    fn drop(&mut self) {
        // The temporary checkout drops first. Leave an empty folder for owner setup.
        let _ = fs::DirBuilder::new().mode(0o700).create(&self.path);
    }
}

pub fn applies(t: &Thread) -> bool {
    t.cloud && t.backend == "claude"
}

/// A Claude web session reports no end of turn. Its brief asks it to end the commit that finishes
/// the assignment with this trailer line, so the pushed branch itself says when it is done.
pub const DONE_TRAILER: &str = "Council-Done";

/// The exact trailer line for this worker's launch (turn 0) or a later message (see
/// [`web_turns`]).
pub fn done_line(t: &Thread, turn: i64) -> String {
    match turn {
        0 => format!("{DONE_TRAILER}: {}", t.id),
        n => format!("{DONE_TRAILER}: {} {n}", t.id),
    }
}

/// How a reviewer hands in its report. It has no other way back to Council: see [`report`].
fn review_rule(t: &Thread, turn: i64) -> String {
    let branch = t.branch.as_deref().unwrap_or_default();
    format!(
        "Your reply doesn't reach Council, so hand in the review as one empty commit on your own branch: `git checkout -B {branch} origin/{base}`, `git commit --allow-empty -F <file>`, `git push origin {branch}` (add another empty commit if you already pushed one; never force). Change no files and push nowhere else. The message starts with a subject line and your summary, which everyone who can see the repository can read, so quote no secrets. It ends with exactly these two lines: `{}` and then your `{} PASS|FAIL|BLOCKED <full commit SHA>` line. Push only when the review is finished. The one exception are check-ins, which go to a branch of their own. {}",
        done_line(t, turn),
        cloud::VERDICT_PREFIX,
        web_watch::check_in_rule(t, turn),
        base = t.base.as_deref().unwrap_or("main"),
    )
}

/// What the brief asks of the session about finishing.
fn finish_rule(t: &Thread) -> String {
    if t.profile == "read_only" {
        return review_rule(t, 0);
    }
    format!(
        "Push often to `{}`; Council treats a push as a checkpoint. Only when the whole assignment is finished and pushed, end the last commit message with the line `{}` (or push an empty commit with that line) so Council knows you are done and starts an independent review. Never add that line to a checkpoint. {}",
        t.branch.as_deref().unwrap_or_default(),
        done_line(t, 0),
        web_watch::check_in_rule(t, 0),
    )
}

/// What every later message asks. Only a line with its own number shows that the session finished
/// this message and not an earlier one.
fn follow_up_rule(t: &Thread, turn: i64) -> String {
    if t.profile == "read_only" {
        return review_rule(t, turn);
    }
    format!(
        "Council's finish line changes with every message. When everything you were asked is finished and pushed to `{}`, end the last commit message with the line `{}`, or push an empty commit with that line if nothing needed to change. Don't use an earlier `{DONE_TRAILER}` line again. {}",
        t.branch.as_deref().unwrap_or_default(),
        done_line(t, turn),
        web_watch::check_in_rule(t, turn),
    )
}

/// The rule as the session gets it, for the test of the hook that reads it.
#[cfg(test)]
pub(super) fn done_rule(t: &Thread, turn: i64) -> String {
    if turn == 0 { finish_rule(t) } else { follow_up_rule(t, turn) }
}

/// The newest turn a commit message marks as finished for this worker, if it carries its trailer.
pub fn finish_mark(message: &str, t: &Thread) -> Option<i64> {
    let bare = done_line(t, 0);
    message.lines().filter_map(|l| {
        let rest = l.trim().strip_prefix(&bare)?;
        if rest.is_empty() {
            return Some(0);
        }
        rest.strip_prefix(' ')?.trim().parse().ok().filter(|n| *n > 0)
    }).max()
}

pub(super) async fn commit_message(st: &AppState, repo: &str, head: &str) -> Result<String> {
    ensure!(sha(head), "Invalid Claude branch head");
    let path = format!("repos/{repo}/commits/{head}");
    github::gh(st, &["api", &path, "-q", ".commit.message"].map(String::from)).await
}

/// The turn a commit message marks as finished, if any. A number Council never gave out says
/// nothing about a later message.
fn marked_turn(st: &AppState, message: &str, t: &Thread) -> Result<Option<i64>> {
    let (given, _) = web_turns::latest(&st.store, &t.id)?;
    Ok(finish_mark(message, t).map(|n| if n > given { 0 } else { n }))
}

/// The turn that the commit at `head` on GitHub marks as finished for this worker, if any.
pub async fn finished(st: &AppState, repo: &str, head: &str, t: &Thread) -> Result<Option<i64>> {
    let message = commit_message(st, repo, head).await?;
    super::delivery::record_evidence_lines(&st.store, t, &message);
    marked_turn(st, &message, t)
}

/// A reviewer's report from the commit at `head`, without its finish trailer, and the turn it
/// finishes. None while that commit isn't signed with the trailer only this reviewer was given.
pub async fn report(st: &AppState, repo: &str, head: &str, t: &Thread) -> Result<Option<(i64, String)>> {
    let message = commit_message(st, repo, head).await?;
    let Some(turn) = marked_turn(st, &message, t)? else { return Ok(None) };
    Ok(Some((turn, report_text(&message))))
}

/// The report in a reviewer's commit message. A web session signs its commits by itself, below
/// whatever it was told to end them with, so the attribution at the very end goes: the verdict must
/// be the report's last line (`cloud::parse_verdict`). Anything else below the verdict stays, and
/// the verdict then doesn't count.
fn report_text(message: &str) -> String {
    let attribution = |l: &str| {
        let l = l.trim().to_ascii_lowercase();
        l.is_empty()
            || ["co-authored-by:", "signed-off-by:", "claude-session:", "https://claude.ai/code/"].iter().any(|p| l.starts_with(p))
            || l.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).starts_with("generated with [claude code]")
            || l.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).starts_with("generated by [claude code]")
    };
    let mut lines: Vec<&str> = message.lines().filter(|l| !l.trim().starts_with(DONE_TRAILER)).collect();
    while lines.last().is_some_and(|l| attribution(l)) {
        lines.pop();
    }
    lines.join("\n").trim().to_string()
}

fn sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn safe_ref(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

fn target<'a>(p: &'a Project, t: &'a Thread) -> Result<(&'a str, &'a str, &'a str)> {
    let repo = p
        .github_repo
        .as_deref()
        .context("Claude cloud needs a GitHub repo")?;
    github::check_repo(repo)?;
    let base = t.base.as_deref().context("Missing base")?;
    let branch = t.branch.as_deref().context("Missing branch")?;
    ensure!(
        repo.split('/')
            .all(|s| !matches!(s, "." | "..") && !s.starts_with('-'))
            && base == p.base_branch.as_deref().unwrap_or("main")
            && safe_ref(base)
            && safe_ref(branch)
            && branch != base,
        "Invalid or changed Claude cloud repository or branch"
    );
    Ok((repo, base, branch))
}

fn pinned<'a>(p: &Project, t: &'a Thread) -> Result<&'a str> {
    let (repo, _, _) = target(p, t)?;
    let (saved, base) = t
        .cloud_env
        .as_deref()
        .and_then(|v| v.split_once('@'))
        .context("No verified Claude launch base")?;
    ensure!(
        t.original_repo(repo).unwrap_or(repo) == saved && sha(base),
        "Project differs from Claude's launch repository"
    );
    ensure!(
        t.status != "starting",
        "Claude cloud launch still in progress"
    );
    session(t)?;
    Ok(base)
}

pub fn session(t: &Thread) -> Result<&str> {
    t.session_id.as_deref().filter(|s|valid_id(s)).context("No verified Claude session. Council won't launch again by itself. Start a new worker for this task.")
}

fn clean(dir: &Path, repo: &str, base: &str, expected: &str) -> Result<()> {
    let origin = git::git(dir, &["remote", "get-url", "origin"])?;
    let url = origin.trim().trim_end_matches(".git");
    ensure!(
        [
            format!("https://github.com/{repo}"),
            format!("git@github.com:{repo}")
        ]
        .contains(&url.to_string())
            && git::git(dir, &["symbolic-ref", "--short", "HEAD"])?.trim() == base
            && git::git(dir, &["rev-parse", "HEAD"])?.trim() == expected
            && git::git(
                dir,
                &[
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all"
                ]
            )?
            .is_empty(),
        "Claude launcher must be a clean checkout of the configured GitHub base"
    );
    Ok(())
}

/// Downloads for one launch attempt while merges keep landing on the base. After these the launch
/// goes back to the queue.
const MOVED_TRIES: usize = 2;

/// From this size on GitHub, a launch gets a checkout without most files.
///
/// Claude's session clones from GitHub by itself. The files here matter only where it can't (the
/// repository lacks Claude's GitHub App): then the CLI uploads this checkout, needs every file for
/// that, and takes at most 100 MB. So a small repository is still downloaded whole. For a large one
/// that was gigabytes, written and deleted again with every launch.
const LARGE: u64 = 500_000_000;

/// How long launches download a repository whole after Claude may not have accepted less.
const WHOLE_FOR_MS: i64 = 24 * 3_600_000;

fn download_whole_for_a_while(st: &AppState, repo: &str) {
    if let Err(e) = st.store.set_whole_checkout(repo, crate::store::now_ms() + WHOLE_FOR_MS) {
        eprintln!("council: couldn't note that {repo} needs a whole checkout: {e:#}");
    }
}

/// Whether a launch may leave most of the repository's files on GitHub. Without an answer, no: a whole
/// download works for every repository.
async fn may_be_light(st: &AppState, repo: &str) -> bool {
    !st.store.whole_checkout(repo).unwrap_or(true) && github::repo_size(st, repo).await.is_ok_and(|bytes| bytes >= LARGE)
}

/// What a launch that made no session says about its light checkout.
#[derive(Debug, PartialEq)]
enum Light {
    /// Claude turned the checkout down, so there is no session and it can be asked again.
    Refused,
    /// The checkout may be why. A session may exist, so this launch isn't repeated.
    Suspect,
    /// The cause is another one.
    Innocent,
}

/// What Claude Code says when it won't upload a checkout (docs, "Send local repositories without GitHub").
/// It starts no session then. A launch is asked again only after these words.
const TURNED_DOWN: &str = "notuploadingthisworkingtree";

fn judge(e: &anyhow::Error) -> Light {
    let squeeze = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let has = |text: &str, words: &[&str]| words.iter().any(|w| text.contains(w));
    let text = squeeze(&format!("{e:#}"));
    // Claude's service answered, so the launcher was done with the checkout. This is also how a
    // refused account looks.
    if has(&text, &["statuscode", "cloudsessioncreatefailed"]) {
        return Light::Innocent;
    }
    let Some(ended) = e.downcast_ref::<NoSession>() else { return Light::Suspect };
    let printed = squeeze(&ended.printed);
    let network = super::autopilot::may_pass(&anyhow::anyhow!("{}", ended.printed))
        || has(&printed, &["timedout", "timeout", "tooktoolong", "connection", "temporarily", "ratelimit", "couldnotresolve", "unreachable", "earlyeof", "econn", "enotfound"]);
    // `readable` puts "[link removed]" where a session was named.
    let session = has(&printed, &["created", "view:", "--teleport", "linkremoved", "uploaded"]);
    if printed.contains(TURNED_DOWN) && !network && !session {
        return Light::Refused;
    }
    // Fetching or uploading files that the checkout lacks can look like a lost connection.
    let files = has(&printed, &["bundle", "upload", "workingtree", "promisor", "fetch", "blob"]);
    if network && !session && !files { Light::Innocent } else { Light::Suspect }
}

/// Download the newest commit of `base` into `dir`. `light` leaves out every file below the top folder.
async fn download(st: &AppState, dir: &Path, repo: &str, base: &str, light: bool) -> Result<()> {
    let path = dir.to_str().context("Invalid launcher path")?;
    let mut clone = ["repo", "clone", repo, path, "--", "--depth", "1", "--single-branch", "--branch", base].map(String::from).to_vec();
    if light {
        clone.extend(["--filter=blob:none", "--sparse"].map(String::from));
    }
    github::gh_within(st, &clone, CLONE_LIMIT).await.map(|_| ())
}

/// A fresh checkout of the base on GitHub to launch from, and its commit. Only reads GitHub.
///
/// The download takes minutes in a large repository, and a merge may land on the base meanwhile.
/// The session starts from GitHub's newest commit and is told to stop on any other, so an outdated
/// download is made again. It used to fail the launch for good, more often the more was merged.
async fn checkout(st: &AppState, slot: &LaunchSlot, repo: &str, base: &str, branch: &str, continues: bool, mut light: bool) -> Result<(tempfile::TempDir, String)> {
    for _ in 0..MOVED_TRIES {
        let mut dir = slot.fresh()?;
        if let Err(e) = download(st, dir.path(), repo, base, light).await {
            if !light || super::autopilot::may_pass(&e) {
                return Err(e);
            }
            eprintln!("council: the light checkout of {repo} failed, downloading it whole: {e:#}");
            light = false;
            drop(dir);
            dir = slot.fresh()?;
            download(st, dir.path(), repo, base, light).await?;
        }
        let expected = github::branch_head(st, repo, base)
            .await?
            .filter(|v| sha(v))
            .context("Missing GitHub base commit")?;
        ensure!(
            continues || github::branch_head(st, repo, branch).await?.is_none(),
            "Claude worker branch already exists on GitHub"
        );
        if git::git(dir.path(), &["rev-parse", "HEAD"])?.trim() == expected {
            return Ok((dir, expected));
        }
    }
    // `autopilot::may_pass` knows these words.
    anyhow::bail!("{base} {BASE_MOVED} while it was being downloaded for this launch")
}

/// Nothing is wrong with the launch: it only has to be tried again.
pub(super) const BASE_MOVED: &str = "kept moving on GitHub";

pub async fn create(
    st: &AppState,
    p: &Project,
    t: &Thread,
    account: &Account,
    brief: &str,
) -> Result<String> {
    launch(st, p, t, account, brief, None).await
}

/// Start a session for `t`. `takeover` is the message number that a fresh session on a branch with
/// earlier work starts at (see `web_watch::restart`); the worker's first session has none.
pub(super) async fn launch(
    st: &AppState,
    p: &Project,
    t: &Thread,
    account: &Account,
    brief: &str,
    takeover: Option<i64>,
) -> Result<String> {
    super::cloud::check_profile(&t.profile)?;
    anyhow::ensure!(t.profile != "read_only" || super::autopilot::is_cloud_reviewer(t), "Read-only Claude cloud work is unsupported: Council can't tell when its turn ends. Only reviews can run there.");
    let (repo, base, branch) = target(p, t)?;
    github::enabled(st)?;
    ensure!(
        t.session_id.is_none() && t.cloud_env.is_none() == takeover.is_none() && t.status == "starting",
        "Refusing to repeat a Claude launch"
    );
    st.store.check_branch_owner(p, &t.id, branch)?;
    let program = crate::setup::find_cli(BackendKind::Claude, &st.settings(), &st.paths.home)?;
    let slot = LaunchSlot::acquire(&st.paths.data, account, repo).await?;
    let mut light = may_be_light(st, repo).await;
    loop {
        let mut verdict = Light::Innocent;
        let result = attempt(st, t, account, brief, takeover, &program, &slot, (repo, base, branch), light, &mut verdict).await;
        if !light || result.is_ok() || verdict == Light::Innocent {
            return result;
        }
        download_whole_for_a_while(st, repo);
        if verdict == Light::Suspect {
            let text = format!("If Claude started no session, the small checkout of {repo} may be why. Council downloads the whole repository for its launches in the next 24 hours.");
            st.store.add_item(&t.id, "system", "Council", &text, None, None, None)?;
            return result;
        }
        st.store.take_back_cloud_dispatch(&t.id, takeover.is_some())?;
        let text = format!("Claude didn't accept a checkout of {repo} without all its files, and started nothing. Council downloads the whole repository and asks once more.");
        st.store.add_item(&t.id, "system", "Council", &text, None, None, None)?;
        light = false;
    }
}

/// One download and one request. After a request that failed without naming a session, `verdict` says
/// whether a light checkout may be why.
#[allow(clippy::too_many_arguments)]
async fn attempt(
    st: &AppState,
    t: &Thread,
    account: &Account,
    brief: &str,
    takeover: Option<i64>,
    program: &Path,
    slot: &LaunchSlot,
    (repo, base, branch): (&str, &str, &str),
    light: bool,
    verdict: &mut Light,
) -> Result<String> {
    // Nothing has been asked of Claude yet, so a slow GitHub is worth a second try.
    let (dir, expected) = match checkout(st, slot, repo, base, branch, takeover.is_some(), light).await {
        Err(e) if format!("{e:#}").contains(github::TOO_LONG) => checkout(st, slot, repo, base, branch, takeover.is_some(), light).await?,
        done => done?,
    };
    let cwd = dir.path();
    git::valid_branch(cwd, branch)?;
    clean(cwd, repo, base, &expected)?;
    // The launcher path is fixed per account and repo, so accept its trust and
    // onboarding here, as the owner would by opening Claude Code in it once.
    seed_folder(account, &st.paths.home, cwd)?;
    // Pin the repository and commit before crossing the launch boundary. A takeover keeps the pin
    // that the work on its branch started from.
    if takeover.is_none() {
        st.store.set_thread_cloud(&t.id, Some(&format!("{repo}@{expected}")), branch, base)?;
    }
    let task = format!("Council requires {repo} at {base} commit {expected}. Check HEAD before editing. Stop on mismatch. Push only the assigned branch, never open a PR. {}\n{brief}", takeover.map_or_else(|| finish_rule(t), |turn| follow_up_rule(t, turn)));
    // From here on the session has been asked to mark its finish, so silence is no longer the
    // only evidence of completion (see autopilot::claude_facts).
    if let Err(e) = super::autopilot::promise_finish_marker(st, &t.id) {
        eprintln!("council: couldn't record the finish-trailer request for thread {}: {e:#}", t.number);
    }
    if t.profile == "read_only" {
        super::autopilot::web_session_event(&st.store, &t.id, web_watch::CHECKS_IN)?;
    }
    let _use = st.gate.try_enter(&account.id).ok_or_else(|| crate::account_gate::held(account))?;
    let (asked, named) = (AtomicBool::new(false), AtomicBool::new(false));
    let launched = Client {
        program,
        account,
        cwd,
        before_dispatch: &|| {
            clean(cwd, repo, base, &expected)?;
            st.store.check_worker_target(t, Some(repo))?;
            crate::orchestration::dispatch::require_ready(st,t)?;
            crate::orchestration::launch(&st.store,&st.settings(),account,Some(&t.project_id),Some(&t.id),t.model.as_deref(),None)?;
            st.store.begin_cloud_dispatch(&t.id)?;
            asked.store(true, SeqCst);
            Ok(())
        },
    }
    .launch(
        &task,
        |id| {
            named.store(true, SeqCst);
            let text = format!("Claude named the session https://claude.ai/code/{id}, not confirmed yet.");
            st.store.add_item(&t.id, "system", "Council", &text, None, None, None)?;
            Ok(())
        },
        |id| st.store.save_cloud_receipt(&t.id, id),
    )
    .await;
    match &launched {
        Ok(_) => {
            if let Err(e) = web_refusal::clear(&st.store, &account.id) {
                eprintln!("council: couldn't note that {} starts web sessions again: {e:#}", account.name);
            }
        }
        Err(e) if !named.load(SeqCst) => {
            if asked.load(SeqCst) {
                *verdict = judge(e);
            }
            if let Some(status) = web_refusal::status(&format!("{e:#}")) {
                return Err(web_refusal::Refused::new(status, &account.name).into());
            }
        }
        Err(_) => {}
    }
    launched
    // A pause is no trouble with the folder, and the caller has to recognize it.
    .map_err(|e| if super::pause::caused(&e) || crate::account_gate::caused(&e) { e } else { anyhow::anyhow!("{e:#} For manual folder setup, open Claude Code as account {} in {} while idle. Council pre-accepts folder trust but never answers a prompt.", account.name, cwd.display()) })
}

/// If `e` says that Claude refused this account, keep every new web session off it for a while (see
/// `web_refusal`) and tell the coordinator and the user, once.
pub(super) async fn note_refusal(st: &Arc<AppState>, sink: &Sink, t: &Thread, account: &Account, e: &anyhow::Error) -> bool {
    let Some(refused) = e.downcast_ref::<web_refusal::Refused>() else { return false };
    match web_refusal::record(&st.store, &account.id, refused.status) {
        Ok(true) => {
            let text = format!(
                "Claude refuses to open web sessions on {} (error {}). Council uses other accounts for web work and tries this one again after a while, or after a new sign-in to it in Settings. \
                 Check that it is signed in, that its plan is active, and that it can start a session on claude.ai/code.",
                account.name, refused.status
            );
            super::coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
            super::coordinator::notify_desktop(st, "Claude refuses an account", &text);
        }
        Ok(false) => {}
        Err(e) => eprintln!("council: couldn't note that Claude refuses {}: {e:#}", account.name),
    }
    true
}

/// Nothing is sent to this session while the guard lives.
pub(crate) async fn hold_sends(st: &AppState, thread: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let slot = st.web_sends.lock().unwrap_or_else(|p| p.into_inner()).entry(thread.to_owned()).or_default().clone();
    slot.lock_owned().await
}

/// A coordinator's tool call ends after 15 minutes. A message that still waited then could be sent twice.
const SIGN_IN_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 3 } else { 600 });

/// Waits while the user signs in to this account. This is before `hold_sends`, so that the thread can be
/// marked done or handed on meanwhile, and `send` sees that afterwards.
async fn signed_in(st: &AppState, sink: &Sink, t: &Thread, account: &Account) -> Result<crate::account_gate::Use> {
    let end = tokio::time::Instant::now() + SIGN_IN_WAIT;
    let late = || crate::account_gate::held(account).context(format!("The message wasn't sent: the user is still signing in to {} in Settings. Send it again when that has ended", account.name));
    // Those that wait go on in the order they came.
    let _line = tokio::time::timeout_at(end, hold_sends(st, &format!("{}:sign-in", t.id))).await.map_err(|_| late())?;
    if let Some(u) = st.gate.try_enter(&account.id) {
        return Ok(u);
    }
    note(st, sink, &t.id, &format!("The message waits for the sign-in to {} to end.", account.name));
    tokio::time::timeout_at(end, st.gate.enter(&account.id)).await.map_err(|_| late())
}

pub async fn send(st: &AppState, sink: &Sink, t: &Thread, message: &str) -> Result<()> {
    super::cloud::check_profile(&t.profile)?;
    anyhow::ensure!(t.profile != "read_only" || super::autopilot::is_cloud_reviewer(t), "Read-only Claude cloud work is unsupported: Council can't tell when its turn ends. Only reviews can run there.");
    pinned(&st.store.project(&t.project_id)?, t)?;
    github::enabled(st)?;
    let account = st
        .store
        .account(t.account_id.as_deref().context("Missing Claude account")?)?;
    let program = crate::setup::find_cli(BackendKind::Claude, &st.settings(), &st.paths.home)?;
    let dir = tempfile::tempdir_in(&st.paths.runtime)?;
    let _use = signed_in(st, sink, t, &account).await?;
    // One message at a time, so that the session gets them in the order of their numbers.
    let _slot = hold_sends(st, &t.id).await;
    // Finished while this waited: its files are free and nobody would review an answer. Resuming a
    // thread that was already done is the user's own choice.
    anyhow::ensure!(t.status == "done" || st.store.thread(&t.id)?.status != "done",
        "This thread was marked done before the message could be sent; resume it first");
    let turn = web_turns::begin(&st.store, &t.id)?;
    web_turns::keep(&st.store, &t.id, turn, message)?;
    let sent = Client {
        program: &program,
        account: &account,
        cwd: dir.path(),
        before_dispatch: &|| {
            crate::orchestration::dispatch::require_ready(st,t)?;
            crate::orchestration::launch(&st.store,&st.settings(),&account,Some(&t.project_id),Some(&t.id),t.model.as_deref(),None)?;
            st.store.require_cloud_session(t)
        },
    }
    .send(session(t)?, &format!("{message}\n\n{}", follow_up_rule(t, turn)))
    .await;
    // A retried message keeps its first receipt's time, so note when it really reached the session.
    if sent.as_ref().map_or_else(|e| e.is::<crate::outgoing::UnconfirmedCloudSend>(), |_| true) {
        // Never fail an accepted message over this: it would be sent twice.
        if let Err(e) = super::autopilot::web_session_messaged(&st.store, &t.id) {
            eprintln!("council: couldn't note the message to thread {}: {e:#}", t.number);
        }
    } else {
        web_turns::fail(&st.store, &t.id, turn)?;
    }
    sent?;
    note(
        st,
        sink,
        &t.id,
        "Claude took the message for the session. The session's next check-in or push shows that it read it.",
    );
    Ok(())
}

pub async fn delivery(st: &AppState, p: &Project, t: &Thread) -> Result<Option<String>> {
    let base = pinned(p, t)?;
    let (repo, _, branch) = target(p, t)?;
    cloud::check_branch(st, p, t)?;
    let head = github::branch_head(st, repo, branch).await?;
    super::autopilot::web_session_read(&st.store, &t.id, head.as_deref().filter(|h| sha(h) && *h != base))?;
    let Some(head) = head else {
        return Ok(None);
    };
    ensure!(
        sha(&head) && head != base,
        "Invalid or unchanged Claude branch head"
    );
    let path = format!("repos/{repo}/compare/{base}...{head}");
    let status = github::gh(st, &["api", &path, "-q", ".status"].map(String::from)).await?;
    ensure!(
        status.trim() == "ahead",
        "Claude branch isn't ahead of its verified base"
    );
    // Only narrows what the worker reserves once it goes silent, so nothing waits for it.
    if let Err(e) = read_changed_files(st, t, &path, &head).await {
        eprintln!("council: couldn't list the files thread {} changed: {e:#}", t.number);
    }
    Ok(Some(head))
}

/// Remember which files the branch changed at `head`. A renamed file counts under both names.
/// GitHub lists at most 300 files, which is as much as a silent worker needs to hold.
async fn read_changed_files(st: &AppState, t: &Thread, compare: &str, head: &str) -> Result<()> {
    if super::autopilot::files_at(&st.store, &t.id, head)?.is_some() {
        return Ok(());
    }
    let list = github::gh(st, &["api", compare, "-q", ".files[] | .filename, (.previous_filename // empty)"].map(String::from)).await?;
    let files: std::collections::BTreeSet<String> = list.lines().filter_map(crate::orchestration::planner::reservable).collect();
    super::autopilot::record_files(&st.store, &t.id, head, &files)
}

pub async fn refresh(st: &AppState, sink: &Sink, t: &Thread) -> Result<()> {
    let mut t = t.clone();
    github::reservation::verify(st, &mut t).await?;
    let t = &t;
    let head = cloud::remote_head(st, &st.store.project(&t.project_id)?, t).await?;
    let text = match head {
        Some(head) => format!("Verified {} at {head} on GitHub. {}", t.branch.as_deref().unwrap_or_default(), super::autopilot::claude_push_note(st)),
        None => "No pushed branch yet. Council keeps reading the branch and the session's check-ins.".into()
    };
    if t.status == "stopped" && st.store.restore_cloud_pending(t)? {
        super::emit(
            sink,
            &t.id,
            "status",
            serde_json::json!({"status":"cloud_pending", "generation":t.generation, "project_id":t.project_id}),
        );
    }
    note(st, sink, &t.id, &text);
    Ok(())
}

#[cfg(test)]
mod launcher_tests {
    use super::*;

    #[tokio::test]
    async fn stable_path_is_exclusive_and_never_adopts_stale_content() {
        let root = tempfile::tempdir().unwrap();
        let account = Account {
            id: "a".into(),
            kind: BackendKind::Claude,
            name: "Alice".into(),
            folder: None,
        };
        let acquire = || LaunchSlot::acquire(root.path(), &account, "org/demo");
        let first = acquire().await.unwrap();
        let path = first.path.clone();
        let clone = first.fresh().unwrap();
        assert_eq!(clone.path(), path);
        fs::write(path.join("first"), "first").unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), acquire())
            .await
            .is_err());
        let other = Account {
            id: "b".into(),
            ..account.clone()
        };
        for (a, r) in [(&other, "org/demo"), (&account, "org/different")] {
            let independent = LaunchSlot::acquire(root.path(), a, r).await.unwrap();
            assert_ne!(independent.path, path);
        }
        drop(clone);
        drop(first);
        assert!(path.is_dir());
        let second = acquire().await.unwrap();
        assert_eq!(second.path, path);
        assert!(fs::read_dir(&path).unwrap().next().is_none());
        fs::write(path.join("owner-file"), "keep").unwrap();
        // Files left behind (a launch cut off by a crash, or the owner's own) are neither adopted
        // nor deleted, and don't refuse this launch or any later one.
        let clone = second.fresh().unwrap();
        assert!(fs::read_dir(&path).unwrap().next().is_none());
        let aside = fs::read_dir(path.parent().unwrap()).unwrap().flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("leftover-")).unwrap().path();
        assert_eq!(fs::read_to_string(aside.join("owner-file")).unwrap(), "keep");
        // A symlink is never followed or moved.
        drop(clone);
        std::os::unix::fs::symlink(&aside, &path).unwrap();
        assert!(second.fresh().is_err());
        assert!(aside.join("owner-file").exists());
    }

    #[test]
    fn a_web_verdict_survives_the_sessions_own_attribution() {
        use crate::projects::cloud::{parse_verdict, Outcome};
        let sha = "a".repeat(40);
        let message = |end: &str| format!("Review of the parser\n\nChecked the diff.\n\nCouncil-Done: t\nCOUNCIL_VERDICT: FAIL {sha}\n{end}");
        for end in [
            "",
            "\nCo-Authored-By: Claude <noreply@anthropic.com>\nClaude-Session: https://claude.ai/code/session_x\n",
            "\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n\nhttps://claude.ai/code/session_x\n",
        ] {
            let text = report_text(&message(end));
            assert_eq!(parse_verdict(&text), Some((Outcome::Fail, sha.clone())), "{end}");
            assert!(text.contains("Checked the diff."));
        }
        // Only the session's own signature goes: a verdict above anything else still doesn't count.
        assert_eq!(parse_verdict(&report_text(&message("\nOn second thought, look again.\nCo-Authored-By: Claude <x@y>"))), None);
    }
}
