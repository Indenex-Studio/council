//! Signing in to an account from Settings. Council starts the CLI's own `claude auth login` or
//! `codex login`, which opens the browser and stores the sign-in, and then asks the CLI's own status
//! command what the profile holds. Council never sees, asks for or stores a password, code or token,
//! and never opens a credential file. Why it works this way: docs/account-provider-compatibility.md.
//!
//! One sign-in at a time, on this computer only: the commands aren't available to paired devices.
//! What the CLI prints holds a sign-in address, so it is read and dropped, never logged or returned.

use crate::account_gate::Closed;
use crate::backends::{Account, BackendKind};
use crate::setup;
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const TIME_LIMIT: Duration = Duration::from_secs(600);
/// How long a stopped CLI gets to end by itself, and then to disappear once killed.
const GRACE: Duration = Duration::from_secs(5);
/// Work on the account waits this long for a sign-in that the user finishes in a terminal.
const TERMINAL_LIMIT: Duration = Duration::from_secs(30 * 60);
/// Marks everything a sign-in starts, so that a CLI behind a script can be found.
const MARK: &str = "COUNCIL_SIGN_IN";
const POLL: Duration = Duration::from_millis(100);
/// Older versions can lose a sign-in or report one that wasn't saved.
const OLDEST_CLAUDE: [u32; 3] = [2, 1, 337];

/// Each of these can make the CLI use something other than the profile's own subscription, so sign-in
/// and status run without them.
const CLAUDE_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "ANTHROPIC_PROFILE", "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_ORGANIZATION_ID", "ANTHROPIC_SERVICE_ACCOUNT_ID", "ANTHROPIC_IDENTITY_TOKEN", "ANTHROPIC_IDENTITY_TOKEN_FILE",
    "ANTHROPIC_WORKSPACE_ID", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_OAUTH_REFRESH_TOKEN", "CLAUDE_CODE_OAUTH_SCOPES",
    "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY", "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS", "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD", "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_SIMPLE", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "CLAUDECODE",
];
const CODEX_VARS: &[&str] = &[
    "OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN", "OPENAI_FEDERATION_RULE_ID", "OPENAI_IDENTITY_TOKEN_FILE",
    "OPENAI_IDENTITY_TOKEN_SOURCE", "OPENAI_SPIFFE_ID", "OPENAI_SPIFFE_AUDIENCE", "SPIFFE_ENDPOINT_SOCKET",
    "OPENAI_WORKLOAD_IDENTITY_CONTEXT", "CODEX_REFRESH_TOKEN_URL_OVERRIDE", "CODEX_REVOKE_TOKEN_URL_OVERRIDE",
    "CODEX_APP_SERVER_LOGIN_ISSUER", "CODEX_APP_SERVER_LOGIN_CLIENT_ID",
];

fn credential_vars(kind: BackendKind) -> &'static [&'static str] {
    match kind {
        BackendKind::Claude => CLAUDE_VARS,
        BackendKind::Codex => CODEX_VARS,
    }
}

/// What the CLI says a profile holds. It never says whether the provider still accepts it.
#[derive(Debug, Clone, PartialEq)]
enum Held {
    Subscription { email: Option<String>, ends: Option<String> },
    OtherMethod,
    SignedOut,
    Unknown,
}

