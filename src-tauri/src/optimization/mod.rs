//! Private adapters for already authorized Council worker threads.
pub(crate) mod admission;
pub(crate) mod completion;
mod handoff;
pub(crate) mod holds;
pub(crate) mod notices;
mod work_queue;
