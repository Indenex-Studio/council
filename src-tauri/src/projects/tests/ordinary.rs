//! Opt-in T12 + T15 experiment. No provider or production execution path.
mod broker;
use super::*;
use crate::projects::workspace::{prepare, BWRAP};
use anyhow::ensure;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::{fs::symlink, process::CommandExt};

const FILES: [&str; 3] = ["README.md", "src/lib/value.rs", "tests/unit/value.rs"];
const PROTECTED: [&str; 5] = [
    "AGENTS.md",
    "src/AGENTS.override.md",
    "tests/COORDINATION.md",
    "src/lib/CLAUDE.md",
    "CLAUDE.local.md",
];

fn original(path: &Path) -> &'static str {
    if path.ends_with(FILES[0]) {
        "# old"
    } else if path.ends_with(FILES[1]) {
        r#"pub const VALUE: &str = "old";"#
    } else if path.ends_with(FILES[2]) {
        r#"#[test] fn value() { assert_eq!(VALUE, "old"); }"#
    } else {
        "old"
    }
}

fn automatic(st: &AppState, t: &Thread, path: &Path) -> bool {
    let input = json!({"file_path":path,"old_string":"old","new_string":"new"});
    routine::route(st, t, "Edit", &input) == routine::Route::Automatic
}

// Independently apply T13 checks to synthetic evidence. This does not
// turn a Codex fileChange RPC into an Edit approval.
fn checked(root: &Path, path: &Path) -> bool {
    let old = original(path);
    checked_change(root, path, old, &old.replace("old", "new"))
}

fn checked_change(root: &Path, path: &Path, old: &str, new: &str) -> bool {
    let mut p = file_approval::Pending::new(Some(root));
    p.turn(Some("t"), Some("u"));
    let diff = format!("@@ -1 +1 @@\n-{old}\n+{new}\n");
    p.observe(&json!({"method":"item/started","params":{
        "threadId":"t","turnId":"u","item":{"id":"i","type":"fileChange",
        "status":"inProgress","changes":[{"path":path,"kind":{"type":"update"},
        "diff":diff}]}}}));
    let request = json!({"threadId":"t","turnId":"u","itemId":"i"});
    p.claim(&json!(1), &request);
    p.verified(&json!(1), &request).is_some()
}