/// Why a sign-in didn't start. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartFailure {
    CliMissing,
    CliOutdated,
    /// Another program holds the port the browser returns to.
    PortBusy,
    WorkersRunning,
    /// The profile shares its folder or sign-in file with another account.
    SharedProfile,
    /// The CLI uses another profile or another kind of sign-in here, or doesn't say.
    ProfileUnclear,
    /// The previous sign-in couldn't be stopped.
    Busy,
    CouldNotStart,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Started {
    Waiting,
    /// No browser can be opened from here: the user runs this command.
    Terminal { command: String },
    Failed { reason: StartFailure },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ProfileCheck {
    /// A new subscription sign-in is stored. The only result that may be saved.
    Fresh {
        email: Option<String>,
        previous_email: Option<String>,
        /// Names of variables Council was started with that may outrank this sign-in in its workers.
        environment: Vec<String>,
        /// Another account in Council that has the same email, by name.
        same_as: Option<String>,
        /// Where a new account's sign-in is, also if the user doesn't add it.
        folder: Option<String>,
    },
    Unchanged,
    /// The CLI reported a failure, yet a subscription is stored.
    NotFinished,
    /// Signed in with an API key or another method that isn't the user's subscription.
    NotSubscription,
    NotSignedIn,
    CouldNotCheck,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Ended {
    Checked { check: ProfileCheck },
    TimedOut,
    Stopped,
    /// The CLI may still be running.
    StopUnconfirmed,
}

/// After a cancel or a timeout. The browser may have finished just before.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Cancelled {
    /// The CLI is confirmed gone. False: it may still be running, and the rest is unknown.
    pub gone: bool,
    /// What the profile holds now, when that is worth saying.
    pub left: Option<Left>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Left {
    /// Another account than before.
    Changed { email: String, previous_email: String },
    /// Still a sign-in with the same email.
    Kept,
    /// It was signed in before and isn't any more.
    SignedOut,
    /// A new account that was signed in after all. It isn't in Council.
    Stored { folder: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Saved {
    Saved { account_id: String },
    Failed { reason: SaveFailure },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveFailure {
    AlreadyAdded,
    NameTaken,
    CouldNotSave,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Exit {
    /// By itself, and whether it reported success.
    Done(bool),
    TimedOut,
    Stopped,
    Stuck,
}

struct Attempt {
    id: String,
    account: Account,
    /// An account Council already has, or a new one in a folder made for it.
    existing: bool,
    cli: PathBuf,
    before: Held,
    previous_email: Option<String>,
    was_signed_in: bool,
    cancel: CancellationToken,
    /// Set once the CLI has ended. None: no CLI was started, the user runs it in a terminal.
    exit: Option<watch::Receiver<Option<Exit>>>,
    fresh: bool,
    /// Keeps other work off an existing account.
    /// `launch` opens it again when a CLI that couldn't be stopped has gone after all.
    closed: Arc<Mutex<Option<Closed>>>,
}

impl Attempt {
    fn open_account(&self) {
        lock(&self.closed).take();
    }
}

/// The CLI that is running.
struct Running {
    pid: i32,
    mark: String,
    args: &'static [&'static str],
}

/// The one sign-in under way.
#[derive(Default)]
pub struct Desk {
    current: tokio::sync::Mutex<Option<Attempt>>,
    /// Set while the program Council started hasn't been reaped, so its number can't belong to another.
    pid: Arc<Mutex<Option<Running>>>,
    /// The folder of a new account that wasn't finished, for the next try.
    spare: Mutex<HashMap<&'static str, PathBuf>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Council is closing: don't leave a sign-in waiting. Safe to call when there is none.
pub fn shutdown(st: &AppState) {
    signal(&st.signin.pid, libc::SIGTERM);
}

/// Signals the program Council started and any CLI behind it, but not the browser they opened.
fn signal(running: &Mutex<Option<Running>>, sig: i32) {
    if let Some(r) = &*lock(running) {
        for pid in std::iter::once(r.pid).chain(behind(r)) {
            // SAFETY: a plain signal. The first is our unreaped child; the others carried this sign-in's
            // mark a moment ago.
            unsafe { libc::kill(pid, sig) };
        }
    }
}

/// The program Council starts can be a script that starts the CLI. These are the other processes with
/// this sign-in's mark whose command ends in the sign-in arguments, which no browser's does.
fn behind(r: &Running) -> Vec<i32> {
    let mark = format!("{MARK}={}", r.mark);
    let has = |pid: i32| {
        let read = |f: &str| std::fs::read(format!("/proc/{pid}/{f}")).unwrap_or_default();
        let environ = read("environ");
        if !environ.split(|b| *b == 0).any(|v| v == mark.as_bytes()) {
            return false;
        }
        let cmdline = read("cmdline");
        let words: Vec<&[u8]> = cmdline.strip_suffix(&[0]).unwrap_or(&cmdline).split(|b| *b == 0).collect();
        words.len() > r.args.len() && words[words.len() - r.args.len()..].iter().zip(r.args).all(|(w, a)| *w == a.as_bytes())
    };
    let Ok(all) = std::fs::read_dir("/proc") else { return vec![] };
    all.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).filter(|pid| *pid != r.pid && has(*pid)).collect()
}

pub async fn start(st: &AppState, id: &str, kind: BackendKind, account_id: Option<&str>) -> Result<Started> {
    let mut desk = st.signin.current.lock().await;
    // A window that was reloaded, or a view that was left, can leave one behind.
    if let Some(old) = desk.as_ref() {
        if !stop(old).await {
            // Its account stays closed: the CLI may still change it.
            return Ok(Started::Failed { reason: StartFailure::Busy });
        }
        *desk = None;
    }
    let prepared = match prepare(st, id, kind, account_id).await? {
        Ok(a) => a,
        Err(reason) => return Ok(Started::Failed { reason }),
    };
    if !browser_can_open() {
        let command = terminal_command(&prepared, false);
        in_terminal(&prepared);
        *desk = Some(prepared);
        return Ok(Started::Terminal { command });
    }
    if kind == BackendKind::Codex && !port_free(1455) {
        return Ok(Started::Failed { reason: StartFailure::PortBusy });
    }
    let mut attempt = prepared;
    // From here on a failure drops the attempt, which opens the account again.
    match launch(&attempt, st.signin.pid.clone(), TIME_LIMIT) {
        Ok(rx) => attempt.exit = Some(rx),
        Err(_) => return Ok(Started::Failed { reason: StartFailure::CouldNotStart }),
    }
    *desk = Some(attempt);
    Ok(Started::Waiting)
}

/// Checks everything that could make the sign-in land in, or replace, another account's profile.
async fn prepare(st: &AppState, id: &str, kind: BackendKind, account_id: Option<&str>) -> Result<Result<Attempt, StartFailure>> {
    let Ok(cli) = setup::find_cli(kind, &st.settings(), &st.paths.home) else {
        return Ok(Err(StartFailure::CliMissing));
    };
    if kind == BackendKind::Claude {
        match run(&cli, &["--version"], kind, None).await.ok().and_then(|(_, out, _)| version(&out)) {
            Some(v) if v >= OLDEST_CLAUDE => {}
            Some(_) => return Ok(Err(StartFailure::CliOutdated)),
            None => return Ok(Err(StartFailure::CouldNotStart)),
        }
    }
    let home = &st.paths.home;
    let (account, before, closed) = match account_id {
        Some(account_id) => {
            let account = st.store.account(account_id)?;
            if account.kind != kind {
                bail!("That account belongs to the other provider");
            }
            // Closed before looking for workers (see account_gate).
            let Some(closed) = st.gate.close(account_id) else { return Ok(Err(StartFailure::WorkersRunning)) };
            if in_use(st, account_id).await {
                return Ok(Err(StartFailure::WorkersRunning));
            }
            if shares_profile(&account, &st.store.accounts()?, home) {
                return Ok(Err(StartFailure::SharedProfile));
            }
            if account.folder.as_ref().is_some_and(|f| !f.is_dir()) {
                return Ok(Err(StartFailure::ProfileUnclear));
            }
            let before = status(&cli, &account, home).await;
            if !matches!(before, Held::Subscription { .. } | Held::SignedOut) {
                return Ok(Err(StartFailure::ProfileUnclear));
            }
            (account, before, Some(closed))
        }
        None => match fresh_profile(st, &cli, kind).await? {
            Some(account) => (account, Held::SignedOut, None),
            None => return Ok(Err(StartFailure::ProfileUnclear)),
        },
    };
    let previous_email = match &before {
        Held::Subscription { email, .. } => email.clone(),
        _ => None,
    };
    let was_signed_in = matches!(before, Held::Subscription { .. });
    Ok(Ok(Attempt {
        id: id.to_string(), account, existing: account_id.is_some(), cli, before, previous_email, was_signed_in,
        cancel: CancellationToken::new(), exit: None, fresh: false, closed: Arc::new(Mutex::new(closed)),
    }))
}

/// A folder nobody has signed in to: the one an unfinished try left, or a new private one.
async fn fresh_profile(st: &AppState, cli: &Path, kind: BackendKind) -> Result<Option<Account>> {
    let account = |folder: PathBuf| Account { id: String::new(), kind, name: String::new(), folder: Some(folder) };
    let spare = lock(&st.signin.spare).remove(kind.as_str());
    let taken = st.store.accounts()?;
    if let Some(folder) = spare.filter(|f| f.is_dir() && !taken.iter().any(|a| a.folder.as_ref() == Some(f))) {
        let a = account(folder);
        if !shares_profile(&a, &taken, &st.paths.home) && status(cli, &a, &st.paths.home).await == Held::SignedOut {
            return Ok(Some(a));
        }
    }
    let folder = new_folder(&st.paths.home, kind)?;
    lock(&st.signin.spare).insert(kind.as_str(), folder.clone());
    let a = account(folder);
    // A keyring can still hold a sign-in for a folder that was deleted.
    Ok((status(cli, &a, &st.paths.home).await == Held::SignedOut).then_some(a))
}

fn new_folder(home: &Path, kind: BackendKind) -> Result<PathBuf> {
    // The real path, because a keyring entry belongs to it.
    let home = home.canonicalize()?;
    for n in 1..1000 {
        let folder = home.join(format!(".{}-council-{n}", kind.as_str()));
        match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("Couldn't create {}", folder.display())),
        }
    }
    bail!("Couldn't find a free folder name for the new account")
}

/// Whether a local or remote worker or coordinator of this account is running.
async fn in_use(st: &AppState, account_id: &str) -> bool {
    let ids: Vec<String> = st.workers.lock().await.keys().cloned().collect();
    ids.iter().any(|id| st.store.thread(id).map_or(true, |t| t.account_id.as_deref() == Some(account_id)))
}

fn default_folder(kind: BackendKind, home: &Path) -> PathBuf {
    home.join(format!(".{}", kind.as_str()))
}

fn folder_of(a: &Account, home: &Path) -> PathBuf {
    a.folder.clone().unwrap_or_else(|| default_folder(a.kind, home))
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => (x.dev(), x.ino()) == (y.dev(), y.ino()),
        // One that doesn't exist yet has only its path.
        (Err(_), Err(_)) => a == b,
        _ => false,
    }
}

/// Whether signing in here would also change another account: the same folder under another name, one
/// inside the other, or a linked sign-in file. Looks at names and file numbers, never at contents.
fn shares_profile(a: &Account, all: &[Account], home: &Path) -> bool {
    let mine = folder_of(a, home);
    let default = default_folder(a.kind, home);
    let mut others: Vec<PathBuf> = all.iter().filter(|o| o.kind == a.kind && o.id != a.id).map(|o| folder_of(o, home)).collect();
    if a.folder.is_some() {
        others.push(default);
    }
    let within = |inner: &Path, outer: &Path| {
        let real = inner.canonicalize().unwrap_or_else(|_| inner.to_path_buf());
        real.ancestors().any(|p| same_place(p, outer))
    };
    if others.iter().any(|o| within(&mine, o) || within(o, &mine)) {
        return true;
    }
    let files: &[&str] = match a.kind {
        BackendKind::Claude => &[".credentials.json", ".claude.json"],
        BackendKind::Codex => &["auth.json"],
    };
    files.iter().any(|f| match std::fs::symlink_metadata(mine.join(f)) {
        Ok(m) => !m.is_file() || m.nlink() > 1 || others.iter().any(|o| same_place(&mine.join(f), &o.join(f))),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    })
}

fn port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// In a Distrobox, `xdg-open` can be a link to `distrobox-host-exec`, which installs a helper with sudo
/// when it is missing. Council never sets that off.
fn browser_can_open() -> bool {
    let Some(open) = crate::paths::which("xdg-open") else { return true };
    let to_host = open.canonicalize().is_ok_and(|p| p.file_name().is_some_and(|n| n == "distrobox-host-exec"));
    !to_host || crate::paths::which("host-spawn").is_some()
}

/// The CLI with this account's profile and nothing else that could decide which account it uses.
fn command(cli: &Path, args: &[&str], kind: BackendKind, account: Option<&Account>) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(cli);
    // A neutral folder: in a project, or in the home folder, Codex would read the config there.
    c.args(args).current_dir("/").stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for v in credential_vars(kind) {
        c.env_remove(v);
    }
    if kind == BackendKind::Claude {
        c.env_remove("ANTHROPIC_CONFIG_DIR");
    }
    match account.and_then(|a| a.folder.as_ref()) {
        Some(f) => {
            c.env(kind.account_env(), f).env_remove("CODEX_SQLITE_HOME");
        }
        None => {
            c.env_remove(kind.account_env());
        }
    }
    c
}

async fn run(cli: &Path, args: &[&str], kind: BackendKind, account: Option<&Account>) -> Result<(Option<i32>, String, String)> {
    let out = tokio::time::timeout(Duration::from_secs(20), command(cli, args, kind, account).stdin(Stdio::null()).output()).await??;
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Ok((out.status.code(), text(&out.stdout), text(&out.stderr)))
}

fn version(out: &str) -> Option<[u32; 3]> {
    let mut parts = out.split_whitespace().next()?.split('.').map(|p| p.parse::<u32>().ok());
    Some([parts.next()??, parts.next()??, parts.next()??])
}

async fn status(cli: &Path, a: &Account, home: &Path) -> Held {
    let args: &[&str] = match a.kind {
        BackendKind::Claude => &["auth", "status", "--json"],
        BackendKind::Codex => &["login", "status"],
    };
    match run(cli, args, a.kind, Some(a)).await {
        Ok((code, out, err)) => match a.kind {
            BackendKind::Claude => claude_held(code, &out, &folder_of(a, home)),
            BackendKind::Codex => codex_held(code, &out, &err),
        },
        Err(_) => Held::Unknown,
    }
}

/// Whether work may move to this account without asking: not when it is signed out, or signed in with an
/// API key or the like, which costs money per use. An unclear answer counts as usable.
pub(crate) async fn may_take_work(st: &AppState, a: &Account) -> bool {
    let Ok(cli) = crate::setup::find_cli(a.kind, &st.settings(), &st.paths.home) else { return false };
    !matches!(status(&cli, a, &st.paths.home).await, Held::SignedOut | Held::OtherMethod)
}

/// Anything contradictory, or about another folder, is Unknown and never "signed out".
fn claude_held(code: Option<i32>, out: &str, folder: &Path) -> Held {
    let Some(v) = out.find('{').and_then(|i| serde_json::from_str::<serde_json::Value>(&out[i..]).ok()) else { return Held::Unknown };
    let Some(used) = v["configDirectory"].as_str().map(Path::new) else { return Held::Unknown };
    if !used.is_absolute() || !same_place(used, folder) {
        return Held::Unknown;
    }
    let text = |k: &str| v[k].as_str().map(String::from);
    match (v["loggedIn"].as_bool(), v["authMethod"].as_str(), code) {
        (Some(true), Some("claude.ai"), Some(0)) => Held::Subscription { email: text("email"), ends: text("loginExpiresAt") },
        (Some(true), Some("api_key" | "api_key_helper" | "oauth_token" | "third_party"), Some(0)) => Held::OtherMethod,
        (Some(false), Some("none"), Some(0 | 1)) => Held::SignedOut,
        _ => Held::Unknown,
    }
}

fn codex_held(code: Option<i32>, out: &str, err: &str) -> Held {
    let lines: Vec<&str> = out
        .lines()
        .chain(err.lines())
        .map(str::trim)
        .filter(|l| l.starts_with("Logged in") || l.starts_with("Not logged in") || l.starts_with("API key configured"))
        .collect();
    let [line] = lines[..] else { return Held::Unknown };
    match (code, line) {
        (Some(0), "Logged in using ChatGPT") => Held::Subscription { email: None, ends: None },
        (Some(1), "Not logged in") => Held::SignedOut,
        (Some(0), l) if l.starts_with("API key configured") => Held::OtherMethod,
        (
            Some(0),
            "Logged in using access token"
            | "Logged in using personal access token"
            | "Logged in using workload identity"
            | "Logged in using Amazon Bedrock API key"
            | "Logged in using Amazon Bedrock AWS access keys",
        ) => Held::OtherMethod,
        _ => Held::Unknown,
    }
}

fn login_args(kind: BackendKind) -> &'static [&'static str] {
    match kind {
        BackendKind::Claude => &["auth", "login"],
        BackendKind::Codex => &["login"],
    }
}

