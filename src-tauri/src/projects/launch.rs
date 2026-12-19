//! Translate a persisted worker location into the paths used by both CLI transports.
use super::workspace::{self, LocalWorkspace, Workspace};
use crate::backends::{BackendKind, LaunchSpec, PermissionProfile};
use crate::devices::{self, DeviceConfig};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

pub(super) async fn prepare(
    spec: &mut LaunchSpec,
    project: &str,
    repo: Option<&str>,
    scratch: &Path,
    owner: &str,
) -> Result<Option<(DeviceConfig, Workspace)>> {
    let raw = spec.cwd.to_str().context("invalid worker path")?;
    let mut remote = None;
    if let Some(branch) = &spec.branch {
        let ws = if let Some((name, path)) = devices::split(raw) {
            workspace::check_path(path)?;
            let d = devices::get(name)?;
            devices::validate(&d)?;
            let repo = devices::repo_on(&d, project)?;
            let request = json!({"op":"prepare_worker", "cwd":path, "repo":repo, "branch":branch});
            let device = d.clone();
            let bytes = tokio::task::spawn_blocking(move || {
                devices::run_blocking(&d, &request, Duration::from_secs(60))
            }).await??;
            let ws: Workspace = serde_json::from_slice(&bytes).context("invalid worker workspace from device")?;
            remote = Some((device, ws.clone()));
            ws
        } else {
            let repo = repo.context("worker repository missing")?;
            let ws = workspace::prepare_for(&spec.cwd, Path::new(repo), branch, Some(owner))?;
            spec.local_workspace = Some(LocalWorkspace::Checkout(Box::new(ws.clone())));
            ws
        };
        apply(spec, ws)?;
    } else {
        ensure!(spec.cwd == scratch && scratch.is_absolute() && scratch.symlink_metadata()?.is_dir(), "invalid worker folder");
        spec.local_workspace = Some(LocalWorkspace::folder(scratch, owner)?);
    }
    Ok(remote)
}

