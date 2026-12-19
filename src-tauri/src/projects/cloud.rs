//! Cloud workers: Codex cloud tasks. They run in OpenAI's cloud environment for the repo (its CPU and
//! memory, not this computer's). Private capture and publication are separate.
//!
//! Council starts each task from a small "launcher" clone of the project's GitHub repo, kept on the
//! project's base branch, so the cloud task starts from what's on GitHub (never from an unpushed local
//! branch). Verified with codex-cli 0.178: `codex exec --cloud --json` streams the task;
//! `codex exec resume --cloud <id> <message>` sends a follow-up once the task is idle ("remote thread
//! already has an active turn" while it isn't); the stream can end while the cloud workspace boots
//! ("Cloud stream ended") with the task still running.

use super::{Project, Thread};
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use std::path::{Path,PathBuf};

// A crash can leave a staging directory, never a partially initialized
// launcher at the final path. Ignore abandoned stages and unknown old layouts.
fn stage(dest: &Path, key: &str) -> Result<Option<tempfile::TempDir>> {
    let parent = dest.parent().context("Missing launcher parent")?;
    std::fs::create_dir_all(parent)?;
    anyhow::ensure!(parent.symlink_metadata()?.is_dir(),"Unsafe launcher parent");
    match dest.symlink_metadata() {
        Err(e) if e.kind()==std::io::ErrorKind::NotFound =>
            Ok(Some(tempfile::Builder::new().prefix(".building-").tempdir_in(parent)?)),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            let git = dest.join(".git");
            let marker = git.join("council-owner");
            anyhow::ensure!(meta.is_dir() && git.symlink_metadata()?.is_dir()
                && marker.symlink_metadata()?.is_file() && marker.metadata()?.len()==key.len() as u64
                && std::fs::read(&marker)? == key.as_bytes(),"Unrecognized launcher directory");
            Ok(None)
        }
    }
}