/// Starts the sign-in and watches it until it is gone.
fn launch(a: &Attempt, pid: Arc<Mutex<Option<Running>>>, limit: Duration) -> Result<watch::Receiver<Option<Exit>>> {
    let kind = a.account.kind;
    // Its input stays open and unused: the CLI may wait there for a code, which belongs in a terminal.
    let mark = uuid::Uuid::new_v4().simple().to_string();
    let mut child = command(&a.cli, login_args(kind), kind, Some(&a.account)).env(MARK, &mark).stdin(Stdio::piped()).process_group(0).spawn()?;
    let number = child.id().and_then(|n| i32::try_from(n).ok()).context("The sign-in ended at once")?;
    *lock(&pid) = Some(Running { pid: number, mark, args: login_args(kind) });
    for mut out in [child.stdout.take().map(|o| Box::new(o) as Box<dyn tokio::io::AsyncRead + Send + Unpin>), child.stderr.take().map(|e| Box::new(e) as _)].into_iter().flatten() {
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while matches!(out.read(&mut buf).await, Ok(n) if n > 0) {}
        });
    }
    let (tx, rx) = watch::channel(None);
    let (cancel, closed) = (a.cancel.clone(), a.closed.clone());
    tokio::spawn(async move {
        let _input = child.stdin.take();
        let because = tokio::select! {
            _ = gone(number) => None,
            _ = cancel.cancelled() => Some(Exit::Stopped),
            _ = tokio::time::sleep(limit) => Some(Exit::TimedOut),
        };
        // A script can end before the CLI it started, so that is ended here in any case.
        if !all_gone(&pid, number).await {
            signal(&pid, libc::SIGTERM);
            if tokio::time::timeout(GRACE, until_gone(&pid, number)).await.is_err() {
                signal(&pid, libc::SIGKILL);
                if tokio::time::timeout(GRACE, until_gone(&pid, number)).await.is_err() {
                    let _ = tx.send(Some(Exit::Stuck));
                    until_gone(&pid, number).await;
                    // Nobody may ask again.
                    lock(&closed).take();
                }
            }
        }
        *lock(&pid) = None;
        let ok = child.wait().await.is_ok_and(|s| s.success());
        let _ = tx.send(Some(because.unwrap_or(Exit::Done(ok))));
    });
    Ok(rx)
}

