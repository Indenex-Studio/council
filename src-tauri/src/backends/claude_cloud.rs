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
    unexpected: bool,
    resume: Option<String>,
}

// Accept PTY line endings and SGR styling only. Cursor motion, embedded
// carriage returns and malformed bytes could conceal a prompt or another ID.
fn terminal_line(raw: &[u8]) -> Option<String> {
    let raw = raw.strip_suffix(b"\n")?;
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let mut rest = std::str::from_utf8(raw).ok()?;
    let mut text = String::new();
    while let Some((plain, escape)) = rest.split_once('\x1b') {
        text.push_str(plain);
        let (params, next) = escape.strip_prefix('[')?.split_once('m')?;
        if !params.bytes().all(|b| b.is_ascii_digit() || b == b';') {
            return None;
        }
        rest = next;
    }
    text.push_str(rest);
    (!text.chars().any(|c| c.is_control() && c != '\t')).then_some(text)
}

impl Receipts {
    fn push(&mut self, chunk: &[u8], remember: &impl Fn(&str) -> Result<()>) -> Result<()> {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            self.partial.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let line = terminal_line(&self.partial);
            self.partial.clear();
            let Some(line) = line else {
                self.unexpected = true;
                continue;
            };
            let line = line.trim();
            if let Some(value) = line.strip_prefix("View:") {
                self.views += 1;
                if let Some(id) = value.trim().strip_prefix(URL).filter(|id| valid_id(id)) {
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
                self.unexpected |= !banner || self.created;
                self.created = true;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<String> {
        let tail = String::from_utf8_lossy(&self.partial);
        let tail = tail.trim();
        ensure!(
            self.views <= 1 && (tail.is_empty() || !(tail.starts_with("View:") || "View:".starts_with(tail))),
            "Ambiguous Claude receipts. Check the recovery links manually. No session was selected."
        );
        ensure!(!self.unexpected && tail.is_empty() && (self.resume.is_none() || self.resume == self.first),
            "Unexpected Claude prompt or launch output. Check permissions and recovery links manually.");
        self.first.context("Claude launch unconfirmed. Check permissions, sign-in and claude.ai/code before creating another worker.")
    }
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
            "Missing or invalid Claude session. Check claude.ai/code manually."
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
        // Only fixed descriptions go into the timeout. Even an unterminated
        // prompt counts as output, but only a validated View counts as a receipt.
        let mut stage: &'static str = "no output";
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
                            "receipt seen, awaiting terminal EOF"
                        } else {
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
            let id = receipts.finish()?;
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
                "Claude launch timed out after --cloud ({stage}, {status}). \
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
            assert!(message.len() < 256);
            assert!(
                message.contains("timed out") && message.contains(stage),
                "{mode}"
            );
            assert!(message.contains("launcher still running"));
            assert!(message.contains("No automatic retry"));
            for private in ["private-sentinel", "Council task", "session_12345678"] {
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
