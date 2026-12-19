//! T12 integration boundary. A trusted evaluator is installed at AppState
//! construction, never selected by a worker, settings document or MCP input.
use super::{Action, VerifiedOperation};
use crate::{state::AppState, store::Thread};
use anyhow::{ensure, Context, Result};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileRequest {
    pub tool: &'static str,
    pub path: String,
    pub workspace: String,
}

impl VerifiedOperation {
    pub(crate) fn policy_request(&self) -> Option<FileRequest> {
        let [c] = self.changes.as_slice() else {
            return None;
        };
        if c.action != Action::Create || !self.supported() {
            return None;
        }
        Some(FileRequest {
            tool: "Write",
            path: c.path.strip_prefix(&self.root).ok()?.to_str()?.into(),
            workspace: self.root.to_str()?.into(),
        })
    }
}

pub(crate) trait Evaluator: Send + Sync {
    fn stamp(&self, st: &AppState, worker: &Thread) -> Result<String>;

    /// Called under with_current. Evaluate T12 Request::File in the worker scope.
    fn permits(&self, st: &AppState, worker: &Thread, request: &FileRequest) -> bool;

    /// Validate the launch stamp and call commit under the policy save guard.
    /// Do not retain the SQLite or grant registry lock across the callback.
    fn with_current(
        &self,
        st: &AppState,
        worker: &Thread,
        stamp: &str,
        commit: Box<dyn FnOnce() -> Result<()> + '_>,
    ) -> Result<()>;
}

pub(crate) fn production() -> Option<Arc<dyn Evaluator>> {
    #[cfg(council_t12)]
    {
        Some(Arc::new(T12))
    }
    #[cfg(not(council_t12))]
    {
        None
    }
}

#[cfg(council_t12)]
struct T12;

#[cfg(council_t12)]
impl Evaluator for T12 {
    fn stamp(&self, st: &AppState, worker: &Thread) -> Result<String> {
        let stamp = crate::projects::routine::stamp(st, worker)?;
        ensure!(stamp != "legacy", "worker requires a scoped policy");
        Ok(stamp)
    }

    fn permits(&self, st: &AppState, worker: &Thread, request: &FileRequest) -> bool {
        use crate::projects::routine::{permits, Request};
        request.tool == "Write"
            && permits(
                st,
                worker,
                Request::File {
                    tool: request.tool,
                    path: &request.path,
                },
            )
    }

    fn with_current(
        &self,
        st: &AppState,
        worker: &Thread,
        stamp: &str,
        commit: Box<dyn FnOnce() -> Result<()> + '_>,
    ) -> Result<()> {
        crate::projects::routine::with_current(st, &worker.id, stamp, commit)
    }
}

#[derive(Clone)]
pub(crate) enum Session {
    Blocked,
    Scoped(Arc<str>),
}

impl Session {
    pub(crate) fn launch(st: &AppState, worker: &Thread) -> Self {
        if let Some(policy) = &st.file_policy {
            return match policy.stamp(st, worker) {
                Ok(s) if !s.is_empty() => Self::Scoped(s.into()),
                _ => Self::Blocked,
            };
        }
        Self::Blocked
    }

    pub(crate) fn guard(
        &self,
        st: &AppState,
        id: &str,
        request: Option<&FileRequest>,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let t = st.store.thread(id)?;
        ensure!(
            t.kind == "worker"
                && t.backend == "codex"
                && !t.cloud
                && !t.visual
                && matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push"),
            "unsupported seat"
        );
        match self {
            Self::Scoped(stamp) => {
                let request = request.context("no managed operation")?;
                ensure!(
                    t.worktree_path.as_deref() == Some(&request.workspace)
                        && crate::devices::split(&request.workspace).is_none(),
                    "workspace changed"
                );
                let policy = st.file_policy.as_ref().context("missing policy")?;
                let mut outcome = None;
                let checked = policy.with_current(
                    st,
                    &t,
                    stamp,
                    Box::new(|| {
                        let live = st.store.thread(id)?;
                        ensure!(
                            (live.id == t.id
                                && live.project_id == t.project_id
                                && live.account_id == t.account_id
                                && live.worktree_path == t.worktree_path
                                && live.branch == t.branch
                                && live.profile == t.profile
                                && live.backend == t.backend
                                && live.kind == t.kind
                                && !live.cloud
                                && !live.visual),
                            "worker assignment changed"
                        );
                        ensure!(
                            policy.permits(st, &live, request),
                            "file outside worker grant"
                        );
                        outcome = Some(commit());
                        ensure!(matches!(outcome, Some(Ok(()))), "publication refused");
                        Ok(())
                    }),
                );
                // Preserve a publication failure even if the policy wrapper
                // replaces its callback error with a generic denial.
                match outcome {
                    Some(Err(err)) => Err(err),
                    Some(Ok(())) => checked,
                    None => {
                        checked?;
                        anyhow::bail!("no authorization")
                    }
                }
            }
            _ => anyhow::bail!("scoped policy required"),
        }
    }
}
