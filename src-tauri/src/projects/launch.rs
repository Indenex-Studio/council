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
    let cwd = local_dir(st, &expected)?;
    workspace::check_path(stored.to_str().context("invalid worker path")?)?;
    ensure!(stored == expected || stored == cwd, "wrong local worktree for this project and branch");
    Ok(cwd)
}

pub(super) fn local_dir(st: &AppState, expected: &Path) -> Result<PathBuf> {
    let suffix = expected.strip_prefix(&st.paths.data)?;
    let cwd = st.paths.data.canonicalize()?.join(suffix);
    workspace::check_path(cwd.to_str().context("invalid worker path")?)?;
    Ok(cwd)
}

#[derive(Deserialize)]
struct Prepared {
    home: PathBuf,
    checkout: Checkout,
}

fn local_tmp(spec: &mut LaunchSpec) -> Result<()> {
    let tmp = super::worker_tmp(&spec.cwd, spec.checkout.as_ref().map(|c| c.common.as_path()))?;
    if spec.profile != PermissionProfile::ReadOnly {
        super::worker_tests(&tmp)?;
    }
    let tmp = tmp.to_str().context("invalid worker temp directory")?;
    spec.env_extra = ["TMPDIR", "TMP", "TEMP"].iter().map(|k| (k.to_string(), tmp.to_owned())).collect();
    Ok(())
}

