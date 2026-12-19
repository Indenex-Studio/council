//! Translate a persisted worker location into the paths used by both CLI transports.
use super::workspace::{self, Workspace, WORKER_TMP};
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
            workspace::prepare_for(&spec.cwd, Path::new(repo), branch, Some(owner))?
        };
        apply(spec, ws)?;
    } else {
        ensure!(spec.cwd == scratch && scratch.is_absolute() && scratch.symlink_metadata()?.is_dir(), "invalid worker folder");
        workspace::scratch(scratch, Some(owner))?;
    }
    temp_env(spec)?;
    Ok(remote)
}

fn temp_env(spec: &mut LaunchSpec) -> Result<()> {
    let tmp = spec.cwd.join(WORKER_TMP);
    let t = tmp.to_str().context("invalid scratch path")?;
    spec.env_extra = ["TMPDIR", "TMP", "TEMP"].iter().map(|k| (k.to_string(), t.to_owned())).collect();
    Ok(())
}

fn apply(spec: &mut LaunchSpec, ws: Workspace) -> Result<()> {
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
                    repo: "/repo".into(), directories: [(1, 2); 3],
                    cwd: cwd.clone(), common: "/repo/.git".into(),
                    own: "/repo/.git/worktrees/worker".into(), branch: "worker".into(),
                };
                apply(&mut s, serde_json::from_value(json!(ws))?)?;
                temp_env(&mut s)?;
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
                for key in ["TMPDIR", "TMP", "TEMP"] {
                    assert!(request["env_set"].as_array().unwrap().contains(&json!([key,cwd.join(WORKER_TMP)])));
                }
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
                    }
                }
            }
        }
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
            let plan = backends::plan(&spec);
            let source = tmp.join("fixture.rs");
            std::fs::write(&source, r#"#[test] fn output() { std::fs::write(std::env::temp_dir().join("result"), "ok").unwrap(); }"#)?;
            let exe = tmp.join("fixture");
            let env = || plan.env_set.iter().map(|(k,v)| (k,v));
            assert!(std::process::Command::new("rustc").envs(env()).arg("--test").arg(&source).arg("-o").arg(&exe).status()?.success());
            assert!(std::process::Command::new(&exe).envs(env()).output()?.status.success());
            assert_eq!(std::fs::read_to_string(tmp.join("result"))?, "ok");
            std::fs::remove_dir_all(&tmp)?;
        }
        Ok(())
    }
}