/// Whether the child has ended, without reaping it.
fn ended(pid: i32) -> bool {
    // SAFETY: a plain query about our own child; siginfo is ours and zeroed.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let r = libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT);
        r != 0 || info.si_pid() != 0
    }
}

async fn gone(pid: i32) {
    while !ended(pid) {
        tokio::time::sleep(POLL).await;
    }
}

/// The child and every CLI behind it.
async fn all_gone(running: &Arc<Mutex<Option<Running>>>, pid: i32) -> bool {
    if !ended(pid) {
        return false;
    }
    let running = running.clone();
    tokio::task::spawn_blocking(move || lock(&running).as_ref().is_none_or(|r| behind(r).is_empty())).await.unwrap_or(false)
}

async fn until_gone(running: &Arc<Mutex<Option<Running>>>, pid: i32) {
    while !all_gone(running, pid).await {
        tokio::time::sleep(POLL).await;
    }
}

/// Stops the attempt's CLI. False when it may still be running.
async fn stop(a: &Attempt) -> bool {
    a.cancel.cancel();
    let Some(mut rx) = a.exit.clone() else { return true };
    let known = rx.wait_for(|e| e.is_some()).await.map(|e| *e);
    // Asked again after a while: it may have gone since.
    !matches!(known, Ok(Some(Exit::Stuck)))
}