fn install(tmp: tempfile::TempDir, dest: &Path, key: &str) -> Result<()> {
    use std::{ffi::CString,io::Write,os::unix::ffi::OsStrExt};
    let git = tmp.path().join(".git");
    anyhow::ensure!(git.symlink_metadata()?.is_dir(),"Invalid launcher");
    let mut marker = std::fs::File::create_new(git.join("council-owner"))?;
    marker.write_all(key.as_bytes())?;
    marker.sync_all()?;
    let from = CString::new(tmp.path().as_os_str().as_bytes())?;
    let to = CString::new(dest.as_os_str().as_bytes())?;
    // Never replace even an empty directory created during preparation.
    if unsafe { libc::renameat2(libc::AT_FDCWD,from.as_ptr(),libc::AT_FDCWD,to.as_ptr(),libc::RENAME_NOREPLACE) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let _ = tmp.keep();
    std::fs::File::open(dest.parent().unwrap())?.sync_all()?;
    Ok(())
}

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

/// Each thread owns its checkout. No other launch can move HEAD between
/// reading the revision and the CLI opening its working directory.
pub async fn prepare_launcher(st: &AppState, project: &Project, thread: &Thread) -> Result<PathBuf> {
    use crate::mcp::review;
    static PREPARE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = PREPARE.lock().await;
    let repo = project.github_repo.as_deref().context("Cloud workers need a GitHub repo")?;
    crate::github::check_repo(repo)?;
    let base = thread.base.as_deref().context("Missing cloud launch branch")?;
    let expected = review::expected(&st.paths.data,thread,repo)?;
    let dest = review::launcher(&st.paths.data,&project.id,&thread.id);
    let key = review::launcher_key(&st.paths.data,&project.id,&thread.id)?;
    let tmp = stage(&dest,&key)?;
    let dir = tmp.as_ref().map(|t|t.path().to_owned()).unwrap_or_else(||dest.clone());
    let url = format!("https://github.com/{repo}.git");
    let helper = gh_helper(st)?;
    let run = |args: Vec<String>, cwd: Option<PathBuf>| async move {
        let mut c = tokio::process::Command::new("git");
        if let Some(d) = cwd { c.current_dir(d); }
        let out = c.args(args).env("GIT_TERMINAL_PROMPT","0").env("GIT_NO_LAZY_FETCH","1")
            .stdin(std::process::Stdio::null()).kill_on_drop(true).output().await?;
        if !out.status.success() {
            bail!("Cloud launcher preparation failed: {}",String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    };
    if tmp.is_some() {
        if expected.is_some() {
            // The launch branch may have been renamed or removed. Bootstrap
            // without resolving any remote ref, then fetch only the pinned OID.
            for args in historical_init(&url) {
                run(args,Some(dir.clone())).await?;
            }
        } else {
            run(vec!["-c".into(),"credential.helper=".into(),"-c".into(),helper.clone(),
                "clone".into(),"--quiet".into(),"--depth=1".into(),"--sparse".into(),
                "--branch".into(),base.into(),"--".into(),url.clone(),dir.to_string_lossy().into_owned()],None).await?;
        }
    }
    review::check_origin(&dir,&url)?;
    if let Some(oid) = expected.as_deref() {
        if !review::complete_tree(&dir,&oid)? {
            run(historical_fetch(&helper,&url,oid),Some(dir.clone())).await
                .with_context(||format!("Cannot retrieve original base {oid} from {repo}. Capture protected. Restore the exact commit at the source before retrying."))?;
            anyhow::ensure!(review::complete_tree(&dir,&oid)?,
                "Historical objects unavailable for {oid}. Capture remains protected");
        }
        if review::revision(&dir).ok().as_deref() != Some(oid) {
            run(historical_checkout(base,oid),Some(dir.clone())).await?;
            anyhow::ensure!(review::revision(&dir)? == oid, "Historical checkout changed");
        }
    }
    let oid = review::revision(&dir)?;
    if let Some(tmp) = tmp { install(tmp,&dest,&key)?; }
    if expected.is_none() {
        review::record_pin(&st.paths.data,thread,repo,&oid,false)?;
    }
    Ok(dest)
}

fn historical_init(url: &str) -> [Vec<String>;2] {
    [vec!["init".into(),"--quiet".into(),"--template=".into()],
     vec!["remote".into(),"add".into(),"origin".into(),url.into()]]
}

fn historical_checkout(base: &str, oid: &str) -> Vec<String> {
    vec!["-c".into(),"core.hooksPath=/dev/null".into(),"checkout".into(),
        "--quiet".into(),"-B".into(),base.into(),oid.into(),"--".into()]
}

pub(crate) fn historical_fetch(helper: &str, url: &str, oid: &str) -> Vec<String> {
    vec!["-c".into(),"credential.helper=".into(),"-c".into(),helper.into(),
        "-c".into(),"core.hooksPath=/dev/null".into(),"fetch".into(),"--quiet".into(),
        "--depth=1".into(),"--refetch".into(),"--no-filter".into(),"--no-tags".into(),
        "--no-recurse-submodules".into(),"--no-write-fetch-head".into(),"--".into(),url.into(),oid.into()]
}

/// What a cloud worker is told (its first message, before the task).
pub fn brief(project: &Project, thread: &Thread, rules: &str) -> String {
    let base = thread.base.clone().unwrap_or_else(|| "main".into());
    let branch = thread.branch.clone().unwrap_or_default();
    let mut s = format!("You are a cloud worker for Council on the project \"{}\", running in your cloud environment's checkout of the repository.\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    s.push_str(&format!(
        "\nHow to work:\n- Start from `{base}`. Do all your work on a new branch named exactly `{branch}`.\n- Commit locally and run the project's builds and tests. Keep work private. Do not push checkpoints. Only publish the assigned branch on a separate explicit owner instruction. A private or no-push task must stay unpublished.\n- Never open a PR, merge, force-push or push other branches.\n- Follow the repository's own rules (AGENTS.md, CLAUDE.md or COORDINATION.md) if it has them.\n"
    ));
    s.push_str(crate::mcp::cloud_files::GUIDE);
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    s.push_str("- If you need a decision from the user, ask one short question and stop.\n- Finish with a short summary of your work, checks, branch, last commit and publication status.\n\nTask:\n");
    s.push_str(&thread.task);
    s
}

/// The branch's latest commit on GitHub (None if it isn't there yet).
pub async fn remote_head(st: &AppState, project: &Project, thread: &Thread) -> Result<Option<String>> {
    let repo = project.github_repo.clone().context("No GitHub repo")?;
    let branch = thread.branch.clone().context("No branch")?;
    crate::github::branch_head(st, &repo, &branch).await
}

pub fn check_cloud_ok(project: &Project) -> Result<()> {
    if project.github_repo.is_none() {
        bail!("Cloud workers need the project's GitHub repo (Project → Settings)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_init_never_adopts_unknown_directories() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dest = root.path().join("launcher");
        let lost = stage(&dest,"key")?.unwrap();
        std::fs::create_dir(lost.path().join(".git"))?; // no origin yet
        let retry = stage(&dest,"key")?.unwrap();
        assert_ne!(lost.path(),retry.path());
        std::fs::create_dir(retry.path().join(".git"))?;
        install(retry,&dest,"key")?;
        assert!(stage(&dest,"key")?.is_none());
        assert!(stage(&dest,"another").is_err());
        let unknown = root.path().join("unknown");
        std::fs::create_dir(&unknown)?;
        assert!(install(lost,&unknown,"key").is_err());
        std::fs::create_dir(unknown.join(".git"))?;
        assert!(stage(&unknown,"key").is_err());
        assert!(!unknown.join(".git/council-owner").exists());
        Ok(())
    }
    use crate::mcp::review;

    #[test]
    fn missing_launcher_recovers_pinned_commit_after_branch_rename() -> Result<()> {
        let root = tempfile::tempdir()?;
        let remote = root.path().join("source");
        let local = root.path().join("restored");
        std::fs::create_dir(&remote)?;
        std::fs::create_dir(&local)?;
        let git = |dir: &std::path::Path, args: &[String]| -> Result<()> {
            let out = std::process::Command::new("git").current_dir(dir)
                .env_clear().env("PATH",std::env::var_os("PATH").unwrap())
                .env("GIT_CONFIG_NOSYSTEM","1").env("GIT_ALLOW_PROTOCOL","file")
                .args(["-c","core.hooksPath=/dev/null","-c","user.name=Indenex",
                    "-c","user.email=15364122+Indenex@users.noreply.github.com"])
                .args(args).output()?;
            anyhow::ensure!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
            Ok(())
        };
        git(&remote,&["init".into(),"-b".into(),"original".into()])?;
        std::fs::write(remote.join("base"),b"historical")?;
        git(&remote,&["add".into(),"base".into()])?;
        git(&remote,&["commit".into(),"-qm".into(),"pinned".into()])?;
        let pin = review::revision(&remote)?;
        git(&remote,&["branch".into(),"-m".into(),"renamed".into()])?;
        std::fs::write(remote.join("base"),b"later")?;
        git(&remote,&["commit".into(),"-qam".into(),"advanced".into()])?;
        assert_ne!(review::revision(&remote)?,pin);
        let url = format!("file://{}",remote.display());
        for args in historical_init(&url) { git(&local,&args)?; }
        review::check_origin(&local,&url)?;
        assert!(!review::complete_tree(&local,&pin)?);
        git(&local,&historical_fetch("credential.helper=",&url,&pin))?;
        assert!(review::complete_tree(&local,&pin)?);
        git(&local,&historical_checkout("original",&pin))?;
        assert_eq!(review::revision(&local)?,pin);
        assert_eq!(std::fs::read(local.join("base"))?,b"historical");
        Ok(())
    }
}