pub(super) async fn prepare(
    st: &AppState, thread: &Thread, repo: Option<&str>, spec: &mut LaunchSpec,
) -> Result<Option<(DeviceConfig, String)>> {
    let raw = thread.worktree_path.as_deref().context("worker has no folder")?;
    let Some(branch) = thread.branch.as_deref() else {
        if thread.kind == "worker" {
            let scratch = super::scratch_dir(st, &thread.project_id, &thread.id);
            ensure!(spec.cwd == scratch, "invalid scratch directory for this worker");
            spec.cwd = local_dir(st, &scratch)?;
            local_tmp(spec)?;
        } else {
            ensure!(spec.cwd.is_absolute() && spec.cwd.is_dir(), "missing or invalid seat folder");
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
        (checkout, Some((d, target.repo)))
    } else {
        let cwd = local_worktree(st, &thread.project_id, branch, &spec.cwd)?;
        let repo = Path::new(repo.context("worker repository missing")?);
        super::worktree_cleanup::restore(st, thread, repo, &cwd)?;
        (workspace::inspect_local(&cwd, repo, branch)?, None)
    };
    apply(spec, checkout)?;
    if remote.is_none() {
        local_tmp(spec)?;
    }
    Ok(remote)
}

// Use the same verified checkout, executable lookup and account environment as
// remote_plan. The node pins and rechecks the checkout before starting Codex.
fn feature_request(spec: &LaunchSpec) -> Result<serde_json::Value> {
    let checkout = spec.checkout.as_deref().context("Device probe requires a checkout")?;
    ensure!(checkout.local_project.is_none() && checkout.cwd == spec.cwd, "Device checkout changed");
    let mut req = json!({
        "op": "run_worker", "program": "codex", "args": ["features", "list"],
        "checkout": checkout, "cwd": spec.cwd,
        "env_remove": ["CODEX_HOME", "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"]
    });
    if let Some(folder) = devices::account_folder(&spec.account).filter(|_| spec.account.kind == crate::backends::BackendKind::Codex) {
        req["env_remove"] = json!(["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"]);
        req["env_set"] = json!([["CODEX_HOME", folder]]);
    }
    Ok(req)
}

pub(super) async fn device_codex_features(spec: &LaunchSpec, device: &DeviceConfig) -> Result<String> {
    let request = feature_request(spec)?;
    let device = device.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        devices::run_blocking(&device, &request, Duration::from_secs(15))
    }).await?.map_err(|_| anyhow::anyhow!("Cannot inspect Codex features on the selected device"))?;
    Ok(String::from_utf8(bytes)?)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::{self, codex, Account, InputMode, RemoteTarget, Role};
    use serde_json::Value;

    fn worker(kind: BackendKind, profile: PermissionProfile, raw: &str) -> LaunchSpec {
        let account = Account { id: "fixture".into(), kind, name: "Fixture".into(), folder: None };
        let mut spec = LaunchSpec::chat_seat("fake".into(), account, raw.into());
        spec.input = InputMode::Streaming;
        spec.role = Role::Worker;
        spec.profile = profile;
        spec
    }

    #[test]
    fn device_feature_probe_uses_remote_checkout_only() -> Result<()> {
        let mut spec = worker(BackendKind::Codex, PermissionProfile::ReadOnly, "/device/work");
        spec.program = "/missing/local-cli".into();
        spec.account.folder = Some("/private/local-account".into());
        assert!(feature_request(&spec).is_err());
        let checkout = Checkout {
            cwd: spec.cwd.clone(), repo: "/device/repo".into(), common: "/device/repo/.git".into(),
            own: "/device/repo/.git/worktrees/work".into(), branch: "codex/task".into(),
            directories: [(1, 2); 3], local_project: None,
        };
        spec.checkout = Some(Box::new(checkout.clone()));
        let req = feature_request(&spec)?;
        assert_eq!(req["op"], "run_worker");
        assert_eq!(req["program"], "codex");
        assert_eq!(req["args"], json!(["features", "list"]));
        assert_eq!(req["checkout"], json!(checkout));
        assert_eq!(req["cwd"], json!(checkout.cwd));
        assert!(req["env_remove"].as_array().unwrap().contains(&json!("CODEX_HOME")));
        assert!(!req.to_string().contains("local-"));
        spec.cwd = "/another/path".into();
        assert!(feature_request(&spec).is_err());
        Ok(())
    }

    #[test]
    fn remote_start_and_resume_use_one_cwd_and_original_profile() -> Result<()> {
        let home = Path::new("/home/Linux Laptop");
        let branch = "codex/task";
        let relative = workspace::device_dir("demo", branch)?;
        let cwd = workspace::target_path(&relative, home)?;
        let repo = home.join("Repo With Spaces");
        let checkout = Checkout {
            common: repo.join(".git"), own: repo.join(".git/worktrees/codex-task"),
            repo: repo.clone(), cwd: cwd.clone(), branch: branch.into(), directories: [(1, 2); 3],
            local_project: None,
        };
        for path in [relative.as_str(), cwd.to_str().unwrap()] {
            let raw = devices::remote_path("laptop", path);
            // The old spec used this relative locator for both Codex RPCs.
            assert_ne!(cwd.join(&raw), cwd);
            assert_eq!(cwd.join(&raw).to_str().unwrap().matches("device-worktrees/demo/codex-task").count(), 2);
            let device = DeviceConfig {
                name: "laptop".into(), host: "laptop".into(),
                repos: [("demo".into(), "~/Repo With Spaces/".into())].into(), ..Default::default()
            };
            let target = devices::worktree(&device, "demo", branch, path)?;
            target.validate(home, &checkout)?;
            let mut wrong = checkout.clone();
            wrong.common = home.join("Repo With Spaces-extra/.git");
            wrong.own = wrong.common.join("worktrees/codex-task");
            assert!(target.validate(home, &wrong).is_err());
            for kind in [BackendKind::Codex, BackendKind::Claude] {
                for profile in [PermissionProfile::ReadOnly, PermissionProfile::EditInWorktree, PermissionProfile::EditAndPush] {
                    let mut spec = worker(kind, profile, &raw);
                    spec.branch = Some(branch.into());
                    apply(&mut spec, serde_json::from_value(json!(checkout))?)?;
                    spec.remote = Some(RemoteTarget { device: device.clone(), forwards: vec![], verified: false });
                    assert_eq!(spec.profile, profile);
                    for resume in [false, true] {
                        spec.resume = resume.then(|| "saved".into());
                        let req: Value = serde_json::from_str(&backends::plan(&spec).preamble.unwrap())?;
                        assert_eq!(req["cwd"], json!(cwd));
                        assert_eq!(req["checkout"], json!(checkout));
                        assert_eq!(req["op"], "run_worker");
                        assert!(req["env_remove"].as_array().unwrap().contains(&json!("GIT_DIR")));
                        assert!(!req.to_string().contains("@laptop:"));
                        assert!(!req.to_string().contains(".council-tmp"));
                        if kind == BackendKind::Claude {
                            let args: Vec<String> = serde_json::from_value(req["args"].clone())?;
                            assert_eq!(args.windows(2).any(|w| w == ["--resume", "saved"]), resume);
                            assert!(args.windows(2).any(|w| w == ["--permission-mode", "default"]));
                            assert!(args.windows(2).any(|w| w == ["--permission-prompts", "host"]));
                            assert!(!args.iter().any(|a| a == "--add-dir"));
                            assert!(spec.writable_roots.is_empty());
                            continue;
                        }
                        let params = if resume {
                            codex::thread_resume_params(&spec, "saved")
                        } else {
                            codex::thread_start_params(&spec)
                        };
                        assert_eq!(params["cwd"], req["cwd"]);
                        assert_eq!(cwd.join(params["cwd"].as_str().unwrap()), cwd);
                        assert_eq!(params["approvalPolicy"], "on-request");
                        let p = &params["config"]["permissions"]["council"];
                        assert_eq!(p["network"]["enabled"], false);
                        let mut fs = json!({":slash_tmp": "deny", ":tmpdir": "deny"});
                        if profile == PermissionProfile::ReadOnly {
                            assert_eq!(p["extends"], ":read-only");
                        } else {
                            assert_eq!(p["extends"], ":workspace");
                            fs[checkout.common.to_str().unwrap()] = json!("write");
                            fs[checkout.own.to_str().unwrap()] = json!("write");
                        }
                        assert_eq!(p["filesystem"], fs);
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn linked_project_launch_uses_the_workers_own_git_directory() -> Result<()> {
        let (home, main, project) = workspace::tests::fixture()?;
        let worker_dir = home.path().join("second worker");
        super::super::git::add_worktree(&project, &worker_dir, "test/second", "test/topic")?;
        let checkout = workspace::inspect_local(&worker_dir, &project, "test/second")?;
        checkout.recheck()?;
        assert_eq!(checkout.repo, project);
        assert_eq!(checkout.common, main.join(".git"));
        let own = workspace::git(&worker_dir, &["rev-parse", "--absolute-git-dir"])?;
        let mut spec = worker(BackendKind::Codex, PermissionProfile::EditInWorktree, worker_dir.to_str().unwrap());
        spec.branch = Some("test/second".into());
        apply(&mut spec, checkout)?;
        assert_eq!(spec.cwd, worker_dir);
        assert_eq!(spec.writable_roots, vec![main.join(".git"), PathBuf::from(own)]);
        Ok(())
    }

    #[test]
    fn local_paths_with_spaces_keep_local_git_and_scratch_roots() -> Result<()> {
        let (_home, repo, cwd) = workspace::tests::fixture()?;
        let tests = cwd.join(super::super::WORKER_TMP).join(super::super::WORKER_TESTS);
        let mut reader = worker(BackendKind::Claude, PermissionProfile::ReadOnly, cwd.to_str().unwrap());
        local_tmp(&mut reader)?;
        assert!(!tests.exists(), "read-only workers get no test folder");
        for kind in [BackendKind::Codex, BackendKind::Claude] {
            let mut spec = worker(kind, PermissionProfile::EditInWorktree, cwd.to_str().unwrap());
            spec.branch = Some("test/topic".into());
            let checkout = workspace::inspect_local(&cwd, &repo, "test/topic")?;
            apply(&mut spec, checkout.clone())?;
            local_tmp(&mut spec)?;
            assert!(tests.is_dir());
            let plan = backends::plan(&spec);
            assert!(plan.preamble.is_none());
            assert_eq!(plan.cwd, cwd);
            let tmp = cwd.join(super::super::WORKER_TMP);
            assert!(plan.env_set.contains(&("TMPDIR".into(), tmp.to_str().unwrap().into())));
            if kind == BackendKind::Codex {
                assert_eq!(spec.writable_roots, vec![checkout.common, checkout.own]);
                for params in [codex::thread_start_params(&spec), codex::thread_resume_params(&spec, "saved")] {
                    assert_eq!(params["cwd"], json!(cwd));
                    assert_eq!(params["config"]["permissions"]["council"]["filesystem"][":slash_tmp"], "deny");
                }
            }
        }
        Ok(())
    }
}