fn current<'a>(desk: &'a mut Option<Attempt>, id: &str) -> Result<&'a mut Attempt> {
    desk.as_mut().filter(|a| a.id == id).context("That sign-in is over. Start again.")
}

/// Waits for the CLI to end and checks the profile. The user can cancel meanwhile.
pub async fn wait(st: &AppState, id: &str) -> Result<Ended> {
    let mut rx = current(&mut *st.signin.current.lock().await, id)?.exit.clone().context("No sign-in is running")?;
    let exit = rx.wait_for(|e| e.is_some()).await.map(|e| *e).ok().flatten().unwrap_or(Exit::Stopped);
    let ok = match exit {
        Exit::Done(ok) => ok,
        Exit::TimedOut => {
            // `cancel` still says what is left.
            if let Ok(a) = current(&mut *st.signin.current.lock().await, id) {
                if a.exit.is_some() {
                    a.open_account();
                }
            }
            return Ok(Ended::TimedOut);
        }
        Exit::Stopped => return Ok(Ended::Stopped),
        Exit::Stuck => return Ok(Ended::StopUnconfirmed),
    };
    let mut desk = st.signin.current.lock().await;
    let a = current(&mut desk, id)?;
    if a.exit.is_none() {
        // The user has just moved it to a terminal, where it stays open.
        return Ok(Ended::Stopped);
    }
    let check = match held_now(st, a).await {
        Ok(Held::Subscription { .. }) if !ok => ProfileCheck::NotFinished,
        Ok(held) => conclude(st, a, held).await,
        Err(_) => ProfileCheck::CouldNotCheck,
    };
    a.fresh = matches!(check, ProfileCheck::Fresh { .. });
    // The CLI is gone, so nothing changes the account any more.
    a.open_account();
    Ok(Ended::Checked { check })
}