fn apply(spec: &mut LaunchSpec, ws: Workspace) -> Result<()> {
    let ws = ws.checkout;
    ws.validate(spec.branch.as_deref().context("missing worker branch")?)?;
    spec.cwd = ws.cwd;
    if spec.account.kind == BackendKind::Codex && spec.profile != PermissionProfile::ReadOnly {
        spec.writable_roots = vec![ws.common, ws.own];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::workspace::WORKER_TMP;
    mod scratch_probe {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/scratch_probe.rs"));
    }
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
    fn remote_start_and_resume_use_one_cwd_and_original_profile() -> Result<()> {
        let raw = "@laptop:~/work";
        let (device, path) = devices::split(raw).unwrap();
        let cwd = workspace::target_path(path, Path::new("/device/home"))?;
        for kind in [BackendKind::Codex, BackendKind::Claude] {
            for profile in [PermissionProfile::ReadOnly, PermissionProfile::EditInWorktree, PermissionProfile::EditAndPush] {
                let mut s = worker(kind, profile, raw);
                s.branch = Some("worker".into());
                let ws = Workspace {
                    checkout: workspace::Checkout {
                        repo: "/repo".into(), directories: [(1, 2); 3],
                        cwd: cwd.clone(), common: "/repo/.git".into(),
                        own: "/repo/.git/worktrees/worker".into(), branch: "worker".into(),
                    },
                    scratch_id: (3, 4),
                };
                apply(&mut s, serde_json::from_value(json!(ws))?)?;
                s.remote = Some(RemoteTarget {
                    workspace: ws.clone(),
                    device: DeviceConfig { name: device.into(), host: device.into(), ..Default::default() },
                    forwards: vec![],
                });
                assert_eq!(s.profile, profile);
                let request: Value = serde_json::from_str(&backends::plan(&s).preamble.unwrap())?;
                assert_eq!(request["cwd"], json!(cwd));
                assert_eq!(request["workspace"], json!(ws));
                assert!(request["env_remove"].as_array().unwrap().contains(&json!("GIT_DIR")));
                assert!(!request.to_string().contains("@laptop:"));
                assert_eq!(request["op"], "run_worker");
                assert!(!request.to_string().contains(".council-tmp"));
                if kind == BackendKind::Codex {
                    for params in [codex::thread_start_params(&s), codex::thread_resume_params(&s, "saved")] {
                        assert_eq!(params["cwd"], request["cwd"]);
                        let p = &params["config"]["permissions"]["council"];
                        if profile == PermissionProfile::ReadOnly {
                            assert_eq!(p["extends"], ":read-only");
                            assert!(!p["filesystem"].as_object().unwrap().values().any(|v| v == "write"));
                        } else {
                            assert_eq!(p["extends"], ":workspace");
                            assert_eq!(p["filesystem"]["/repo/.git/worktrees/worker"], "write");
                            assert_eq!(p["filesystem"]["/repo/.git"], "write");
                        }
                        assert_eq!(p["filesystem"][":slash_tmp"], "deny");
                        assert!(p["filesystem"].get(":tmpdir").is_none());
                    }
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn local_spawn_rechecks_branch_and_directory_for_both_backends() -> Result<()> {
        use crate::projects::git::git;
        use std::fs;
        for kind in [BackendKind::Claude, BackendKind::Codex] {
            let (home, repo, cwd) = workspace::tests::fixture()?;
            let mut spec = worker(kind, PermissionProfile::ReadOnly, cwd.to_str().unwrap());
            spec.program = "/bin/pwd".into();
            spec.branch = Some("test/topic".into());
            prepare(&mut spec, "fixture", repo.to_str(), home.path(), "worker").await?;
            let mut plan = backends::plan(&spec);
            plan.args.clear();
            let result = plan.spawn_piped().await?.wait_with_output().await?;
            assert!(result.status.success());
            assert_eq!(String::from_utf8(result.stdout)?.trim(), cwd.to_str().unwrap());

            git(&cwd, &["switch", "-qc", "other"])?;
            assert!(plan.spawn_piped().await.unwrap_err().to_string().contains("wrong branch"));
            git(&cwd, &["switch", "-q", "test/topic"])?;
            let original = home.path().join("original");
            fs::rename(&cwd, &original)?;
            fs::create_dir(&cwd)?;
            fs::copy(original.join(".git"), cwd.join(".git"))?;
            workspace::scratch(&cwd, None)?;
            // Worker retries build another plan from the same spec.
            let mut retry = backends::plan(&spec);
            retry.args.clear();
            assert!(retry.spawn_piped().await.unwrap_err().to_string().contains("replaced"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn local_worker_and_child_keep_original_scratch_after_launch() -> Result<()> {
        let (home, repo, cwd) = workspace::tests::fixture()?;
        let mut spec = worker(BackendKind::Claude, PermissionProfile::EditInWorktree, cwd.to_str().unwrap());
        spec.program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/fake_scratch_worker.py").into();
        spec.branch = Some("test/topic".into());
        prepare(&mut spec, "fixture", repo.to_str(), home.path(), "worker").await?;
        let mut plan = backends::plan(&spec);
        plan.args.clear();
        let child = plan.spawn_piped().await?;
        scratch_probe::replace_after_launch(child, &cwd.join(WORKER_TMP), &home.path().join("previous")).await;
        Ok(())
    }

    #[tokio::test]
    async fn local_spawn_and_rebuilt_plans_reject_private_scratch_substitution() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        for checkout in [true, false] {
            let (home, repo, worktree) = workspace::tests::fixture()?;
            let cwd = if checkout { worktree } else { home.path().join("folder") };
            if !checkout { std::fs::create_dir(&cwd)?; }
            let mut spec = worker(BackendKind::Claude, PermissionProfile::ReadOnly, cwd.to_str().unwrap());
            spec.program = "/bin/true".into();
            spec.branch = checkout.then(|| "test/topic".into());
            prepare(&mut spec, "fixture", repo.to_str(), &cwd, "worker").await?;
            let plan = backends::plan(&spec);
            let tmp = cwd.join(WORKER_TMP);
            std::fs::rename(&tmp, home.path().join("previous"))?;
            std::fs::create_dir(&tmp)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
            for attempt in [plan, backends::plan(&spec)] {
                let error = attempt.spawn_piped().await.unwrap_err();
                assert!(error.to_string().contains("scratch was replaced"), "{error}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn busy_retry_rejects_private_scratch_substitution() -> Result<()> {
        let (home, repo, cwd) = workspace::tests::fixture()?;
        let mut spec = worker(BackendKind::Codex, PermissionProfile::EditInWorktree, cwd.to_str().unwrap());
        spec.branch = Some("test/topic".into());
        let busy = home.path().join("busy");
        std::fs::copy(workspace::BWRAP, &busy)?;
        let writer = std::fs::OpenOptions::new().write(true).open(&busy)?;
        prepare(&mut spec, "fixture", repo.to_str(), home.path(), "worker").await?;
        let plan = backends::plan(&spec);
        let (result, changed) = tokio::join!(biased;
            plan.spawn_with_bwrap(&busy),
            async {
                std::fs::rename(cwd.join(WORKER_TMP), home.path().join("previous"))?;
                let changed = workspace::scratch(&cwd, None);
                drop(writer);
                changed
            }
        );
        changed?;
        assert!(result.unwrap_err().to_string().contains("scratch was replaced"));
        Ok(())
    }

    #[tokio::test]
    async fn local_busy_executable_retry_rechecks_branch() -> Result<()> {
        let (home, repo, cwd) = workspace::tests::fixture()?;
        let mut spec = worker(BackendKind::Codex, PermissionProfile::EditInWorktree, cwd.to_str().unwrap());
        spec.branch = Some("test/topic".into());
        let busy = home.path().join("busy");
        std::fs::copy(workspace::BWRAP, &busy)?;
        let writer = std::fs::OpenOptions::new().write(true).open(&busy)?;
        prepare(&mut spec, "fixture", repo.to_str(), home.path(), "worker").await?;
        let mut plan = backends::plan(&spec);
        plan.args.clear();
        // Poll spawn first. Its first yield is the ETXTBSY sleep while the writer is open.
        let (result, switched) = tokio::join!(biased;
            plan.spawn_with_bwrap(&busy),
            async {
                let switched = crate::projects::git::git(&cwd, &["switch", "-qc", "other"]);
                drop(writer);
                switched
            }
        );
        switched?;
        assert!(result.unwrap_err().to_string().contains("wrong branch"));
        Ok(())
    }

    #[tokio::test]
    async fn local_folder_only_spawn_refuses_replacement() -> Result<()> {
        let home = tempfile::tempdir()?;
        let cwd = home.path().join("folder");
        std::fs::create_dir(&cwd)?;
        let mut spec = worker(BackendKind::Claude, PermissionProfile::ReadOnly, cwd.to_str().unwrap());
        spec.program = "/bin/true".into();
        prepare(&mut spec, "fixture", None, &cwd, "worker").await?;
        std::fs::rename(&cwd, home.path().join("original"))?;
        std::fs::create_dir(&cwd)?;
        workspace::scratch(&cwd, None)?;
        assert!(backends::plan(&spec).spawn_piped().await.unwrap_err().to_string().contains("replaced"));
        Ok(())
    }

    #[tokio::test]
    async fn restarted_worker_can_compile_and_run_tests_in_scratch() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let cwd = folder.path();
        let tmp = cwd.join(WORKER_TMP);
        for _ in 0..2 {
            let mut spec = worker(BackendKind::Codex, PermissionProfile::EditInWorktree, cwd.to_str().unwrap());
            prepare(&mut spec, "fixture", None, cwd, "worker").await?;
            let mut plan = backends::plan(&spec);
            let source = tmp.join("fixture.rs");
            std::fs::write(&source, r#"#[test] fn output() { std::fs::write(std::env::temp_dir().join("result"), "ok").unwrap(); }"#)?;
            let exe = tmp.join("fixture");
            plan.program = "rustc".into();
            plan.args = vec!["--test".into(), source.into_os_string(), "-o".into(), exe.clone().into_os_string()];
            let compiled = plan.spawn_piped().await?.wait_with_output().await?;
            assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
            plan.program = exe;
            plan.args.clear();
            let ran = plan.spawn_piped().await?.wait_with_output().await?;
            assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
            assert_eq!(std::fs::read_to_string(tmp.join("result"))?, "ok");
            std::fs::remove_dir_all(&tmp)?;
        }
        Ok(())
    }
}
