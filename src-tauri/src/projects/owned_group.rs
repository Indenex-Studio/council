//! Lifecycle of a private process group created by CommandPlan::to_command.
//! Only this guard may reap its leader. Never signal a cached numeric PID.
use std::{io, process::ExitStatus, time::Duration};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio_util::sync::CancellationToken;

pub(super) struct OwnedGroup {
    child: Child,
    draining: CancellationToken,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

impl OwnedGroup {
    pub fn new(mut child: Child) -> Self {
        Self {
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            child,
            draining: CancellationToken::new(),
        }
    }

    // An exited leader still reserves the group number until wait(). This
    // matters when a descendant closes all pipes and outlives its launcher.
    fn has_exited(&self) -> io::Result<bool> {
        let pid = self.child.id().expect("unreaped leader");
        loop {
            // SAFETY: waitid writes into a zeroed siginfo. WNOWAIT leaves
            // ownership with Tokio, WNOHANG never blocks the runtime.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
                )
            };
            if rc == 0 {
                return Ok(unsafe { info.si_pid() } != 0);
            } else {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
    }

    pub async fn exited(&self) -> io::Result<()> {
        while !self.has_exited()? {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    pub fn draining(&self) -> bool {
        self.draining.is_cancelled()
    }

    // Watch the launcher even inside protocol reads and writes. A descendant
    // can inherit either end of the stream. Stop the group while its leader
    // remains unreaped, then consume buffered frames without starting work.
    pub async fn supervise(
        &self,
        session: impl std::future::Future<Output = anyhow::Result<()>>,
    ) -> anyhow::Result<()> {
        tokio::pin!(session);
        tokio::select! {
            biased;
            exit = self.exited() => exit?,
            result = &mut session => return result,
        }
        self.draining.cancel();
        self.signal(libc::SIGKILL)?;
        tokio::time::timeout(Duration::from_millis(500), session)
            .await
            .map_err(|_| anyhow::anyhow!("Worker output drain timed out after launcher exit"))?
    }

    pub fn signal(&self, signal: libc::c_int) -> io::Result<()> {
        if let Some(pid) = self.child.id() {
            // SAFETY: process_group(0) creates this child's private group.
            if unsafe { libc::killpg(pid as libc::pid_t, signal) } != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    pub async fn finish(mut self) -> io::Result<ExitStatus> {
        let cleanup = self.signal(libc::SIGKILL);
        if cleanup.is_err() {
            let _ = self.child.start_kill();
        }
        let status = self.child.wait().await?;
        cleanup?;
        Ok(status)
    }
}

impl Drop for OwnedGroup {
    fn drop(&mut self) {
        // Task abort backstop. After wait(), Child::id is None. Otherwise
        // Tokio retains responsibility for reaping the dropped leader.
        let _ = self.signal(libc::SIGKILL);
    }
}