async fn held_now(st: &AppState, a: &Attempt) -> Result<Held> {
    if shares_profile(&a.account, &st.store.accounts()?, &st.paths.home) {
        return Ok(Held::Unknown);
    }
    Ok(status(&a.cli, &a.account, &st.paths.home).await)
}

/// The name of another Claude account that is the same subscription. Codex tells no email.
async fn same_as(st: &AppState, a: &Attempt, email: &str) -> Option<String> {
    let others = st.store.accounts().ok()?.into_iter().filter(|o| o.kind == a.account.kind && o.id != a.account.id);
    let checks: Vec<_> = others
        .map(|o| {
            let (cli, home) = (a.cli.clone(), st.paths.home.clone());
            tokio::spawn(async move { (status(&cli, &o, &home).await, o.name) })
        })
        .collect();
    let mut found = None;
    for c in checks {
        if let Ok((Held::Subscription { email: Some(e), .. }, name)) = c.await {
            if e.eq_ignore_ascii_case(email) {
                found.get_or_insert(name);
            }
        }
    }
    found
}

async fn conclude(st: &AppState, a: &Attempt, held: Held) -> ProfileCheck {
    match held {
        Held::Subscription { email, .. } => {
            let kind = a.account.kind;
            let environment = credential_vars(kind)
                .iter()
                .chain(["ANTHROPIC_CONFIG_DIR"].iter().filter(|_| kind == BackendKind::Claude))
                .filter(|v| **v != "CLAUDECODE" && std::env::var_os(v).is_some_and(|x| !x.is_empty()))
                .map(|v| v.to_string())
                .collect();
            let same_as = match &email {
                Some(e) => same_as(st, a, e).await,
                None => None,
            };
            ProfileCheck::Fresh { email, previous_email: a.previous_email.clone(), environment, same_as, folder: new_folder_of(a) }
        }
        Held::OtherMethod => ProfileCheck::NotSubscription,
        Held::SignedOut => ProfileCheck::NotSignedIn,
        Held::Unknown => ProfileCheck::CouldNotCheck,
    }
}

