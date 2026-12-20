//! Resolve a persisted worker location before building either CLI or sandbox.
use super::workspace::{self, Checkout};
use crate::backends::{BackendKind, LaunchSpec, PermissionProfile};
use crate::devices::{self, DeviceConfig};
use crate::state::AppState;
use crate::store::Thread;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn check_mapping(st: &AppState, thread: &Thread, d: &DeviceConfig, bind: bool) -> Result<()> {
    devices::validate(d)?;
    let repo = devices::repo_on(d, &thread.project_id)?;
    st.store.check_device_mapping(&thread.id, &d.name, &d.host, &repo, bind)
}

/// The data root can itself be an alias (e.g. /home on Fedora). Nothing
/// below that trusted root may redirect a worker into another project.
pub(super) fn local_worktree(st: &AppState, project: &str, branch: &str, stored: &Path) -> Result<PathBuf> {
    workspace::check_branch(branch)?;
    let expected = super::worktree_dir(st, project, branch);
    let suffix = expected.strip_prefix(&st.paths.data)?;
    let cwd = st.paths.data.canonicalize()?.join(suffix);
    workspace::check_path(stored.to_str().context("invalid worker path")?)?;
    ensure!(stored == expected || stored == cwd, "wrong local worktree for this project and branch");
    Ok(cwd)
}

#[derive(Deserialize)]
struct Prepared {
    home: PathBuf,
    checkout: Checkout,
}

fn local_tmp(spec: &mut LaunchSpec) -> Result<()> {
    let tmp = super::worker_tmp(&spec.cwd, spec.checkout.as_ref().map(|c| c.common.as_path()))?;
    let tmp = tmp.to_str().context("invalid worker temp directory")?;
    spec.env_extra = ["TMPDIR", "TMP", "TEMP"].iter().map(|k| (k.to_string(), tmp.to_owned())).collect();
    Ok(())
}

pub(super) async fn prepare(
    st: &AppState, thread: &Thread, repo: Option<&str>, spec: &mut LaunchSpec,
) -> Result<Option<(String, String)>> {
    let raw = thread.worktree_path.as_deref().context("worker has no folder")?;
    let Some(branch) = thread.branch.as_deref() else {
        ensure!(spec.cwd.is_absolute() && spec.cwd.is_dir(), "missing or invalid worker folder");
        if thread.kind == "worker" {
            if spec.cwd == super::scratch_dir(st, &thread.project_id, &thread.id) {
                local_tmp(spec)?;
            } else {
                ensure!(spec.profile == PermissionProfile::ReadOnly, "invalid scratch directory");
            }
        }
        return Ok(None);
    };
    let (checkout, remote) = if let Some((name, path)) = devices::split(raw) {
        let d = devices::get(name)?;
        check_mapping(st, thread, &d, false)?;
        let target = devices::worktree(&d, &thread.project_id, branch, path)?;
        let request = json!({"op":"prepare_worker", "target":target});
        let device = d.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            devices::run_blocking(&device, &request, Duration::from_secs(60))
        }).await?.context("checking the device worktree (both computers need updated Council)")?;
        let Prepared { home, checkout } = serde_json::from_slice(&bytes).context("invalid device workspace")?;
        target.validate(&home, &checkout)?;
        ensure!(devices::get(name)? == d, "device changed during preparation");
        check_mapping(st, thread, &d, true)?;
        (checkout, Some((d.name, target.repo)))
    } else {
        let cwd = local_worktree(st, &thread.project_id, branch, &spec.cwd)?;
        let repo = Path::new(repo.context("worker repository missing")?);
        (workspace::inspect(&cwd, repo, branch)?, None)
    };
    apply(spec, checkout)?;
    if remote.is_none() {
        local_tmp(spec)?;
    }
    Ok(remote)
}

fn apply(spec: &mut LaunchSpec, checkout: Checkout) -> Result<()> {
    checkout.validate(spec.branch.as_deref().context("missing worker branch")?)?;
    spec.cwd = checkout.cwd.clone();
    if spec.account.kind == BackendKind::Codex && spec.profile != PermissionProfile::ReadOnly {
        // Permission profiles need both the shared Git directory and the worktree index.
        spec.writable_roots = vec![checkout.common.clone(), checkout.own.clone()];
    }
    spec.checkout = Some(Box::new(checkout));
    Ok(())
}
