//! Per-launch Linux scratch, released by the kernel with the last namespace
//! user. No checkout path is opened, validated or walked for cleanup.
use crate::backends::{LaunchSpec, Role};
use std::{io, path::Path, ptr};
use tokio::process::Command;

pub(super) const TMP: &str = "/var/tmp";

pub(super) fn local(spec: &LaunchSpec) -> bool {
    spec.role == Role::Worker && spec.remote.is_none()
}

// Keep the CLI as the process-group leader. A supervising wrapper retaining
// stdin/stdout would mask EOF and defeat cancellation and delivery accounting.
pub(super) fn configure(cmd: &mut Command, spec: &LaunchSpec) -> io::Result<()> {
    if !local(spec) {
        return Ok(());
    }
    let tmp = Path::new(TMP);
    if !tmp.is_dir()
        || tmp.canonicalize()? != tmp
        || spec.cwd.canonicalize()?.starts_with(tmp)
        || spec.program.canonicalize()?.starts_with(tmp)
    {
        return Err(io::Error::other(
            "Worker scratch needs a separate /var/tmp mount point",
        ));
    }
    if let Some(folder) = &spec.account.folder {
        // Check the configured path and its target before every discovery
        // probe and spawn attempt. Never fall back to an empty account in
        // the private mount. Only resolve directory metadata, not contents.
        let resolved = folder
            .canonicalize()
            .map_err(|_| io::Error::other("Cannot resolve configured worker account directory"))?;
        if !folder.is_absolute() || !resolved.is_dir() {
            return Err(io::Error::other(
                "Invalid configured worker account directory",
            ));
        }
        if folder.starts_with(tmp) || resolved.starts_with(tmp) {
            return Err(io::Error::other(
                "Private worker scratch would hide the configured account directory under /var/tmp",
            ));
        }
        // Do not ask the CLI to follow the alias again after mounting.
        cmd.env(spec.account.kind.account_env(), resolved);
    }
    for key in ["TMPDIR", "TMP", "TEMP"] {
        cmd.env(key, TMP);
    }
    // SAFETY: identity is read in the parent. Only map this unprivileged
    // identity to itself, never to namespace root.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    if uid == 0 {
        return Err(io::Error::other(
            "Private worker scratch requires a non-root user",
        ));
    }
    let users = format!("{uid} {uid} 1\n");
    let groups = format!("{gid} {gid} 1\n");
    // SAFETY: precompute all data before fork. In the child only use Linux
    // syscalls and errno, without allocation, locks or runtime services.
    // Unshare before any mount, make propagation private, then exec drops
    // the namespace capabilities of the non-root user. Fail closed on error.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0
            {
                return Err(io::Error::last_os_error());
            }
            for (file, data) in [
                (c"/proc/self/setgroups", "deny"),
                (c"/proc/self/uid_map", users.as_str()),
                (c"/proc/self/gid_map", groups.as_str()),
            ] {
                let fd = libc::open(file.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                let n = libc::write(fd, data.as_ptr().cast(), data.len());
                if n != data.len() as isize {
                    // A failed pre_exec terminates the child and closes the fd.
                    return Err(if n < 0 {
                        io::Error::last_os_error()
                    } else {
                        io::Error::from_raw_os_error(libc::EIO)
                    });
                }
                libc::close(fd);
            }
            if libc::mount(
                ptr::null(),
                c"/".as_ptr(),
                ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                ptr::null(),
            ) != 0
                || libc::mount(
                    c"tmpfs".as_ptr(),
                    c"/var/tmp".as_ptr(),
                    c"tmpfs".as_ptr(),
                    libc::MS_NOSUID | libc::MS_NODEV,
                    c"mode=0700".as_ptr().cast(),
                ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}
