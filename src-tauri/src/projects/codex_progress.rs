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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use Observation::*;

    fn replay(lines: &str) -> Vec<Observation> {
        let mut progress = CodexProgress::default();
        lines
            .trim()
            .lines()
            .map(|line| progress.observe(&serde_json::from_str(line).unwrap()))
            .collect()
    }

    #[test]
    fn plan_revisions_count_once_even_when_replayed_out_of_order() {
        let events = r#"
{"type":"item.started","item":{"id":"item_0","type":"todo_list","items":[{"text":"Read","completed":false},{"text":"Test","completed":false}]}}
{"type":"item.updated","item":{"id":"item_0","type":"todo_list","items":[{"text":"Read","completed":true},{"text":"Test","completed":false}]}}
{"type":"item.updated","item":{"id":"item_0","type":"todo_list","items":[{"completed":true,"text":" Read "},{"text":"Test","completed":false}],"timestamp":99}}
{"type":"item.updated","item":{"id":"item_0","type":"todo_list","items":[{"text":"Read","completed":false},{"text":"Test","completed":false}]}}
{"type":"item.updated","item":{"id":"item_0","type":"todo_list","items":[{"text":"Read","completed":true},{"text":"Run tests","completed":false}]}}
{"type":"item.completed","item":{"id":"item_0","type":"todo_list","items":[{"text":"Read","completed":true},{"text":"Run tests","completed":false}]}}
{"type":"item.completed","item":{"id":"item_0","type":"todo_list","items":[{"text":"Read","completed":true},{"text":"Run tests","completed":false}]}}
{"type":"item.updated","item":{"id":"item_0","type":"todo_list","items":[{"text":"Late","completed":true}]}}
"#;
        assert_eq!(
            replay(events),
            [Progress("Plan"), Progress("Plan"), Ignore, Ignore, Progress("Plan"), TimelineOnly, Ignore, Ignore]
        );
    }

    #[test]
    fn diagnostics_and_local_checks_do_not_consume_a_provider_id() {
        let events = r#"
{"type":"thread.started","thread_id":"pinned"}
{"type":"turn.started"}
{"type":"local.check","item":{"id":"item_1","type":"agent_message"}}
{"type":"error","message":"stream disconnected"}
{"type":"turn.failed","error":{"message":"remote thread already has an active turn"}}
{"type":"item.started","item":{"id":"item_1","type":"error","message":"reconnecting"}}
{"type":"item.updated","item":{"id":"item_1","type":"error","message":"reconnecting"}}
{"type":"item.completed","item":{"id":"item_1","type":"error","message":"connection reset"}}
{"type":"item.completed","item":{"id":"item_1","type":"unknown"}}
{"type":"item.updated","item":{"id":"item_1","type":"command_execution","status":"in_progress"}}
{"type":"item.updated","item":{"id":"item_1","type":"todo_list","items":[{"text":"Check","completed":false}]}}
{"type":"item.completed","item":{"id":"item_1","type":"todo_list","items":[{"text":"Check","completed":true}]}}
"#;
        let observed = replay(events);
        assert!(observed[..10].iter().all(|event| *event == Ignore));
        assert_eq!(observed[10..], [Progress("Plan"), Progress("Plan")]);
    }

    #[test]
    fn tool_results_are_delivered_once_without_counting_failure_as_health() {
        let events = r#"
{"type":"item.started","item":{"id":"item_2","type":"command_execution","command":"false","aggregated_output":"","exit_code":null,"status":"in_progress"}}
{"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"false","aggregated_output":"","exit_code":1,"status":"failed"}}
{"type":"item.completed","item":{"id":"item_2","type":"command_execution","exit_code":1,"status":"failed"}}
{"type":"item.started","item":{"id":"item_2","type":"command_execution","status":"in_progress"}}
{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"Done","phase":"final_answer"}}
"#;
        assert_eq!(
            replay(events),
            [Progress("Command"), TimelineOnly, Ignore, Ignore, Progress("Assistant message")]
        );
    }

    #[test]
    fn reject_malformed_or_oversize_plans_before_recording_evidence() {
        let mut progress = CodexProgress::default();
        let mut event = json!({"type":"item.updated","item":{"id":"item_0","type":"todo_list"}});
        for items in [
            json!(null),
            json!([]),
            json!([{"text":" ", "completed":true}]),
            json!([{"text":"Check", "completed":"true"}]),
            json!([{"text":"Check", "completed":false}, {"text":"Missing flag"}]),
            json!([{"text":"x".repeat(MAX_STEP_BYTES + 1), "completed":true}]),
            json!(vec![json!({"text":"Check","completed":true}); MAX_STEPS + 1]),
        ] {
            event["item"]["items"] = items;
            assert_eq!(progress.observe(&event), Ignore);
        }
        event["item"]["items"] = json!([{"text":"Check","completed":true}]);
        for id in ["".to_owned(), " ".to_owned(), "x".repeat(MAX_ID_BYTES + 1)] {
            event["item"]["id"] = json!(id);
            assert_eq!(progress.observe(&event), Ignore);
        }
        assert!(progress.plans.is_empty() && progress.items.is_empty());
    }

    #[test]
    fn saturation_never_reopens_old_items_or_plan_snapshots() {
        let mut progress = CodexProgress::default();
        let plan = |n: usize| json!({"type":"item.updated","item":{"id":"plan","type":"todo_list",
            "items":[{"text":format!("Step {n}"),"completed":false}]}});
        for n in 0..MAX_PLAN_STATES {
            assert_eq!(progress.observe(&plan(n)), Progress("Plan"));
        }
        assert_eq!(progress.observe(&plan(MAX_PLAN_STATES)), Ignore);
        assert_eq!(progress.observe(&plan(0)), Ignore);
        assert_eq!(progress.plans.len(), MAX_PLAN_STATES);

        let message = |n: usize| json!({"type":"item.completed","item":{
            "id":format!("item_{n}"),"type":"agent_message","text":"Working","phase":"commentary"}});
        for n in 0..MAX_ITEMS - 2 {
            assert_eq!(progress.observe(&message(n)), Progress("Assistant message"));
        }
        assert_eq!(progress.observe(&message(MAX_ITEMS)), Ignore);
        assert_eq!(progress.observe(&message(0)), Ignore);
        let mut answer = message(MAX_ITEMS);
        answer["item"]["phase"] = json!("final_answer");
        assert_eq!(progress.observe(&answer), Progress("Assistant message"));
        assert_eq!(progress.observe(&answer), Ignore);
        assert_eq!(progress.items.len(), MAX_ITEMS);
        assert_eq!(CodexProgress::default().observe(&message(0)), Progress("Assistant message"));
    }
}
