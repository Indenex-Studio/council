//! A completed pipe write is not a provider decision. Only an ordered,
//! terminal declined item can close the provider's side of a managed change.
use super::write_line;
use anyhow::Result;
use serde_json::Value;
use std::{io, time::Duration};
use tokio::{
    io::{BufReader, Lines},
    process::{ChildStdin, ChildStdout},
    time::timeout,
};

pub(super) struct Stream {
    lines: Lines<BufReader<ChildStdout>>,
    // Process the observed frame through the normal event loop exactly once,
    // after the answering request has been consumed. Never persist it here.
    deferred: Option<String>,
}

impl Stream {
    pub fn new(lines: Lines<BufReader<ChildStdout>>) -> Self {
        Self {
            lines,
            deferred: None,
        }
    }

    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        if let Some(line) = self.deferred.take() {
            return Ok(Some(line));
        }
        self.lines.next_line().await
    }

    pub async fn decline(
        &mut self,
        stdin: &mut ChildStdin,
        response: &str,
    ) -> Result<Option<Value>> {
        debug_assert!(self.deferred.is_none());
        let write = async {
            let delivery = write_line(stdin, response);
            tokio::pin!(delivery);
            tokio::select! {
                biased;
                frame = self.lines.next_line() => {
                    // A partial JSON line might already be in the request
                    // pipe. Finish that one refusal, never start another.
                    self.deferred = frame?;
                    delivery.await?;
                    Ok::<_, anyhow::Error>(false)
                }
                result = &mut delivery => {
                    result?;
                    Ok(true)
                }
            }
        };
        let delivered_first = timeout(Duration::from_secs(5), write)
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        if !delivered_first {
            return Ok(None);
        }
        // Fail closed on any intervening notification, malformed response,
        // timeout or EOF. A late completion cannot revive a consumed card.
        if let Ok(frame) = timeout(Duration::from_secs(3), self.lines.next_line()).await {
            self.deferred = frame?;
        }
        Ok(self
            .deferred
            .as_deref()
            .and_then(|l| serde_json::from_str(l).ok()))
    }
}
