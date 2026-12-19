//! Lifecycle of a private process group created by CommandPlan::to_command.
//! Only this guard may reap its leader. Never signal a cached numeric PID.
use std::{
    future::Future,
    io,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    pin::Pin,
    process::ExitStatus,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::AsyncWrite;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio_util::sync::CancellationToken;

/// A pipe hangup can precede Tokio's next readiness notification. Once
/// observed, drain the remaining frames without sending more prompts.
pub(super) fn output_closed(stdout: &impl AsRawFd) -> io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: stdout.as_raw_fd(),
        events: 0, // HUP and errors are always reported
        revents: 0,
    };
    loop {
        // SAFETY: the borrowed pipe stays open throughout this nonblocking poll.
        if unsafe { libc::poll(&mut fd, 1, 0) } >= 0 {
            return Ok(fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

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

    // The background exit watcher is for cleanup only. A queued command or
    // writable pipe can wake before its next tick, so consult waitid directly.
    pub fn can_dispatch(&self) -> io::Result<bool> {
        if self.draining() || self.has_exited()? {
            self.draining.cancel();
            return Ok(false);
        }
        Ok(true)
    }

    pub fn input(&self, pipe: ChildStdin) -> GroupInput<'_> {
        GroupInput {
            group: self,
            pipe,
            output: None,
            recheck: None,
            wrote: false,
        }
    }

    // Watch the launcher even inside protocol reads and writes. A descendant
    // can inherit either end of the stream. Stop the group while its leader
    // remains unreaped, then consume buffered frames without starting work.
    pub async fn supervise<T>(
        &self,
        session: impl std::future::Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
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
            .map_err(|_| anyhow::anyhow!("Output drain timed out after launcher exit"))?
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

/// The launcher may exit between constructing a request and writing it,
/// or while a full pipe sleeps. Check every write attempt, including retries.
pub(super) struct GroupInput<'a> {
    group: &'a OwnedGroup,
    pipe: ChildStdin,
    output: Option<OwnedFd>,
    recheck: Option<Pin<Box<tokio::time::Sleep>>>,
    wrote: bool,
}

impl GroupInput<'_> {
    pub fn watch_output(&mut self, stdout: &ChildStdout) -> io::Result<()> {
        // Keep an owned descriptor for hangup checks while the reader owns
        // stdout. Never consume the buffered protocol frames here.
        self.output = Some(stdout.as_fd().try_clone_to_owned()?);
        Ok(())
    }

    pub fn begin_prompt(&mut self) {
        self.wrote = false;
    }

    pub fn wrote_bytes(&self) -> bool {
        self.wrote
    }
}

impl AsyncWrite for GroupInput<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if !self.group.can_dispatch()? {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Worker launcher exited before write",
            )));
        }
        if let Some(output) = &self.output {
            if output_closed(output)? {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "Worker stdout closed during input write",
                )));
            }
        }
        let result = Pin::new(&mut self.pipe).poll_write(cx, buf);
        if result.is_pending() && self.output.is_some() {
            // Stdin readiness cannot wake us for stdout EOF. Recheck only
            // while blocked, even if the live launcher never reads again.
            let timer = self
                .recheck
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(Duration::from_millis(10))));
            if timer.as_mut().poll(cx).is_ready() {
                self.recheck = None;
                cx.waker().wake_by_ref();
            }
        } else {
            self.recheck = None;
        }
        if matches!(result, Poll::Ready(Ok(n)) if n > 0) {
            self.wrote = true;
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_shutdown(cx)
    }
}