fn new_folder_of(a: &Attempt) -> Option<String> {
    a.account.folder.as_ref().filter(|_| !a.existing).map(|f| f.display().to_string())
}

/// Stops the sign-in and says what it left behind. Asking again is harmless.
pub async fn cancel(st: &AppState, id: &str) -> Result<Cancelled> {
    let mut desk = st.signin.current.lock().await;
    let Some(a) = desk.as_ref().filter(|a| a.id == id) else { return Ok(Cancelled { gone: true, left: None }) };
    if !stop(a).await {
        return Ok(Cancelled::default());
    }
    let left = match (held_now(st, a).await.unwrap_or(Held::Unknown), &a.previous_email) {
        (Held::Subscription { .. }, _) if !a.existing => new_folder_of(a).map(|folder| Left::Stored { folder }),
        (Held::Subscription { email: Some(email), .. }, Some(old)) if email != *old => Some(Left::Changed { email, previous_email: old.clone() }),
        (Held::Subscription { email: Some(_), .. }, Some(_)) => Some(Left::Kept),
        (Held::SignedOut, _) if a.was_signed_in => Some(Left::SignedOut),
        _ => None,
    };
    *desk = None;
    Ok(Cancelled { gone: true, left })
}

/// The user finishes this one, and may forget it.
fn in_terminal(a: &Attempt) {
    if let Some(c) = &*lock(&a.closed) {
        c.open_after(TERMINAL_LIMIT);
    }
}