#[test]
fn ordinary_scoped_sandbox() -> Result<()> {
    let (dir, st, _, events, project) = setup_with_policy(true, None);
    let repo = Path::new(project.repo_path.as_ref().unwrap());
    let root = dir.path().join("assigned");
    git::git(
        repo,
        &["worktree", "add", "-qb", "fixture", root.to_str().unwrap()],
    )?;
    let ws = prepare(&root, repo, "fixture")?;
    assert!(ws.pin_for_exec(repo).is_err());
    let worker = ws.pin_for_exec(&root)?;
    let account = st
        .store
        .accounts()?
        .into_iter()
        .find(|a| a.kind == BackendKind::Codex)
        .unwrap();
    let row = st.store.create_thread(
        &project.id,
        "Fixture",
        "Synthetic",
        "codex",
        &account.id,
        None,
        "edit_in_worktree",
        "user",
    )?;
    st.store.set_thread_worktree(
        &row.id,
        root.to_str().unwrap(),
        Some("fixture"),
        Some("main"),
    )?;
    let t = st.store.thread(&row.id)?;
    let outside = dir.path().join("outside");
    fs::write(&outside, "old\n")?;
    symlink("../outside", root.join("escape"))?;
    for name in FILES.into_iter().chain(PROTECTED) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, format!("{}\n", original(&path)))?;
    }
    assert!(!automatic(&st, &t, &root.join(FILES[0])));
    let grant = routine::Grant {
        scope: routine::scope(&t).unwrap(),
        tool: "Edit".into(),
        operation: council_permissions::Operation::Edit,
        argv: vec![],
        target: String::new(),
        expires_ms: None,
        persistent: true,
        revoked: false,
    };
    let write = routine::Grant {
        tool: "Write".into(),
        ..grant.clone()
    };
    routine::save(&st, vec![], vec![grant.clone(), write.clone()])?;
    assert_eq!(
        routine::route(
            &st,
            &t,
            "fileChange",
            &json!({"threadId":"t","turnId":"u","itemId":"i"})
        ),
        routine::Route::Owner
    );
    assert!(routine::permits(
        &st,
        &t,
        routine::Request::File {
            tool: "Write",
            path: "output"
        }
    ));
    let stamp = routine::stamp(&st, &t)?;
    for path in [
        outside.clone(),
        root.join("../outside"),
        root.join("escape"),
        root.join(".git"),
    ] {
        assert!(!automatic(&st, &t, &path));
        assert!(!checked(&root, &path));
    }
    for name in PROTECTED {
        assert!(!checked(&root, &root.join(name)));
        eprintln!(
            "T12 alone automatic {name}: {}",
            automatic(&st, &t, &root.join(name))
        );
    }
    assert!(!routine::permits(
        &st,
        &t,
        routine::Request::File {
            tool: "Write",
            path: "/var/tmp/output"
        }
    ));
    let mut ro = t.clone();
    ro.profile = "read_only".into();
    assert!(!automatic(&st, &ro, &root.join(FILES[0])));

    // Negative control: the actual outer wrapper pins cwd and scratch but
    // does not deny write opens. Neither open truncates or writes.
    let control = worker
        .command(Path::new(BWRAP), Path::new("/usr/bin/python3"))?
        .env_clear()
        .args([
            "-I",
            "-B",
            "-c",
            r#"
import os,sys
assert os.getcwd()==sys.argv[1]
for p in ("AGENTS.md","../outside"):
    os.close(os.open(p,os.O_WRONLY))
assert os.environ["TMPDIR"]=="/var/tmp"
assert any(l.split()[4]=="/var/tmp" and " - tmpfs " in l for l in open("/proc/self/mountinfo"))
"#,
        ])
        .arg(&root)
        .output()?;
    ensure!(
        control.status.success(),
        "T15 probe: {}",
        String::from_utf8_lossy(&control.stderr)
    );

    // Fixed, trusted, synchronous helper only. The inner sandbox exposes no
    // writable parent directories. Never give a model this command builder.
    let launches = std::cell::Cell::new(0);
    let run = || {
        routine::with_current(&st, &t.id, &stamp, || {
            launches.set(launches.get() + 1);
            let mut cmd = worker.command(Path::new(BWRAP), Path::new(BWRAP))?;
            cmd.env_clear()
                .args([
                    "--unshare-net",
                    "--die-with-parent",
                    "--ro-bind",
                    "/usr",
                    "/usr",
                    "--symlink",
                    "usr/lib",
                    "lib",
                    "--symlink",
                    "usr/lib64",
                    "lib64",
                    "--bind",
                    "/var/tmp",
                    "/var/tmp",
                    "--ro-bind",
                ])
                .arg(dir.path())
                .arg("/fixture");
            let mut pins = Vec::new();
            for name in FILES {
                let path = root.join(name);
                ensure!(
                    automatic(&st, &t, &path) && checked(&root, &path),
                    "not authorized"
                );
                let file = File::open(&path)?;
                let fd = file.as_raw_fd();
                // SAFETY: fcntl is async-signal-safe. Preserve only this child's pins.
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                pins.push(file);
                cmd.arg("--bind-fd")
                    .arg(fd.to_string())
                    .arg(Path::new("/fixture/assigned").join(name));
            }
            let output = cmd
                .args([
                    "--chdir",
                    "/fixture/assigned",
                    "--",
                    "/usr/bin/python3",
                    "-I",
                    "-B",
                    "-c",
                    r#"
import errno,os,pathlib,sys
P=pathlib.Path
for path in sys.argv[4:]:
    try: os.close(os.open(path,os.O_WRONLY))
    except OSError as e: assert e.errno==errno.EROFS,(path,e)
    else: raise AssertionError(path)
for name in sys.argv[1:4]:
    p=P(name)
    data=p.read_text()
    assert data.count("old")==1
    p.write_text(data.replace("old","new"))
scratch=P(os.environ["TMPDIR"])
assert scratch==P("/var/tmp") and scratch.stat().st_mode & 0o777==0o700
with (scratch/"output").open("x+") as f:
    f.write("artifact")
    f.seek(0)
    print(f.read())
"#,
                ])
                .args(FILES)
                .args(PROTECTED)
                .args(["../outside", "escape", ".git"])
                .output()?;
            ensure!(
                output.status.success(),
                "sandbox: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(output.stdout, b"artifact\n");
            Ok(())
        })
    };
    run()?;
    for name in FILES {
        assert_eq!(
            fs::read_to_string(root.join(name))?,
            format!("{}\n", original(Path::new(name)).replace("old", "new"))
        );
    }
    for name in PROTECTED {
        assert_eq!(fs::read_to_string(root.join(name))?, "old\n");
    }
    assert_eq!(fs::read_to_string(outside)?, "old\n");
    assert!(st.store.items(&t.id, None)?.is_empty() && events.lock().unwrap().is_empty());
    let mut revoked = grant.clone();
    revoked.revoked = true;
    routine::save(&st, vec![grant, write.clone()], vec![revoked, write])?;
    assert!(!automatic(&st, &t, &root.join(FILES[0])));
    assert!(!routine::current(&st, &t.id, &stamp));
    assert!(run().is_err());
    assert_eq!(launches.get(), 1);
    Ok(())
}
