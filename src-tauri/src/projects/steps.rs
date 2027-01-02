//! The heartbeat's work, one step at a time, where a step that never ends holds up only itself.
//!
//! A step can wait for GitHub, a provider, another computer or a lock. Council once waited in one
//! for hours, and every review, correction and reminder behind it waited too. Stopping a step
//! halfway is no answer: it may be between asking a provider for something and writing that down.
//! So after its limit a step goes on by itself, and the pass goes on without it.
use super::{AppState, Boxed, Sink};
use crate::repeats;
use std::sync::Arc;
use std::time::Duration;

/// Frees the step's name when it ends, however it ends.
struct Named {
    st: Arc<AppState>,
    name: String,
}

impl Drop for Named {
    fn drop(&mut self) {
        self.st.steps.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.name);
    }
}

/// Run `work` as the only step called `name`, and wait for it for at most `limit`. None when it
/// takes longer (it goes on by itself) or panics, or when an earlier one of that name hasn't ended.
pub(super) async fn run<T: Send + 'static>(
    st: &Arc<AppState>,
    sink: &Sink,
    name: String,
    limit: Duration,
    work: impl FnOnce(Arc<AppState>, Sink) -> Boxed<'static, T>,
) -> Option<T> {
    {
        let mut steps = st.steps.lock().unwrap_or_else(|p| p.into_inner());
        if steps.contains_key(&name) {
            return None;
        }
        steps.insert(name.clone(), crate::store::now_ms());
    }
    let named = Named { st: st.clone(), name: name.clone() };
    let work = work(st.clone(), sink.clone());
    // A task of its own, so that one that panics ends only itself too.
    let task = tokio::spawn(async move {
        let _named = named;
        work.await
    });
    match tokio::time::timeout(limit, task).await {
        Ok(Ok(done)) => {
            repeats::over("step", &name);
            Some(done)
        }
        Ok(Err(e)) => {
            repeats::note("step", &name, &e.to_string(), format!("background step {name} failed: {e}"));
            None
        }
        Err(_) => {
            repeats::note("step", &name, "takes long", format!("background step {name} takes over {} s; the rest goes on without it", limit.as_secs()));
            None
        }
    }
}

/// When the step called `name` started, if it hasn't ended.
pub(super) fn since(st: &AppState, name: &str) -> Option<i64> {
    st.steps.lock().unwrap_or_else(|p| p.into_inner()).get(name).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_step_that_never_ends_holds_up_only_itself() {
        let root = tempfile::tempdir().unwrap();
        let h = super::super::autopilot_tests::host(root.path(), &root.path().join("c.db"), &root.path().join("claude"));
        let (st, sink) = (h.st.clone(), h.st.sink());
        let (end, ended) = tokio::sync::oneshot::channel::<()>();
        let short = Duration::from_millis(30);
        let slow = run(&st, &sink, "a".into(), short, |_, _| Box::pin(async move { ended.await.unwrap() })).await;
        assert!(slow.is_none() && since(&st, "a").is_some());
        // The same step isn't started twice, another one is.
        assert!(run(&st, &sink, "a".into(), short, |_, _| Box::pin(async {})).await.is_none());
        assert_eq!(run(&st, &sink, "b".into(), short, |_, _| Box::pin(async { 7 })).await, Some(7));
        // One that panics ends only itself.
        assert!(run(&st, &sink, "c".into(), short, |_, _| Box::pin(async { if true { panic!("fixture") } })).await.is_none());
        assert!(since(&st, "c").is_none());
        // It was never cut off: it ends by itself, and can then run again.
        end.send(()).unwrap();
        for _ in 0..200 {
            if since(&st, "a").is_none() { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(run(&st, &sink, "a".into(), short, |_, _| Box::pin(async { 1 })).await, Some(1));
    }
}
