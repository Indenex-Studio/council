//! A fresh OS thread per nested publication. Never restrict a Tokio pool
//! thread. No child process, exec, ambient privilege or pathname-based rule.
use super::{fd, AsRawFd, File, Result};
use anyhow::ensure;

const REFER: u64 = 1 << 13;
const MAKE_REG: u64 = 1 << 8;
const REMOVE_FILE: u64 = 1 << 5;
// Handle all ABI 2 mutations including directory, symlink and device moves.
const HANDLED: u64 = (1 << 14) - (1 << 4);

#[repr(C, packed)]
struct Beneath {
    allowed: u64,
    parent: i32,
}

pub(super) fn available() -> bool {
    // SAFETY: VERSION query has no attribute buffer.
    unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, 1u32) >= 2 }
}

fn restrict(root: &File) -> Result<()> {
    ensure!(available(), "Landlock ABI 2 required");
    let rule = Beneath {
        allowed: MAKE_REG | REMOVE_FILE | REFER,
        parent: root.as_raw_fd(),
    };
    // SAFETY: ABI 2 uses one u64 for the ruleset and a packed path_beneath
    // attribute. All descriptors and buffers outlive the calls.
    unsafe {
        let rules = fd(libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &HANDLED,
            std::mem::size_of::<u64>(),
            0u32,
        ) as i32)?;
        ensure!(
            libc::syscall(
                libc::SYS_landlock_add_rule,
                rules.as_raw_fd(),
                1u32,
                &rule,
                0u32
            ) == 0,
            "cannot install checkout rule"
        );
        ensure!(
            libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0,
            "cannot disable privilege gains"
        );
        ensure!(
            libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0u32) == 0,
            "cannot confine publication"
        );
    }
    Ok(())
}

pub(super) fn run(root: &File, publish: impl FnOnce() -> Result<()> + Send) -> Result<()> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .spawn_scoped(s, || {
                restrict(root)?;
                publish()
            })?
            .join()
            .map_err(|_| anyhow::anyhow!("publication thread failed"))?
    })
}
