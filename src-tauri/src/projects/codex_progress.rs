//! Progress evidence for one pinned Codex exec stream. Drop this state between turns.
//! The caller handles receipts, transport errors and turn boundaries separately.

use serde_json::Value;
use std::collections::{hash_map::DefaultHasher, HashMap, HashSet};
use std::hash::{Hash, Hasher};

const MAX_ITEMS: usize = 4096;
const MAX_ID_BYTES: usize = 128;
const MAX_PLAN_STATES: usize = 1024;
const MAX_STEPS: usize = 128;
const MAX_STEP_BYTES: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Observation {
    Ignore,
    /// Deliver a result to the timeline without renewing any monitor evidence.
    TimelineOnly,
    Progress(&'static str),
}

struct Item {
    kind: String,
    completed: bool,
}

#[derive(Default)]
pub(crate) struct CodexProgress {
    items: HashMap<String, Item>,
    plans: HashSet<u64>,
}

// Hash only ordered checklist content. Formatting, extra fields and the event
// phase can change on replay. Never retain plan text or entire JSON events.
fn plan_key(id: &str, item: &Value) -> Option<u64> {
    let steps = item["items"].as_array()?;
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return None;
    }
    let mut key = DefaultHasher::new();
    id.hash(&mut key);
    for step in steps {
        let text = step["text"].as_str()?;
        if text.len() > MAX_STEP_BYTES || text.trim().is_empty() {
            return None;
        }
        text.trim().hash(&mut key);
        step["completed"].as_bool()?.hash(&mut key);
    }
    Some(key.finish())
}

impl CodexProgress {
    pub(crate) fn observe(&mut self, event: &Value) -> Observation {
        use Observation::*;

        let item = &event["item"];
        let phase = event["type"].as_str().unwrap_or_default();
        let kind = item["type"].as_str().unwrap_or_default();
        let completed = match phase {
            "item.started" => false,
            "item.updated" if kind == "todo_list" => false,
            "item.completed" => true,
            _ => return Ignore,
        };
        let label = match kind {
            "agent_message" => "Assistant message",
            "command_execution" => "Command",
            "file_change" => "File change",
            "todo_list" => "Plan",
            "reasoning" | "web_search" | "mcp_tool_call" | "collab_tool_call" => "Task activity",
            _ => return Ignore, // Includes exec error items and unknown diagnostics.
        };
        let id = item["id"].as_str().unwrap_or_default();
        if id.is_empty() || id.len() > MAX_ID_BYTES || id.trim() != id {
            return Ignore;
        }
        if let Some(previous) = self.items.get(id) {
            if previous.completed || previous.kind != kind || phase == "item.started" {
                return Ignore;
            }
        } else if self.items.len() >= MAX_ITEMS - 1 {
            // Reserve one slot for the final answer. Eviction would make replays look new.
            let answer = completed && kind == "agent_message" && item["phase"] == "final_answer";
            if !answer || self.items.len() == MAX_ITEMS {
                return Ignore;
            }
        }

        let failed = !item["error"].is_null()
            || matches!(
                item["status"].as_str(),
                Some("failed" | "error" | "declined" | "cancelled" | "canceled")
            )
            || item["exit_code"].as_i64().is_some_and(|code| code != 0);
        let observation = if failed {
            if !completed || !matches!(kind, "command_execution" | "file_change" | "mcp_tool_call") {
                return Ignore;
            }
            TimelineOnly
        } else if kind == "todo_list" {
            let Some(key) = plan_key(id, item) else {
                return Ignore;
            };
            if self.plans.len() < MAX_PLAN_STATES && self.plans.insert(key) {
                Progress(label)
            } else if completed {
                // exec's final snapshot is also the timeline's Plan event.
                TimelineOnly
            } else {
                return Ignore;
            }
        } else {
            Progress(label)
        };
        self.items.insert(
            id.to_owned(),
            Item {
                kind: kind.to_owned(),
                completed,
            },
        );
        observation
    }
}
