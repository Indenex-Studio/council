//! Claude Code web sessions. A launch receipt is never a turn result.
use super::{account_env, Account, BackendKind};
use anyhow::{ensure, Context, Result};
use std::{fs::File, io::Read, os::fd::FromRawFd, path::Path, process::Stdio, time::Duration};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

const URL: &str = "https://claude.ai/code/";
pub fn valid_id(id: &str) -> bool {
    id.strip_prefix("session_")
        .or_else(|| id.strip_prefix("cse_"))
        .is_some_and(|s| {
            (8..=128).contains(&s.len())
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
}

/// Record recovery links as complete lines arrive, but promote no ID until
/// the terminal has been drained. Chunk boundaries carry no protocol meaning.
#[derive(Default)]
struct Receipts {
    partial: Vec<u8>,
    first: Option<String>,
    views: usize,
    created: bool,
    /// A line said that a session was made.
    banner: bool,
    unexpected: bool,
    resume: Option<String>,
    /// What Claude printed that Council didn't recognise, cleaned for display.
    shown: Vec<String>,
}

/// The launcher ended by itself without naming a session or saying that it made one. What it printed
/// instead is in `shown`, perhaps without spaces: the terminal moves the cursor in their place.
#[derive(Debug)]
pub struct NoSession {
    text: String,
    pub shown: String,
}

impl std::fmt::Display for NoSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for NoSession {}

/// The longest excerpt of unrecognised Claude output an error repeats.
const SHOWN_LIMIT: usize = 400;

// The CLI saves and restores the cursor around a scroll-region reset as it
// starts. Taken together the three leave the cursor where it was.
const RESET_SCROLL: &str = "\x1b7\x1b[r\x1b8";

/// Escape sequences that only switch terminal modes (DEC private modes,
/// keyboard protocols, the ASCII character set) and print nothing. Returns
/// what follows the sequence, or None for anything else.
fn skip_mode(escape: &str) -> Option<&str> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit() || b == b';');
    if let Some(rest) = escape.strip_prefix("(B") {
        return Some(rest);
    }
    let csi = escape.strip_prefix('[')?;
    for (lead, finals) in [("?", "hl"), (">", "m"), ("<", "u")] {
        if let Some(body) = csi.strip_prefix(lead) {
            let end = body.find(|c: char| !(c.is_ascii_digit() || c == ';'))?;
            let (params, rest) = body.split_at(end);
            let f = rest.chars().next()?;
            return (digits(params) && finals.contains(f)).then(|| &rest[1..]);
        }
    }
    None
}

// Accept SGR styling and mode switches that print nothing. Cursor motion,
// embedded carriage returns and malformed bytes could conceal a prompt or
// another ID.
fn plain_text(raw: &[u8]) -> Option<String> {
    let raw = std::str::from_utf8(raw).ok()?.replace(RESET_SCROLL, "");
    let mut rest = raw.as_str();
    let mut text = String::new();
    while let Some((plain, escape)) = rest.split_once('\x1b') {
        text.push_str(plain);
        if let Some(next) = skip_mode(escape) {
            rest = next;
            continue;
        }
        let (params, next) = escape.strip_prefix('[')?.split_once('m')?;
        if !params.bytes().all(|b| b.is_ascii_digit() || b == b';') {
            return None;
        }
        rest = next;
    }
    text.push_str(rest);
    // SI (shift in) selects the standard character set and prints nothing.
    let text = text.replace('\x0f', "");
    (!text.chars().any(|c| c.is_control() && c != '\t')).then_some(text)
}

fn terminal_line(raw: &[u8]) -> Option<String> {
    let raw = raw.strip_suffix(b"\n")?;
    plain_text(raw.strip_suffix(b"\r").unwrap_or(raw))
}

