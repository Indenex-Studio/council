//! Firefox permissions belong to one Council MCP token. No persisted grants.
mod bridge;
use super::{Grant, Owner};
use crate::{backends::Account, settings::Settings, state::AppState, store::WorkerTools};
use anyhow::{ensure, Context, Result};
use bridge::{Bridge, Launch, Operation};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub fn reserved(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().replace('_', "-").as_str(),
        "firefox" | "claude-in-firefox" | "firefox-bridge" | "firefox-mcp"
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    tab_id: u64,
    domain: String,
    operation: Operation,
}

#[derive(PartialEq)]
struct Policy {
    launch: Launch,
    settings: Settings,
    tools: WorkerTools,
    account: Account,
    worker: Value,
    tab: u64,
    domain: String,
}
impl Policy {
    fn resolve(st: &AppState, g: &Grant, r: &Read) -> Result<Self> {
        ensure!(
            g.owner == Owner::Worker && (1..=9007199254740991).contains(&r.tab_id),
            "Expected a worker and a valid Firefox tab"
        );
        let t = st.store.thread(&g.thread_id)?;
        ensure!(
            t.project_id == g.project_id
                && t.kind == "worker"
                && !t.cloud
                && t.worktree_path
                    .as_deref()
                    .is_some_and(|p| crate::devices::split(p).is_none()),
            "Local workers only"
        );
        let account = st
            .store
            .account(t.account_id.as_deref().context("Missing worker account")?)?;
        let tools = st.store.project(&g.project_id)?.worker_tools;
        let settings = st.settings();
        let mut servers = settings
            .mcp_servers
            .iter()
            .filter(|s| reserved(&s.name) && s.enabled && !tools.mcp_off.contains(&s.name));
        let server = servers
            .next()
            .context("Enable a shared Firefox stdio bridge for this project")?;
        ensure!(
            servers.next().is_none() && server.url.is_none() && server.env.is_empty(),
            "Expected one local Firefox server without environment overrides"
        );
        ensure!(
            allowed(&r.domain, &settings.allowed_sites),
            "Firefox needs an exact permitted HTTPS host"
        );
        let launch = Launch::new(
            server
                .command
                .as_deref()
                .context("Missing bridge program")?,
            &server.args,
            &st.paths.home,
        )?;
        Ok(Self {
            launch,
            settings,
            tools,
            account,
            worker: json!([
                t.id,
                t.project_id,
                t.backend,
                t.profile,
                t.worktree_path,
                t.extra_allow,
                t.session_id
            ]),
            tab: r.tab_id,
            domain: r.domain.clone(),
        })
    }
}

fn allowed(host: &str, sites: &[String]) -> bool {
    host.len() <= 253
        && !host.contains('*')
        && crate::settings::valid_site(host)
        && sites.iter().any(|s| {
            let suffix = s.strip_prefix("*.").unwrap_or(s);
            host == s
                || host
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
}

const GRANT_LIFETIME: Duration = Duration::from_secs(15 * 60);

struct Session {
    deadline: tokio::time::Instant,
    policy: Policy,
    bridge: Bridge,
    cancel: CancellationToken,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
#[derive(Default)]
pub(super) struct Slot {
    session: tokio::sync::Mutex<Option<Session>>,
    active: Mutex<Option<CancellationToken>>,
    closed: CancellationToken,
}
impl Slot {
    pub fn revoke(&self) {
        if let Some(cancel) = self.active.lock().unwrap_or_else(|e| e.into_inner()).take() {
            cancel.cancel();
        }
        if let Ok(mut guard) = self.session.try_lock() {
            guard.take();
        }
    }
    pub fn close(&self) {
        self.closed.cancel();
        self.revoke();
    }

    pub async fn call(
        self: &Arc<Self>,
        st: &Arc<AppState>,
        g: &Grant,
        name: &str,
        args: &Value,
    ) -> Result<String> {
        ensure!(g.owner == Owner::Worker, "Local workers only");
        if name == "firefox_revoke" {
            self.revoke();
            ensure!(args == &json!({}), "No arguments expected");
            return Ok("Firefox permission revoked".into());
        }
        let mut guard = self.session.lock().await;
        // Take ownership before parsing so errors/cancellation always drop the child.
        // The cleanup task may still be waiting to run when another RPC arrives.
        let old = guard
            .take()
            .filter(|s| !s.cancel.is_cancelled() && tokio::time::Instant::now() < s.deadline);
        let r: Read = serde_json::from_value(args.clone()).context("Invalid Firefox read")?;
        let policy = Policy::resolve(st, g, &r)?;
        let mut session = if let Some(session) = old {
            ensure!(
                session.policy == policy,
                "Firefox scope changed; previous permission revoked. Request a new read."
            );
            session
        } else {
            let cancel = self.closed.child_token();
            *self.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
            let question = format!(
                "Allow this worker to read Firefox tab {} on https://{} for up to 15 minutes? \
                 Council will start {:?} with arguments {:?} in / and use only tabs_context_mcp, \
                 get_text and read_page. Stop the worker to revoke.",
                policy.tab, policy.domain, policy.launch.program, policy.launch.args
            );
            ensure!(question.len() <= 2000, "Bridge command too long to review");
            ensure!(!cancel.is_cancelled(), "Session closed");
            ensure!(
                super::tools::approve_process(st, g, &question, &cancel).await?
                    && !cancel.is_cancelled(),
                "Firefox permission denied or expired"
            );
            ensure!(
                policy == Policy::resolve(st, g, &r)?,
                "Firefox policy changed during approval"
            );
            let deadline = tokio::time::Instant::now() + GRANT_LIFETIME;
            let bridge = tokio::select! {
                biased;
                _=cancel.cancelled()=>anyhow::bail!("Firefox permission revoked"),
                result=tokio::time::timeout(Duration::from_secs(15),Bridge::start(policy.launch.clone()))=>result??,
            };
            let expiry = cancel.clone();
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::select! {
                    _=expiry.cancelled()=>{},
                    _=tokio::time::sleep_until(deadline)=>expiry.cancel(),
                }
                if let Some(slot) = weak.upgrade() {
                    let mut guard = slot.session.lock().await;
                    if guard.as_ref().is_some_and(|s| s.cancel.is_cancelled()) {
                        guard.take();
                    }
                }
            });
            Session {
                deadline,
                policy,
                bridge,
                cancel,
            }
        };
        let result = tokio::select! {
            biased;
            _=tokio::time::sleep_until(session.deadline)=>anyhow::bail!("Firefox permission expired"),
            _=session.cancel.cancelled()=>anyhow::bail!("Firefox permission revoked"),
            result=tokio::time::timeout(Duration::from_secs(20),session.bridge.read(r.tab_id,&r.domain,r.operation))=>result??,
        };
        ensure!(
            session.policy == Policy::resolve(st, g, &r)?
                && !session.cancel.is_cancelled()
                && tokio::time::Instant::now() < session.deadline,
            "Firefox permission changed"
        );
        *guard = Some(session);
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
