//! An SSH failure cannot distinguish a rejected request from a lost reply.
//! Reconcile with the remote repository before starting or removing a worker.
use crate::devices::{self, DeviceConfig};
use crate::projects::git::valid_sha;
use crate::store::{Store, Thread};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) struct Target {
    device: DeviceConfig,
    repo: String,
    common: String,
    dir: String,
    branch: String,
    base: String,
    pin: Option<String>,
}

fn root(thread: &Thread) -> String {
    format!("~/.local/share/council/device-worktrees/{}/{}/", thread.project_id, thread.id)
}

pub(crate) fn plan(d: &DeviceConfig, thread: &Thread, branch: String, base: String, pin: String) -> Result<Target> {
    let repo = devices::repo_on(d, &thread.project_id)?;
    let common = devices::git_on(d, &repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    Target::new(d, thread, repo, common.trim().into(), branch, base, pin)
}

impl Target {
    fn new(d: &DeviceConfig, thread: &Thread, repo: String, common: String, branch: String, base: String, pin: String) -> Result<Self> {
        ensure!(valid_sha(&pin) && common.starts_with('/'), "Invalid device repository or commit");
        // Bind the stored destination to the specific device and checkout. A
        // changed Settings mapping must never redirect a pending operation.
        let key = Sha256::digest(format!("{}\0{common}\0{branch}\0{pin}", d.host).as_bytes());
        let dir = format!("{}{key:x}", root(thread));
        Ok(Self { device: d.clone(), repo, common, dir, branch, base, pin: Some(pin) })
    }

    fn from_saved(d: &DeviceConfig, thread: &Thread, repo: String, common: String) -> Result<Self> {
        let branch = thread.branch.clone().context("Missing device branch")?;
        let base = thread.base.clone().context("Missing device base")?;
        let target = if let Some(pin) = &thread.start_sha {
            Self::new(d, thread, repo, common, branch, base, pin.clone())?
        } else {
            // Before schema 16 the device path was derived from the branch.
            // Only inspect an existing registration at that exact legacy path.
            ensure!(!branch.is_empty() && !branch.contains("..") && branch != ".", "Invalid legacy branch");
            ensure!(common.starts_with('/'), "Invalid device repository");
            let dir = format!("~/.local/share/council/device-worktrees/{}/{}", thread.project_id, branch.replace('/', "-"));
            Self { device: d.clone(), repo, common, dir, branch, base, pin: None }
        };
        target.verify_saved(thread)?;
        Ok(target)
    }

    fn verify_saved(&self, thread: &Thread) -> Result<()> {
        let path = devices::remote_path(&self.device.name, &self.dir);
        ensure!(thread.worktree_path.as_deref() == Some(path.as_str()), "Device or project repository changed since setup");
        Ok(())
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        devices::git_on(&self.device, &self.repo, args)
    }

    pub(super) fn create(&self, store: &Store, thread: &Thread) -> Result<()> {
        self.create_with(store, thread, &|args| self.git(args))
    }

    fn create_with(&self, store: &Store, thread: &Thread, git: &impl Fn(&[&str]) -> Result<String>) -> Result<()> {
        let path = devices::remote_path(&self.device.name, &self.dir);
        let pin = self.pin.as_deref().context("Cannot create an unpinned device worktree")?;
        let setup = store.plan_device_worktree(&thread.id, &path, &self.branch, &self.base, pin)?;
        if let Err(e) = self.add(git) {
            let message = format!("Thread {} saved {} at {path}. Creation could not be confirmed. Resume this thread to check the device. {e:#}", thread.number, self.branch);
            setup.finish_setup(store, Some(&message))?;
            anyhow::bail!("{message}");
        }
        setup.finish_setup(store, None)
    }

    fn add(&self, git: &impl Fn(&[&str]) -> Result<String>) -> Result<()> {
        // Never reuse an existing branch or override a locked or occupied path.
        let pin = self.pin.as_deref().context("Legacy device checkout is missing. Cannot reconstruct its original start.")?;
        git(&["worktree", "add", "-q", "-b", &self.branch, &self.dir, pin])?;
        ensure!(self.registered(git)?, "New worktree was not registered");
        Ok(())
    }

    /// Only a successful listing can establish absence. An identity mismatch,
    /// incomplete checkout or transport error must stop the retry.
    fn registered(&self, git: &impl Fn(&[&str]) -> Result<String>) -> Result<bool> {
        self.inspect(git, true)
    }

    fn inspect(&self, git: &impl Fn(&[&str]) -> Result<String>, pending: bool) -> Result<bool> {
        let list = git(&["worktree", "list", "--porcelain", "-z"])?;
        ensure!(list.starts_with("worktree ") && list.ends_with("\0\0"), "Incomplete worktree list");
        let suffix = self.dir.strip_prefix('~').context("Expected a home-relative device path")?;
        let expected = format!("branch refs/heads/{}", self.branch);
        for record in list.split("\0\0") {
            let mut fields = record.split('\0');
            let Some(path) = fields.next().and_then(|line| line.strip_prefix("worktree ")) else { continue };
            let matches_branch = fields.clone().any(|line| line == expected);
            if !path.ends_with(suffix) {
                ensure!(!matches_branch, "Worker branch is checked out elsewhere");
                continue;
            }
            // During checkout Git advertises HEAD and the branch before the
            // index and files exist. Never probe, unlock or recreate that target.
            for field in fields {
                match field.split_ascii_whitespace().next() {
                    Some("locked") => anyhow::bail!("Device worktree is locked or still initializing. Retry after checkout completes."),
                    Some("prunable") => anyhow::bail!("Device worktree registration is incomplete"),
                    _ => {}
                }
            }
            ensure!(matches_branch, "Device folder belongs to another branch");
            let head = record.split('\0').find_map(|s| s.strip_prefix("HEAD ")).context("Missing device HEAD")?;
            ensure!(valid_sha(head) && !head.bytes().all(|b| b == b'0'), "Incomplete device HEAD");
            // Run from the project repo with -C. The device runner creates its
            // cwd if missing, which would turn a missing target into a folder.
            let info = git(&["-C", &self.dir, "rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir", "--git-dir", "--symbolic-full-name", "HEAD"])?;
            let mut lines = info.lines();
            let branch = format!("refs/heads/{}", self.branch);
            ensure!(lines.next() == Some(path) && lines.next() == Some(self.common.as_str()), "Device checkout identity changed");
            let admin = lines.next().context("Missing device worktree metadata")?;
            let worktrees = Path::new(&self.common).join("worktrees");
            ensure!(Path::new(admin).parent() == Some(worktrees.as_path())
                && lines.next() == Some(branch.as_str()) && lines.next().is_none(), "Device checkout identity changed");
            // rev-parse validates a relative filename without creating or refreshing
            // the index. A lost lock alone is not proof that checkout finished.
            git(&["-C", admin, "rev-parse", "--end-of-options", "./index"]).context("Device checkout has no complete index")?;
            if pending {
                // A missing index reads like an empty one, hence the separate
                // existence check above. Let Git honor sparse skip-worktree bits.
                // Never refresh, populate or repair an uncertain checkout.
                let inspect = |args: &[&str]| {
                    let mut cmd = vec!["-C", self.dir.as_str(), "--no-optional-locks", "-c", "core.fsmonitor=false"];
                    cmd.extend_from_slice(args);
                    git(&cmd)
                };
                // Connectivity alone misses corrupt blob contents. This full
                // check runs at setup or recovery, never on UI refresh.
                inspect(&["fsck", "--cache", "--full", "--no-reflogs", "--no-dangling", "--no-progress", head])
                    .context("Cannot verify device index or required objects")?;
                // A directory in place of a file is present to ls-files, but
                // diff-files reports a deletion. Allow ordinary content edits.
                let missing = inspect(&["diff-files", "--no-ext-diff", "--no-renames", "--diff-filter=DTU", "--name-only", "-z", "--"])?;
                ensure!(missing.is_empty(), "Device checkout has missing, mistyped or unresolved files");
                // An empty or partial index can hide missing files from ls-files.
                // Staged deletions are indistinguishable here. Leave them intact.
                let omitted = inspect(&["diff-index", "--cached", "--no-renames", "--diff-filter=D", "--name-only", "-z", head, "--"])?;
                ensure!(omitted.is_empty(), "Device index omits files from the launch checkout");
            }
            let Some(pin) = self.pin.as_deref() else { return Ok(true) };
            git(&["-C", &self.dir, "merge-base", "--is-ancestor", pin, "HEAD"])?;
            // A branch created independently at a later descendant is not this
            // launch. Check the original creation entry if the worktree advanced.
            if head != pin {
                let log = git(&["reflog", "show", "--format=%H %gs", &branch])?;
                let expected = format!("{pin} branch: Created from {pin}");
                ensure!(log.lines().last() == Some(expected.as_str()), "Unconfirmed device branch creation");
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn retry(&self, git: &impl Fn(&[&str]) -> Result<String>) -> Result<()> {
        if !self.registered(git)? {
            self.add(git)?;
        }
        Ok(())
    }
}

fn saved(thread: &Thread, name: &str, dir: &str) -> Result<Target> {
    let d = devices::get(name)?;
    let repo = devices::repo_on(&d, &thread.project_id)?;
    let common = devices::git_on(&d, &repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let target = Target::from_saved(&d, thread, repo, common.trim().into())?;
    ensure!(target.dir == dir, "Unexpected device target");
    Ok(target)
}

pub(super) fn verify_execution(thread: &Thread, remote: &crate::backends::RemoteTarget) -> Result<()> {
    let repo = devices::repo_on(&remote.device, &thread.project_id)?;
    #[cfg(test)]
    if let Some(home) = &remote.fixture_home {
        let wt = home.join(remote.cwd.strip_prefix("~/").context("Invalid fixture path")?);
        return verify_execution_with(thread, remote, &repo, &|args| {
            let args: Vec<_> = args.iter().map(|a| if *a == remote.cwd.as_str() { wt.to_str().unwrap() } else { *a }).collect();
            crate::projects::git::git(Path::new(&repo), &args)
        });
    }
    verify_execution_with(thread, remote, &repo, &|args| devices::git_on(&remote.device, &repo, args))
}

fn verify_execution_with(
    thread: &Thread, remote: &crate::backends::RemoteTarget, repo: &str,
    git: &impl Fn(&[&str]) -> Result<String>,
) -> Result<()> {
    let common = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let target = Target::from_saved(&remote.device, thread, repo.into(), common.trim().into())?;
    ensure!(target.dir == remote.cwd, "Prepared device folder changed");
    ensure!(target.inspect(git, false)?, "Device worktree disappeared during preparation");
    Ok(())
}

pub(super) fn reconcile(thread: &Thread, name: &str, dir: &str) -> Result<()> {
    let target = saved(thread, name, dir)?;
    if thread.dispatch_attempted {
        ensure!(target.registered(&|args| target.git(args))?, "Dispatched device worktree is missing");
        return Ok(());
    }
    target.retry(&|args| target.git(args))
}

// A version 18 database may already have lost the startup timestamp.
// Legacy device workers predate launch pins and had established sessions.
pub(in crate::projects) fn established(thread: &Thread) -> bool {
    thread.status != "queued" && (thread.started_at.is_some()
        || (thread.start_sha.is_none() && thread.dispatch_attempted
            && thread.session_id.as_deref().is_some_and(|s| !s.trim().is_empty())
            && thread.worktree_path.as_deref().and_then(devices::split).is_some()))
}

/// Background inspection must never run status in an unfinished checkout.
/// Unlike a user retry, reading a thread must not create a missing worktree.
pub(crate) fn check_pending(thread: &Thread) -> Result<()> {
    let remote = thread.worktree_path.as_deref().and_then(devices::split).is_some();
    ensure!(!remote || established(thread), "Device checkout awaits launch verification");
    Ok(())
}

pub(crate) fn validate_queued(thread: &Thread) -> Result<()> {
    // Older queued rows may already have a premature start timestamp.
    if thread.started_at.is_none() || thread.status == "queued" {
        if let Some((name, dir)) = thread.worktree_path.as_deref().and_then(devices::split) {
            let target = saved(thread, name, dir)?;
            ensure!(target.registered(&|args| target.git(args))?, "Device worktree is not ready");
        }
    }
    Ok(())
}

pub(crate) fn verify_removal(thread: &Thread, name: &str, dir: &str) -> Result<DeviceConfig> {
    let target = saved(thread, name, dir)?;
    ensure!(target.inspect(&|args| target.git(args), !established(thread))?, "Device worktree is missing");
    Ok(target.device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::git::{git, head_sha, tests::temp_repo};
    use crate::store::ProjectInput;
    use std::cell::Cell;

    #[test]
    fn failed_legacy_session_preserves_staged_deletions_across_both_upgrade_paths() {
        let store = crate::store::legacy_queue();
        let mut worker = store.thread("old").unwrap();
        assert_eq!(worker.started_at, Some(456));
        assert!(worker.start_sha.is_none());
        let fixture = temp_repo();
        let repo = fixture.path().canonicalize().unwrap();
        let home = tempfile::tempdir().unwrap();
        let device = DeviceConfig { name: "fake".into(), ..Default::default() };
        let target = Target::from_saved(&device, &worker, repo.to_string_lossy().into_owned(),
            repo.join(".git").to_string_lossy().into_owned()).unwrap();
        let wt = home.path().canonicalize().unwrap().join(target.dir.strip_prefix("~/").unwrap());
        git(&repo, &["worktree", "add", "-qb", "old/worker", wt.to_str().unwrap(), "HEAD"]).unwrap();
        std::fs::remove_file(wt.join("a.txt")).unwrap();
        git(&wt, &["add", "-u"]).unwrap();
        let staged = || git(&wt, &["diff", "--cached", "--name-status"]).unwrap();
        let before = staged();
        assert!(before.contains("D\ta.txt"));
        let fake = |args: &[&str]| {
            assert!(!args.contains(&"fsck"));
            let args: Vec<_> = args.iter().map(|a| if *a == target.dir.as_str() { wt.to_str().unwrap() } else { *a }).collect();
            git(&repo, &args)
        };
        for timestamp in [Some(456), None] {
            worker.started_at = timestamp;
            check_pending(&worker).unwrap();
            let first = super::super::first_message_with(&store, &worker, Some("continue".into()),
                |_, _, _| panic!("must not repeat setup")).unwrap();
            assert_eq!(first.as_deref(), Some("continue"));
            assert!(target.inspect(&fake, !established(&worker)).unwrap());
            assert_eq!(staged(), before);
        }
    }

    #[tokio::test]
    async fn queued_device_switch_during_preparation_or_handshake_blocks_the_payload() {
        use crate::backends::{BackendKind, LaunchSpec, RemoteTarget, Role};
        use crate::projects::{is_running, worker, worktree};
        use std::sync::Arc;
        use std::time::Duration;
        let fixture = temp_repo();
        let repo = fixture.path().canonicalize().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let store = crate::store::legacy_queue();
        let account = store.add_account(BackendKind::Codex, "Fixture", None).unwrap();
        store.set_thread_runner("w", "codex", &account.id, None).unwrap();
        let t = store.thread("w").unwrap();
        let (_, dir) = devices::split(t.worktree_path.as_deref().unwrap()).unwrap();
        let wt = home.join(dir.strip_prefix("~/").unwrap());
        git(&repo, &["worktree", "add", "-qb", "topic/worker", wt.to_str().unwrap(), "HEAD"]).unwrap();
        let mut device = DeviceConfig { name: "fake".into(), ..Default::default() };
        device.repos.insert(t.project_id.clone(), repo.to_string_lossy().into_owned());
        let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/fake_codex_appserver.py");
        let mut spec = LaunchSpec::chat_seat(program, account, wt.clone());
        spec.role = Role::Worker;
        spec.branch = t.branch.clone();
        spec.remote = Some(RemoteTarget { device, cwd: dir.into(), forwards: vec![], fixture_home: Some(home.clone()) });
        spec.env_extra.push(("COUNCIL_FIXTURE_GATE".into(), home.to_string_lossy().into_owned()));
        let st = Arc::new(crate::state::AppState::new(crate::paths::Paths::under(&home), store, Default::default()));
        let sink: crate::chats::Sink = Arc::new(|_, _| {});
        worktree::validate_execution(&t, &spec).unwrap();
        git(&wt, &["checkout", "-qb", "other"]).unwrap();
        assert!(worker::spawn(st.clone(), sink.clone(), &t, spec.clone(), Some(t.task.clone())).await.is_err());
        assert!(!home.join("ready").exists());
        git(&wt, &["checkout", "-q", "topic/worker"]).unwrap();
        worker::spawn(st.clone(), sink, &t, spec, Some(t.task.clone())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !home.join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        git(&wt, &["checkout", "-q", "other"]).unwrap();
        std::fs::write(home.join("release"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while is_running(&st, &t.id).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let failed = st.store.thread(&t.id).unwrap();
        assert_eq!(failed.status, "failed");
        assert!(failed.session_id.is_some() && !established(&failed));
        assert!(!failed.dispatch_attempted && !home.join("payloads").exists());
        assert_eq!(crate::projects::git::current_branch(&wt).unwrap(), "other");
    }

    #[test]
    fn migrated_queue_uses_the_existing_legacy_checkout_without_inventing_a_pin() {
        let store = crate::store::legacy_queue();
        let queued = store.queued_threads().unwrap().pop().unwrap();
        assert!(queued.start_sha.is_none() && queued.started_at.is_none() && !queued.dispatch_attempted);
        assert!(check_pending(&queued).is_err()); // No device or object scan on UI refresh.
        let fixture = temp_repo();
        let repo = fixture.path().canonicalize().unwrap();
        let home = tempfile::tempdir().unwrap();
        let device = DeviceConfig { name: "fake".into(), ..Default::default() };
        let load = |t: &Thread| Target::from_saved(&device, t, repo.to_string_lossy().into_owned(),
            repo.join(".git").to_string_lossy().into_owned());
        let target = load(&queued).unwrap();
        let wt = home.path().canonicalize().unwrap().join(target.dir.strip_prefix("~/").unwrap());
        let fake = |args: &[&str]| -> Result<String> {
            assert!(!args.starts_with(&["worktree", "add"]) && !args.starts_with(&["worktree", "remove"]));
            let args: Vec<_> = args.iter().map(|a| if *a == target.dir.as_str() { wt.to_str().unwrap() } else { *a }).collect();
            git(&repo, &args)
        };
        assert!(target.retry(&fake).is_err());
        assert!(!wt.exists());
        git(&repo, &["worktree", "add", "-qb", "topic/worker", wt.to_str().unwrap(), "HEAD"]).unwrap();
        std::fs::write(wt.join("a.txt"), "staged").unwrap();
        git(&wt, &["add", "a.txt"]).unwrap();
        std::fs::write(wt.join("a.txt"), "dirty").unwrap();
        assert!(target.registered(&fake).unwrap());
        // Simulate a switch during asynchronous spec preparation, then after
        // CLI startup but before the first message. Both use the saved target.
        let remote = crate::backends::RemoteTarget { device: device.clone(), cwd: target.dir.clone(), forwards: vec![], fixture_home: None };
        let validate = || verify_execution_with(&queued, &remote, repo.to_str().unwrap(), &fake);
        validate().unwrap();
        git(&wt, &["checkout", "-qb", "switched"]).unwrap();
        assert!(validate().is_err());
        assert!(!store.thread(&queued.id).unwrap().dispatch_attempted);
        git(&wt, &["checkout", "-q", "topic/worker"]).unwrap();
        validate().unwrap();
        store.fail_queued_worker(&queued.id, "offline").unwrap();
        let failed = store.thread(&queued.id).unwrap();
        let first = super::super::first_message_with(&store, &failed, None, |t, _, _| load(t)?.retry(&fake)).unwrap();
        assert_eq!(first.as_deref(), Some("original task"));
        let launch = store.begin_local_launch(&failed).unwrap();
        launch.session(&store, "empty-session").unwrap();
        store.mark_threads_interrupted().unwrap();
        let unsent = store.thread(&queued.id).unwrap();
        assert!(!established(&unsent) && !unsent.dispatch_attempted);
        assert_eq!(unsent.session_id.as_deref(), Some("empty-session"));
        let recovered = super::super::first_message_with(&store, &unsent, Some("extra".into()),
            |t, _, _| load(t)?.retry(&fake)).unwrap().unwrap();
        assert_eq!(recovered, "original task\n\nFollow-up:\nextra");
        let winner = store.begin_local_launch(&unsent).unwrap();
        winner.reserve_first(&store).unwrap();
        store.mark_threads_interrupted().unwrap();
        let uncertain = store.thread(&queued.id).unwrap();
        let replay = super::super::first_message_with(&store, &uncertain, None, |_, _, _| Ok(())).unwrap();
        assert!(replay.is_none());
        assert!(store.thread(&queued.id).unwrap().start_sha.is_none());
        assert_eq!(git(&wt, &["show", ":a.txt"]).unwrap(), "staged");
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "dirty");
        git(&wt, &["checkout", "-qb", "other"]).unwrap();
        assert!(target.inspect(&fake, false).is_err());
        assert!(target.retry(&fake).is_err());
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "dirty");
    }

    #[test]
    fn delayed_device_failure_cannot_replace_done_or_a_new_owner() {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        for done in [false, true] {
            let t = store.create_thread(&p.id, "Fix", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
            let device = DeviceConfig { name: "fake".into(), ..Default::default() };
            let target = Target::new(&device, &t, "/fixture".into(), "/fixture/.git".into(),
                "worker".into(), "main".into(), "a".repeat(40)).unwrap();
            let result = target.create_with(&store, &t, &|args| {
                assert!(args.starts_with(&["worktree", "add"]));
                if done {
                    store.finish_thread(&t.id)?;
                } else {
                    store.mark_threads_interrupted()?;
                    let winner = store.begin_local_launch(&store.thread(&t.id)?)?;
                    assert!(winner.status(&store, "working", None)?);
                }
                anyhow::bail!("delayed disconnect")
            });
            assert!(result.unwrap_err().to_string().contains("no longer current"));
            let current = store.thread(&t.id).unwrap();
            assert_eq!(current.status, if done { "done" } else { "working" });
            assert!(current.error.is_none());
            assert_eq!(current.start_sha, target.pin);
            target.verify_saved(&current).unwrap();
        }
    }

    #[test]
    fn disconnect_during_add_reconciles_only_the_saved_device_worktree() {
        #[derive(Clone, Copy, PartialEq)]
        enum Disconnect { BeforeAdd, Initializing, AfterAdd }
        for disconnect in [Disconnect::BeforeAdd, Disconnect::Initializing, Disconnect::AfterAdd] {
            let created = disconnect != Disconnect::BeforeAdd;
            let store = Store::in_memory().unwrap();
            let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
            let thread = store.create_thread(&p.id, "Fix", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
            let fixture = temp_repo();
            let repo = fixture.path().canonicalize().unwrap();
            let tmp_home = tempfile::tempdir().unwrap();
            let home = tmp_home.path().canonicalize().unwrap();
            let pin = head_sha(&repo).unwrap();
            let device = DeviceConfig { name: "fake".into(), host: "fixture".into(), ..Default::default() };
            let target = Target::new(&device, &thread, repo.to_string_lossy().into_owned(),
                repo.join(".git").to_string_lossy().into_owned(), "worker".into(), "main".into(), pin.clone()).unwrap();
            let path = devices::remote_path(&device.name, &target.dir);
            let wt = home.join(target.dir.strip_prefix("~/").unwrap());
            let adds = Cell::new(0);
            // Emulate the node's home expansion and execute Git only in the fixture.
            let fake = |args: &[&str]| -> Result<String> {
                let add = args.starts_with(&["worktree", "add"]);
                if add {
                    let saved = store.thread(&thread.id)?;
                    assert_eq!(saved.worktree_path.as_deref(), Some(path.as_str()));
                    assert_eq!(saved.start_sha.as_deref(), Some(pin.as_str()));
                    assert_eq!(saved.branch.as_deref(), Some("worker"));
                    adds.set(adds.get() + 1);
                    if !created && adds.get() == 1 {
                        anyhow::bail!("disconnected before executing add");
                    }
                }
                let args: Vec<_> = args.iter().map(|a| if *a == target.dir.as_str() { wt.to_str().unwrap() } else { *a }).collect();
                if add && disconnect == Disconnect::Initializing && adds.get() == 1 {
                    // Hold the real Git registration in the state seen while an
                    // SSH connection drops between branch creation and checkout.
                    let mut partial = vec!["worktree", "add", "--no-checkout", "--lock", "--reason", "initializing"];
                    partial.extend_from_slice(&args[2..]);
                    git(&repo, &partial)?;
                    anyhow::bail!("SSH disconnected during checkout");
                }
                let output = git(&repo, &args)?;
                if add && created && adds.get() == 1 {
                    anyhow::bail!("device disconnected after creation before ACK");
                }
                Ok(output)
            };
            assert!(target.create_with(&store, &thread, &fake).is_err());
            let failed = store.thread(&thread.id).unwrap();
            assert_eq!(failed.status, "failed");
            assert!(failed.started_at.is_none());
            assert_eq!(wt.is_dir(), created);
            target.verify_saved(&failed).unwrap();
            let other = DeviceConfig { host: "different-host".into(), ..device.clone() };
            let wrong = Target::new(&other, &failed, target.repo.clone(), target.common.clone(),
                target.branch.clone(), target.base.clone(), pin.clone()).unwrap();
            assert!(wrong.verify_saved(&failed).is_err());
            if disconnect == Disconnect::Initializing {
                let listing = ["worktree", "list", "--porcelain", "-z"];
                let before = git(&repo, &listing).unwrap();
                assert!(before.contains("locked initializing\0"));
                let admin = git(&wt, &["rev-parse", "--git-dir"]).unwrap();
                let index = Path::new(admin.trim()).join("index");
                assert!(!index.exists() && !wt.join("a.txt").exists());
                std::fs::write(wt.join("keep"), "untouched").unwrap();
                // While locked, even a read in the target directory is unexpected.
                let list_only = |args: &[&str]| {
                    assert_eq!(args, listing.as_slice());
                    fake(args)
                };
                assert!(target.retry(&list_only).is_err());
                assert!(target.registered(&list_only).is_err());
                assert_eq!(git(&repo, &listing).unwrap(), before);
                // Simulate an interrupted checkout that lost the lock but never
                // wrote an index. Neither case is permission to run another add.
                let no_lock = |args: &[&str]| -> Result<String> {
                    Ok(fake(args)?.replace("locked initializing\0", ""))
                };
                assert!(target.retry(&no_lock).is_err());
                assert!(!index.exists() && !wt.join("a.txt").exists());
                assert_eq!(adds.get(), 1);
                // The fixture stands in for the original Git process finishing.
                git(&wt, &["read-tree", "HEAD"]).unwrap();
                git(&wt, &["checkout-index", "-a"]).unwrap();
                assert!(target.retry(&list_only).is_err(), "a populated index does not override the lock");
                git(&repo, &["worktree", "unlock", wt.to_str().unwrap()]).unwrap();
                assert!(index.exists() && wt.join("a.txt").is_file());
            }
            if disconnect == Disconnect::AfterAdd {
                std::fs::write(wt.join("keep"), "untouched").unwrap();
                let admin = git(&wt, &["rev-parse", "--git-dir"]).unwrap();
                let index = Path::new(admin.trim()).join("index");
                let original = std::fs::read(&index).unwrap();
                std::fs::write(&index, b"broken").unwrap();
                assert!(target.retry(&fake).is_err());
                assert_eq!(std::fs::read(&index).unwrap(), b"broken");
                std::fs::write(&index, &original).unwrap();

                // A loose object with the right filename but damaged contents
                // passes connectivity-only checks even when the file is clean.
                let oid = git(&wt, &["rev-parse", "HEAD:a.txt"]).unwrap();
                let oid = oid.trim();
                let blob = repo.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
                let bytes = std::fs::read(&blob).unwrap();
                std::fs::remove_file(&blob).unwrap();
                std::fs::write(&blob, b"corrupt").unwrap();
                assert!(target.retry(&fake).is_err());
                assert_eq!(std::fs::read(&blob).unwrap(), b"corrupt");
                assert_eq!(std::fs::read(&index).unwrap(), original);
                std::fs::write(&blob, bytes).unwrap();

                let mut bad_checksum = original.clone();
                *bad_checksum.last_mut().unwrap() ^= 1;
                std::fs::write(&index, &bad_checksum).unwrap();
                assert!(target.retry(&fake).is_err());
                assert_eq!(std::fs::read(&index).unwrap(), bad_checksum);
                std::fs::write(&index, &original).unwrap();

                // Git writes a correctly checksummed index with an absent blob.
                let missing_blob = "1".repeat(pin.len());
                git(&wt, &["update-index", "--cacheinfo", "100644", &missing_blob, "a.txt"]).unwrap();
                let damaged = std::fs::read(&index).unwrap();
                assert!(target.retry(&fake).is_err());
                assert_eq!(std::fs::read(&index).unwrap(), damaged);
                std::fs::write(&index, &original).unwrap();

                let tracked = wt.join("a.txt");
                std::fs::remove_file(&tracked).unwrap();
                std::fs::create_dir(&tracked).unwrap();
                assert!(target.retry(&fake).is_err());
                assert!(tracked.is_dir());
                std::fs::remove_dir(&tracked).unwrap();
                std::os::unix::fs::symlink("keep", &tracked).unwrap();
                assert!(target.retry(&fake).is_err());
                assert!(tracked.is_symlink());
                std::fs::remove_file(&tracked).unwrap();
                assert!(target.retry(&fake).is_err());
                assert_eq!(std::fs::read(&index).unwrap(), original);
                git(&wt, &["read-tree", "--empty"]).unwrap();
                assert!(target.retry(&fake).is_err());
                assert!(!wt.join("a.txt").exists());
                assert_eq!(adds.get(), 1);

                // Only the fixture completes checkout. Legitimate sparse paths,
                // staged edits and dirty files must survive both retries.
                git(&wt, &["read-tree", "HEAD"]).unwrap();
                git(&wt, &["checkout-index", "-a", "-u"]).unwrap();
                std::fs::create_dir(wt.join("excluded")).unwrap();
                std::fs::write(wt.join("excluded/file"), "sparse").unwrap();
                git(&wt, &["add", "excluded"]).unwrap();
                git(&wt, &["commit", "-qm", "work before retry"]).unwrap();
                git(&wt, &["sparse-checkout", "set", "--cone", "included"]).unwrap();
                assert!(!wt.join("excluded/file").exists());
                std::fs::write(wt.join("a.txt"), "staged").unwrap();
                git(&wt, &["add", "a.txt"]).unwrap();
                std::fs::write(wt.join("a.txt"), "dirty").unwrap();
            }
            git(&repo, &["commit", "--allow-empty", "-qm", "base moved"]).unwrap();
            assert!(target.retry(&|_| anyhow::bail!("still offline")).is_err());
            target.retry(&fake).unwrap();
            target.retry(&fake).unwrap();
            assert_eq!(adds.get(), if created { 1 } else { 2 });
            if created {
                assert_eq!(std::fs::read_to_string(wt.join("keep")).unwrap(), "untouched");
            }
            if disconnect == Disconnect::AfterAdd {
                assert_ne!(head_sha(&wt).unwrap(), pin);
                assert!(!wt.join("excluded/file").exists());
                assert_eq!(git(&wt, &["show", ":a.txt"]).unwrap(), "staged");
                assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "dirty");
            } else {
                assert_eq!(head_sha(&wt).unwrap(), pin);
            }
            // A branch substitution must neither be adopted nor removed on retry.
            git(&wt, &["checkout", "-qb", "unrelated"]).unwrap();
            std::fs::write(wt.join("other-work"), "unrelated").unwrap();
            assert!(target.retry(&fake).is_err());
            assert!(target.registered(&fake).is_err());
            assert_eq!(std::fs::read_to_string(wt.join("other-work")).unwrap(), "unrelated");
            assert_eq!(adds.get(), if created { 1 } else { 2 });
        }
    }
}
