//! Private adapters for already authorized Council worker threads.
pub(crate) mod admission;
pub(crate) mod completion;
pub(crate) mod dispatch_health;
mod handoff;
pub(crate) mod holds;
pub(crate) mod notices;
pub(crate) mod prerequisites;
mod queue_explain;
mod work_queue;