/// Stops the CLI Council started and returns the command that does the same in a terminal, where the
/// user can open the address by hand or type a code. None: the CLI may still be running.
pub async fn terminal(st: &AppState, id: &str, unreachable: bool) -> Result<Option<String>> {
    let mut desk = st.signin.current.lock().await;
    let a = current(&mut desk, id)?;
    if a.existing && lock(&a.closed).is_none() {
        bail!("That sign-in has just ended by itself");
    }
    if !stop(a).await {
        return Ok(None);
    }
    if a.exit.take().is_some() {
        // `codex login` gives up the earlier sign-in as soon as it starts, so look again.
        a.before = held_now(st, a).await?;
    }
    a.fresh = false;
    in_terminal(a);
    Ok(Some(terminal_command(a, unreachable)))
}

/// The user says the terminal is done. Only a difference from before proves a new sign-in.
pub async fn check(st: &AppState, id: &str) -> Result<ProfileCheck> {
    let mut desk = st.signin.current.lock().await;
    let a = current(&mut desk, id)?;
    if a.exit.is_some() {
        bail!("The sign-in is still running");
    }
    let held = held_now(st, a).await?;
    let check = match (&a.before, &held) {
        (Held::Subscription { email: e0, ends: t0 }, Held::Subscription { email: e1, ends: t1 }) => {
            let differs = |x: &Option<String>, y: &Option<String>| x.is_some() && y.is_some() && x != y;
            if differs(e0, e1) || differs(t0, t1) { conclude(st, a, held).await } else { ProfileCheck::Unchanged }
        }
        (Held::Unknown | Held::OtherMethod, Held::Subscription { .. }) => ProfileCheck::CouldNotCheck,
        _ => conclude(st, a, held).await,
    };
    a.fresh = matches!(check, ProfileCheck::Fresh { .. });
    if a.fresh {
        a.open_account();
    }
    Ok(check)
}

fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@%".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn terminal_command(a: &Attempt, unreachable: bool) -> String {
    let kind = a.account.kind;
    let mut words: Vec<String> = vec![];
    if let Some(name) = std::env::var("CONTAINER_ID").ok().filter(|n| !n.is_empty() && !cfg!(test)) {
        words.extend(["distrobox", "enter", &name, "--"].map(quote));
    }
    words.push("env".into());
    // The user's shell can set these too, and `env -u` works in every shell.
    let shared = ["ANTHROPIC_CONFIG_DIR"].iter().filter(|_| kind == BackendKind::Claude);
    for v in credential_vars(kind).iter().chain(shared) {
        words.extend(["-u".to_string(), v.to_string()]);
    }
    if a.account.folder.is_some() {
        words.extend(["-u".to_string(), "CODEX_SQLITE_HOME".to_string()]);
    }
    match &a.account.folder {
        Some(f) => words.push(format!("{}={}", kind.account_env(), quote(&f.to_string_lossy()))),
        None => words.extend(["-u".into(), kind.account_env().into()]),
    }
    words.push(quote(&a.cli.to_string_lossy()));
    words.extend(login_args(kind).iter().map(|s| s.to_string()));
    if unreachable && kind == BackendKind::Codex {
        words.push("--device-auth".into());
    }
    words.join(" ")
}

/// Adds the new account, or finishes with the one that was signed in again.
pub async fn save(st: &AppState, id: &str, name: &str) -> Result<Saved> {
    let mut desk = st.signin.current.lock().await;
    let a = current(&mut desk, id)?;
    if !a.fresh {
        bail!("No new sign-in was confirmed");
    }
    let account_id = if a.existing {
        // What Claude refused before may be right now.
        crate::orchestration::web_refusal::clear(&st.store, &a.account.id)?;
        st.store.account(&a.account.id)?.id
    } else {
        let all = st.store.accounts()?;
        if all.iter().any(|o| o.name.eq_ignore_ascii_case(name.trim())) {
            return Ok(Saved::Failed { reason: SaveFailure::NameTaken });
        }
        if all.iter().any(|o| o.kind == a.account.kind && o.folder == a.account.folder) {
            return Ok(Saved::Failed { reason: SaveFailure::AlreadyAdded });
        }
        match st.store.add_account(a.account.kind, name, a.account.folder.as_deref()) {
            Ok(added) => added.id,
            Err(_) => return Ok(Saved::Failed { reason: SaveFailure::CouldNotSave }),
        }
    };
    if !a.existing {
        lock(&st.signin.spare).remove(a.account.kind.as_str());
    }
    *desk = None;
    Ok(Saved::Saved { account_id })
}

#[cfg(test)]
#[path = "signin_tests.rs"]
mod tests;