/// Readable text for an error, whatever the terminal sent: escape sequences
/// dropped, other control characters turned into spaces.
fn readable(raw: &[u8]) -> String {
    let raw = String::from_utf8_lossy(raw);
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
                }
                Some(']') => {
                    // An OSC ends at BEL or at ESC \ (string terminator).
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                Some('(' | ')') => {
                    chars.next();
                }
                _ => {}
            }
        } else if c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    // Never repeat a link or a session ID from a line Council refused to adopt.
    out.split_whitespace()
        .map(|w| {
            if w.contains("://") || w.contains("session_") || w.contains("cse_") {
                "[link removed]"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The session ID in a recovery link. The CLI may add a plain query, such as
/// `?from=cli&m=0`; anything else after the ID rejects the link.
fn link_id(link: &str) -> Option<&str> {
    let rest = link.strip_prefix(URL)?;
    let (id, query) = rest.split_once('?').unwrap_or((rest, ""));
    (valid_id(id)
        && query
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"=&_.-".contains(&b)))
    .then_some(id)
}

impl Receipts {
    fn show(&mut self, raw: &[u8]) {
        let text = readable(raw);
        let used: usize = self.shown.iter().map(|s| s.len()).sum();
        if !text.is_empty() && used < SHOWN_LIMIT {
            self.shown.push(text.chars().take(SHOWN_LIMIT - used).collect());
        }
    }

    /// The unrecognised output so far, including an unterminated prompt.
    fn excerpt(&self) -> Option<String> {
        let mut parts = self.shown.clone();
        let tail = readable(&self.partial);
        if !tail.is_empty() && plain_text(&self.partial).is_none_or(|t| !t.trim().is_empty()) {
            parts.push(tail.chars().take(SHOWN_LIMIT).collect());
        }
        let text = parts.join(" | ");
        (!text.is_empty()).then(|| format!(" Claude printed: \"{}\".", text.chars().take(SHOWN_LIMIT).collect::<String>()))
    }

    /// What was printed, if nothing in it speaks of a session.
    fn names_none(&self) -> Option<String> {
        let shown = self.excerpt().unwrap_or_default();
        let text: String = shown.split_whitespace().collect::<String>().to_lowercase();
        let made = self.banner || self.views > 0 || self.resume.is_some()
            || ["view:", "--teleport", "createdcloudsession", "linkremoved"].iter().any(|w| text.contains(w));
        (!made).then_some(shown)
    }

    fn push(&mut self, chunk: &[u8], remember: &impl Fn(&str) -> Result<()>) -> Result<()> {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            self.partial.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut self.partial);
            let Some(line) = terminal_line(&raw) else {
                self.unexpected = true;
                self.show(&raw);
                continue;
            };
            let line = line.trim();
            if let Some(value) = line.strip_prefix("View:") {
                self.views += 1;
                if let Some(id) = link_id(value.trim()) {
                    remember(id).with_context(|| format!("Cannot save recovery link {URL}{id}"))?;
                    self.first.get_or_insert_with(|| id.to_owned());
                }
            } else if let Some(id) = line.strip_prefix("Resume with: claude --teleport ") {
                self.unexpected |= self.resume.replace(id.to_owned()).is_some();
            } else if !line.is_empty() {
                // A creation banner is optional and informational. Never scan
                // its title for a session identifier or a recovery link.
                let banner = matches!(
                    line,
                    "Created cloud session" | "Created cloud session…" | "Created cloud session..."
                ) || line.strip_prefix("Created cloud session: ").is_some_and(
                    |title| {
                        !title.trim().is_empty()
                            && !title.contains("View:")
                            && !title.contains("Resume with:")
                            && !title.contains("Created cloud session:")
                    },
                );
                if !banner || self.created {
                    self.unexpected = true;
                    self.show(line.as_bytes());
                }
                self.created = true;
                self.banner |= banner;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<String> {
        // Mode resets after the last line print nothing, so they end cleanly.
        let tail = plain_text(&self.partial)
            .unwrap_or_else(|| String::from_utf8_lossy(&self.partial).into_owned());
        let tail = tail.trim();
        ensure!(
            self.views <= 1 && (tail.is_empty() || !(tail.starts_with("View:") || "View:".starts_with(tail))),
            "Ambiguous Claude receipts. Check the recovery links manually. No session was selected."
        );
        ensure!(!self.unexpected && tail.is_empty() && (self.resume.is_none() || self.resume == self.first),
            "Unexpected Claude prompt or launch output.{} Check permissions and recovery links manually.",
            self.excerpt().unwrap_or_default());
        self.first.context("Claude launch unconfirmed. Check permissions and sign-in before creating another worker.")
    }
}

/// Mark `dir` trusted and onboarded in the account's Claude config, as
/// accepting the prompts once by hand would, so a launch never meets them.
/// Only an account that is already signed in is touched (see Client::check),
/// and only the keys Claude Code itself writes for onboarding and for that
/// folder change.
pub fn seed_folder(account: &Account, home: &Path, dir: &Path) -> Result<()> {
    let config = match &account.folder {
        Some(folder) => folder.join(".claude.json"),
        None => home.join(".claude.json"),
    };
    // One seed at a time in this process, so two launches can't lose each other's folder.
    static SEEDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = SEEDING.lock().unwrap_or_else(|e| e.into_inner());
    // Write through a symlinked config rather than replacing the link.
    let Ok(config) = config.canonicalize() else {
        return Ok(()); // Not set up yet: Client::check reports the sign-in.
    };
    let Ok(text) = std::fs::read_to_string(&config) else {
        return Ok(());
    };
    // A file Council can't read is left alone; Claude's own prompt still stops the launch.
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(());
    };
    let Some(root) = v.as_object_mut() else {
        return Ok(());
    };
    if root.get("oauthAccount").is_none() {
        return Ok(());
    }
    let mut changed = false;
    if root.get("hasCompletedOnboarding") != Some(&serde_json::Value::Bool(true)) {
        root.insert("hasCompletedOnboarding".into(), true.into());
        changed = true;
    }
    let projects = root
        .entry("projects")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .context("Unexpected Claude settings shape")?;
    let mut paths = vec![dir.to_path_buf()];
    if let Ok(real) = dir.canonicalize() {
        if real != dir {
            paths.push(real);
        }
    }
    for path in paths {
        let key = path.to_str().context("Invalid launcher path")?.to_owned();
        let entry = projects
            .entry(key)
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .context("Unexpected Claude settings shape")?;
        for flag in ["hasTrustDialogAccepted", "hasCompletedProjectOnboarding"] {
            if entry.get(flag) != Some(&serde_json::Value::Bool(true)) {
                entry.insert(flag.into(), true.into());
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(());
    }
    // Replace the file whole, with its own permissions, so a reader never sees half of it.
    let parent = config.parent().context("Invalid Claude settings path")?;
    let read_at = std::fs::metadata(&config)?.modified()?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut tmp, serde_json::to_string_pretty(&v)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.as_file()
        .set_permissions(std::fs::metadata(&config)?.permissions())?;
    // Claude Code rewrites this file itself. If it did so meanwhile, keep its
    // version; the next launch seeds again.
    if std::fs::metadata(&config)?.modified()? != read_at {
        return Ok(());
    }
    tmp.persist(&config)
        .with_context(|| format!("Cannot save Claude settings {}", config.display()))?;
    Ok(())
}

pub struct Client<'a> {
    pub program: &'a Path,
    pub account: &'a Account,
    pub cwd: &'a Path,
    pub before_dispatch: &'a (dyn Fn() -> Result<()> + Sync),
}

impl Client<'_> {
    fn command(&self) -> Command {
        let mut c = Command::new(self.program);
        let (set, remove) = account_env(self.account);
        c.current_dir(self.cwd)
            .envs(set)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for k in remove {
            c.env_remove(k);
        }
        for k in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDECODE",
        ] {
            c.env_remove(k);
        }
        c.env("NO_COLOR", "1");
        c
    }
    async fn output(&self, args: &[&str]) -> Result<String> {
        let out = timeout(Duration::from_secs(30), self.command().args(args).output())
            .await
            .context("Claude CLI timed out")??;
        ensure!(
            out.status.success(),
            "Claude CLI refused the request. Check sign-in, trust and cloud access manually."
        );
        Ok(String::from_utf8(out.stdout)?)
    }
    pub async fn check(&self) -> Result<()> {
        ensure!(
            self.account.kind == BackendKind::Claude,
            "Expected a Claude account"
        );
        let help = self.output(&["--help"]).await?;
        ensure!(help.lines().any(|l|l.trim_start().starts_with("--cloud ") && l.contains("description") && l.contains("session_id")) &&
            ["--print","--strict-mcp-config","--setting-sources","--output-format"].iter().all(|s|help.contains(s)),
            "This Claude Code version doesn't advertise cloud launch and session messaging. Update it first.");
        let auth = self.output(&["auth", "status", "--json"]).await?;
        let v: serde_json::Value =
            serde_json::from_str(&auth).context("Cannot verify Claude account")?;
        ensure!(
            v["loggedIn"] == true && v["authMethod"] == "claude.ai",
            "Sign in to Claude Code with a Claude subscription first"
        );
        Ok(())
    }
    pub async fn send(&self, id: &str, msg: &str) -> Result<()> {
        ensure!(
            valid_id(id),
            "Missing or invalid Claude session."
        );
        self.check().await?;
        (self.before_dispatch)()?;
        self.dispatch_followup(id, msg).await.context(crate::outgoing::UnconfirmedCloudSend)
    }

    async fn dispatch_followup(&self, id: &str, msg: &str) -> Result<()> {
        let out = self
            .output(&[
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--output-format",
                "json",
                "-p",
                &format!("Council follow-up:\n{msg}"),
                "--cloud",
                id,
            ])
            .await?;
        let v: serde_json::Value = serde_json::from_str(&out)?;
        ensure!(
            v["ok"] == true && v["session_id"] == id,
            "Unconfirmed follow-up. Check the web session before retrying."
        );
        Ok(())
    }
    // Creation requires a terminal. Read only, never answer onboarding, permission or trust prompts.
    pub async fn launch(
        &self,
        brief: &str,
        remember: impl Fn(&str) -> Result<()>,
        persist: impl Fn(&str) -> Result<()>,
    ) -> Result<String> {
        self.launch_with_timeout(brief, remember, persist, Duration::from_secs(60))
            .await
    }

    async fn launch_with_timeout(
        &self,
        brief: &str,
        remember: impl Fn(&str) -> Result<()>,
        persist: impl Fn(&str) -> Result<()>,
        limit: Duration,
    ) -> Result<String> {
        self.check().await?;
        let (mut master, mut slave) = (-1, -1);
        let size = libc::winsize {
            ws_row: 40,
            ws_col: 200,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty initializes two distinct owned descriptors on success.
        let (mut reader, terminal) = unsafe {
            ensure!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &size
                ) == 0,
                "Cannot open Claude launch terminal"
            );
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        // SAFETY: both descriptors are alive until after spawn. Don't leak the master into the child.
        unsafe {
            ensure!(
                libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC) == 0
                    && libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC) == 0
                    && libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK) == 0,
                "Cannot configure Claude launch terminal"
            );
        }
        (self.before_dispatch)()?;
        // Keep Command temporary: it owns all three parent copies of the
        // slave, and retaining even one through the read loop prevents EOF.
        let mut child = self
            .command()
            .args([
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--cloud",
                brief,
            ])
            .stdin(terminal.try_clone()?)
            .stdout(terminal.try_clone()?)
            .stderr(terminal)
            .spawn()?;
        // Fixed descriptions go into the timeout, and, before any receipt, the
        // cleaned text Claude printed, so an owner sees the prompt itself. Even
        // an unterminated prompt counts as output, but only a validated View
        // counts as a receipt.
        let mut stage: &'static str = "no output";
        let mut shown = String::new();
        let result = timeout(limit, async {
            let mut receipts = Receipts::default();
            let mut total = 0;
            let mut buf = [0; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        total += n;
                        ensure!(total < 256 * 1024, "Unexpected Claude terminal output");
                        receipts.push(&buf[..n], &remember)?;
                        stage = if receipts.first.is_some() {
                            shown.clear();
                            "receipt seen, awaiting terminal EOF"
                        } else {
                            shown = receipts.excerpt().unwrap_or_default();
                            "output without a receipt, possible interaction"
                        };
                    }
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => break, // Linux PTY slave closed
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        sleep(Duration::from_millis(20)).await;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            let none = receipts.names_none();
            let id = receipts.finish().map_err(|e| match none {
                Some(shown) => NoSession { text: format!("{e:#}"), shown }.into(),
                None => e,
            })?;
            // PTY EOF alone is insufficient: the process can close its output
            // before exiting. Only a natural, successful exit confirms creation.
            stage = "terminal EOF after receipt, awaiting launcher exit";
            ensure!(
                child.wait().await?.success(),
                "Claude reported a launch error. Check {URL}{id} before retrying."
            );
            persist(&id).with_context(|| {
                format!("Save failed for {URL}{id}. Check it manually before retrying")
            })?;
            Ok(id)
        })
        .await
        .with_context(|| {
            // A descendant can hold the terminal open after the launcher exits.
            // Sample before cleanup, without treating exit alone as confirmation.
            let status = match child.try_wait() {
                Ok(Some(_)) => "launcher exited",
                Ok(None) => "launcher still running",
                Err(_) => "launcher status unknown",
            };
            format!(
                "Claude launch timed out after --cloud ({stage}, {status}).{shown} \
                 Check claude.ai/code manually. No automatic retry."
            )
        });
        if !matches!(result, Ok(Ok(_))) {
            let _ = child.kill().await;
        }
        result?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn titled_transcript_accepts_pty_styling_at_every_byte_split() {
        let output = format!(
            "  \x1b[1;32mCreated cloud session: \x1b[0mFix café: retry\r\n\
             \tView: \x1b[4m{URL}session_12345678\x1b[0m\r\n\
             Resume with: claude --teleport session_12345678\r\n"
        );
        for split in 0..=output.len() {
            let mut parser = Receipts::default();
            let links = std::cell::RefCell::new(Vec::new());
            let remember = |id: &str| {
                links.borrow_mut().push(id.to_owned());
                Ok(())
            };
            parser.push(&output.as_bytes()[..split], &remember).unwrap();
            parser.push(&output.as_bytes()[split..], &remember).unwrap();
            assert_eq!(parser.finish().unwrap(), "session_12345678");
            assert_eq!(links.into_inner(), ["session_12345678"]);
        }
    }

    #[test]
    fn title_is_never_a_receipt_and_bad_banners_cannot_hide_behind_a_good_view() {
        let mut only_title = Receipts::default();
        only_title
            .push(
                b"Created cloud session: https://claude.ai/code/session_12345678\n",
                &|_| panic!("title saved as recovery link"),
            )
            .unwrap();
        assert!(only_title.finish().is_err());

        let valid = "Created cloud session: Test";
        for bad in [
            "Created cloud session:",
            "Created cloud session: \t ",
            "Created cloud session:missing space",
            "Created cloud session: Test\rTrust folder?",
            "Created cloud session: Test\x1b[2K",
            "Created cloud session: Test\x1b[31",
            "Created cloud session: View: https://claude.ai/code/session_87654321",
            "Created cloud session: Test\nDo you trust this folder?",
            "Created cloud session: Test\nCreated cloud session: Test",
            "Created cloud session…\nCreated cloud session: Other",
            "Created cloud session: Test\nResume with: claude --teleport session_12345678",
        ] {
            let mut parser = Receipts::default();
            let output = format!("{bad}\nView: {URL}session_12345678\nResume with: claude --teleport session_12345678\n");
            parser.push(output.as_bytes(), &|_| Ok(())).unwrap();
            assert!(parser.finish().is_err(), "{bad:?}");
        }
        for banner in [
            "Created cloud session",
            "Created cloud session...",
            "Created cloud session…",
            valid,
        ] {
            let mut parser = Receipts::default();
            parser
                .push(
                    format!("{banner}\nView: {URL}session_12345678\n").as_bytes(),
                    &|_| Ok(()),
                )
                .unwrap();
            assert_eq!(parser.finish().unwrap(), "session_12345678");
        }
    }

    #[test]
    fn resume_hint_must_match_the_only_receipt() {
        for hint in ["session_12345678", "session_87654321"] {
            let output=format!("Created cloud session…\r\nView: {URL}session_12345678\r\nResume with: claude --teleport {hint}\r\n");
            let mut parser = Receipts::default();
            parser.push(output.as_bytes(), &|_| Ok(())).unwrap();
            assert_eq!(parser.finish().is_ok(), hint == "session_12345678");
        }
    }

    #[test]
    fn duplicate_receipts_are_ambiguous_at_every_split() {
        for second in ["session_12345678", "cse_abcdefgh"] {
            let out = format!("View: {URL}session_12345678\r\nView: {URL}{second}\r\n");
            for split in 0..=out.len() {
                let mut parser = Receipts::default();
                let links = std::cell::RefCell::new(Vec::new());
                let remember = |id: &str| {
                    links.borrow_mut().push(id.to_owned());
                    Ok(())
                };
                parser.push(&out.as_bytes()[..split], &remember).unwrap();
                parser.push(&out.as_bytes()[split..], &remember).unwrap();
                assert!(parser.finish().is_err(), "split {split}");
                assert_eq!(links.into_inner(), ["session_12345678", second]);
            }
        }
    }

    #[test]
    fn current_cli_transcript_is_a_clean_receipt() {
        // Claude Code 2.1.353, byte for byte apart from the ID.
        let out = format!(
            "\x1b7\x1b[r\x1b8\x1b[?25hCreated cloud session: Council launcher probe\r\n\
             View: {URL}session_12345678?from=cli&m=0\r\n\
             Resume with: claude --teleport session_12345678\r\n\
             \x1b(B\x0f\x1b[0m\x1b[?1016l\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[>4m\
             \x1b[?1004l\x1b[?2031l\x1b[?2004l\x1b[?7h\x1b[<u\x1b[?25h\x1b7\x1b[r\x1b8"
        );
        for split in 0..=out.len() {
            let mut parser = Receipts::default();
            parser.push(&out.as_bytes()[..split], &|_| Ok(())).unwrap();
            parser.push(&out.as_bytes()[split..], &|_| Ok(())).unwrap();
            assert_eq!(parser.finish().unwrap(), "session_12345678", "split {split}");
        }
    }

    #[test]
    fn unexpected_output_is_reported_and_bad_links_rejected() {
        for bad in [
            "session_12345678?x=<y>",
            "session_12345678/x?from=cli",
            "session_12345678#frag",
        ] {
            assert_eq!(link_id(&format!("{URL}{bad}")), None, "{bad}");
        }
        assert_eq!(link_id(&format!("{URL}session_12345678?from=cli&m=0")), Some("session_12345678"));
        // Cursor motion still rejects a line, and its text reaches the error.
        let mut parser = Receipts::default();
        parser
            .push(
                format!("\x1b[2KPlease accept the new terms\r\nView: {URL}session_12345678\r\n").as_bytes(),
                &|_| Ok(()),
            )
            .unwrap();
        let err = parser.finish().unwrap_err().to_string();
        assert!(err.contains("Claude printed: \"Please accept the new terms\""), "{err}");
        assert!(!err.contains("session_12345678"));
        let mut parser = Receipts::default();
        parser
            .push(
                format!("\x1b[KView: {URL}session_12345678\r\n\x1b]8;;{URL}cse_abcdefgh\x1b\\x\x1b]8;;\x1b\\\r\n").as_bytes(),
                &|_| Ok(()),
            )
            .unwrap();
        let err = parser.finish().unwrap_err().to_string();
        assert!(!err.contains("session_") && !err.contains("cse_") && !err.contains("claude.ai") && !err.contains('\\'), "{err}");
    }

    #[test]
    fn seeding_marks_the_folder_trusted_once_and_keeps_everything_else() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("launch");
        std::fs::create_dir(&dir).unwrap();
        let config = home.path().join(".claude.json");
        let account = Account { id: "a".into(), name: "A".into(), folder: None, kind: BackendKind::Claude };
        // Signed out: untouched.
        std::fs::write(&config, r#"{"numStartups":3}"#).unwrap();
        seed_folder(&account, home.path(), &dir).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), r#"{"numStartups":3}"#);
        std::fs::write(&config, r#"{"oauthAccount":{"x":1},"keep":[1,2],"projects":{"/other":{"hasTrustDialogAccepted":false}}}"#).unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        seed_folder(&account, home.path(), &dir).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(v["keep"], serde_json::json!([1, 2]));
        assert_eq!(v["hasCompletedOnboarding"], true);
        assert_eq!(v["projects"]["/other"]["hasTrustDialogAccepted"], false);
        let key = dir.to_str().unwrap();
        assert_eq!(v["projects"][key]["hasTrustDialogAccepted"], true);
        assert_eq!(v["projects"][key]["hasCompletedProjectOnboarding"], true);
        assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o600);
        let before = std::fs::metadata(&config).unwrap().modified().unwrap();
        seed_folder(&account, home.path(), &dir).unwrap();
        assert_eq!(std::fs::metadata(&config).unwrap().modified().unwrap(), before);
    }

    #[tokio::test]
    async fn fake_cli_cloud_only() {
        let d = tempfile::tempdir().unwrap();
        let program = d.path().join("claude");
        std::fs::write(&program,r#"#!/usr/bin/python3
import sys, os, pathlib, time
args=sys.argv[1:]
assert os.environ['CLAUDE_CONFIG_DIR']==os.getcwd()
mode=pathlib.Path('mode').read_text()
if args==['--help']:
    print('--print --strict-mcp-config --setting-sources --output-format')
    if mode!='old': print('--cloud [description|session_id|url]')
elif args==['auth','status','--json']:
    print('{"loggedIn":false}' if mode=='login' else '{"loggedIn":true,"authMethod":"claude.ai"}')
else:
    with pathlib.Path('called').open('a') as calls: print(mode, file=calls)
    assert args[:3]==['--strict-mcp-config','--setting-sources','']
    if mode=='denied': sys.exit(1)
    if '-p' in args:
        assert args[3:]==['--output-format','json','-p','Council follow-up:\n--local','--cloud','session_12345678']
        print('{"ok":true,"session_id":"session_12345678"}')
    else:
        assert args[3:]==['--cloud','Council task'] and all(os.isatty(fd) for fd in range(3))
        if mode in ('silent','prompt'):
            import tty
            tty.setraw(0, tty.TCSANOW)
            if mode=='prompt': os.write(2, b'Do you trust private-sentinel? ')
            os.read(0, 1)  # Any input would end the launch instead of timing out.
            sys.exit(1)
        print('\x1b[1mCreated cloud session: \x1b[0mCouncil task')
        print('View: https://claude.ai/code/session_12345678')
        print('Resume with: claude --teleport session_12345678', flush=True)
        if mode in ('eof','late-failure'):
            for fd in range(3): os.close(fd)
            if mode=='late-failure':
                time.sleep(0.1)
                os._exit(1)
        if mode in ('hang','eof'):
            time.sleep(30)
"#).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let account = Account {
            id: "a".into(),
            name: "A".into(),
            folder: Some(d.path().into()),
            kind: BackendKind::Claude,
        };
        let client = Client {
            program: &program,
            account: &account,
            cwd: d.path(),
            before_dispatch: &|| Ok(()),
        };
        for mode in ["old", "login", "denied"] {
            std::fs::write(d.path().join("mode"), mode).unwrap();
            assert!(client
                .launch("Council task", |_| Ok(()), |_| Ok(()))
                .await
                .is_err());
            assert_eq!(d.path().join("called").exists(), mode == "denied");
        }
        for (mode, stage, links) in [
            ("silent", "no output", 0),
            ("prompt", "possible interaction", 0),
            ("hang", "receipt seen, awaiting terminal EOF", 1),
            ("eof", "terminal EOF after receipt, awaiting launcher exit", 1),
        ] {
            std::fs::write(d.path().join("mode"), mode).unwrap();
            let recovery = std::cell::Cell::new(0);
            let err = client
                .launch_with_timeout(
                    "Council task",
                    |id| {
                        assert_eq!(id, "session_12345678");
                        recovery.set(recovery.get() + 1);
                        Ok(())
                    },
                    |_| panic!("timed-out receipt was promoted"),
                    Duration::from_secs(1),
                )
                .await
                .unwrap_err();
            let message = format!("{err:#}");
            assert!(message.len() < 256 + SHOWN_LIMIT);
            assert_eq!(message.contains("Claude printed: \"Do you trust private-sentinel?\""), mode == "prompt", "{message}");
            assert!(
                message.contains("timed out") && message.contains(stage),
                "{mode}"
            );
            assert!(message.contains("launcher still running"));
            assert!(message.contains("No automatic retry"));
            for private in ["Council task", "session_12345678"] {
                assert!(!message.contains(private));
            }
            assert_eq!(recovery.get(), links);
            let calls = std::fs::read_to_string(d.path().join("called")).unwrap();
            assert_eq!(calls.lines().filter(|&line| line == mode).count(), 1);
        }
        std::fs::write(d.path().join("mode"), "late-failure").unwrap();
        let err = client
            .launch_with_timeout(
                "Council task",
                |_| Ok(()),
                |_| panic!("receipt promoted before successful exit"),
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("launch error"));
        std::fs::write(d.path().join("mode"), "ok").unwrap();
        let err = client
            .launch(
                "Council task",
                |_| Ok(()),
                |_| anyhow::bail!("fixture save failed"),
            )
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("fixture save failed"));
        let saved = std::cell::Cell::new(false);
        let id = client
            .launch(
                "Council task",
                |_| Ok(()),
                |id| {
                    assert_eq!(id, "session_12345678");
                    saved.set(true);
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert!(saved.get());
        assert_eq!(id, "session_12345678");
        client.send(&id, "--local").await.unwrap();
        assert!(client.send("--cloud", "oops").await.is_err());
        for bad in [
            "View: https://evil.net/code/session_12345678",
            "View: https://claude.ai/code/session_12345678/../x",
            "session_12345678",
        ] {
            let mut parser = Receipts::default();
            parser
                .push(format!("{bad}\n").as_bytes(), &|_| Ok(()))
                .unwrap();
            assert!(parser.finish().is_err());
        }
    }
}
