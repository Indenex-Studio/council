//! Cloud first (Settings → Workers, `cloud_first`, on by default): where the coordinator's new
//! work runs when it doesn't say. Work goes to a Codex cloud task wherever that's possible, and
//! stays on this computer only when it needs it: a GPU, artwork or graphical work, desktop-only
//! software or hardware, or a review. See docs/cloud-first.md.
//!
//! Codex, not Claude Code on the web: Codex cloud tasks report when a turn ends, so finished
//! work is reviewed and handed off by itself (projects::autopilot). Claude Code on the web has
//! no such signal yet, so Claude cloud stays a project setting or an explicit `cloud=true`.
//!
//! Explicit choices always win: `cloud`, `device`, `model`, `effort`, `speed`, a backend of
//! `claude`, or an account that isn't a Codex account keep the work where they put it.

use super::overflow;
use crate::backends::{Account, BackendKind};
use crate::state::AppState;
use crate::store::Project;
use anyhow::Result;
use serde_json::Value;

pub enum Placement {
    /// Run it as a Codex cloud task on this account.
    Cloud(Account),
    /// Run it where the request put it (this computer or its device); the reason, for the
    /// coordinator and the worker's thread.
    Local(String),
}

/// `task_kind` values that name work for this computer.
const LOCAL_KINDS: &[&str] = &["gpu", "art", "artwork", "visual", "asset", "assets", "hardware", "desktop", "local"];

/// Words and phrases in a task that mean it needs this computer, with the reason. Matched on
/// whole words, case-insensitively. A false match only keeps work local, which is always safe;
/// the coordinator says `cloud=false` for anything this list misses.
const LOCAL_SIGNS: &[(&str, &[&str])] = &[
    ("it needs a GPU", &["gpu", "gpus", "cuda", "cudnn", "rocm", "opencl", "tensorrt", "nvidia", "vram"]),
    (
        "it uses artwork or desktop art software",
        &[
            "artwork", "concept art", "blender", "gaea", "cascadeur", "tripo", "substance painter",
            "substance designer", "photoshop", "krita", "gimp", "aseprite", "zbrush", "houdini", "maya",
            "unreal editor", "unity editor", "godot editor", "texture painting",
        ],
    ),
    (
        "it needs software or hardware on this computer",
        &[
            "xcode", "ios simulator", "android emulator", "adb", "usb", "bluetooth", "serial port",
            "webcam", "microphone", "gamepad", "game controller", "ollama", "lm studio",
            "this computer", "this machine", "local machine", "my desktop", "my laptop",
        ],
    ),
];

/// Lowercase words of `text`, joined by single spaces and padded, so " word " finds whole words
/// and phrases.
fn words(text: &str) -> String {
    let mut out = String::from(" ");
    for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        out.push_str(&w.to_lowercase());
        out.push(' ');
    }
    out
}

/// Why this `spawn_worker` request needs this computer, from what it says about itself, or None.
pub fn local_only(args: &Value) -> Option<String> {
    if args["visual"] == true {
        return Some("graphical work runs on this computer".into());
    }
    if args["review_of"].is_string()
        || matches!(args["task_kind"].as_str(), Some("review" | "code_review" | "design_review"))
        || args["permission_profile"] == "read_only"
    {
        return Some("reviews and read-only work run on this computer".into());
    }
    if let Some(kind) = args["task_kind"].as_str() {
        if LOCAL_KINDS.contains(&kind.to_ascii_lowercase().as_str()) {
            return Some(format!("its task kind is {kind}"));
        }
    }
    let text = words(&format!("{} {}", args["title"].as_str().unwrap_or(""), args["task"].as_str().unwrap_or("")));
    for (reason, signs) in LOCAL_SIGNS {
        if let Some(sign) = signs.iter().find(|s| text.contains(&format!(" {s} "))) {
            return Some(format!("{reason} (\"{sign}\")"));
        }
    }
    None
}

/// Where a coordinator's new worker runs when its request has no `cloud` and the project's
/// own cloud default for that backend is off. `delegated` is the account routing picked.
pub fn choose(st: &AppState, project: &Project, args: &Value, task: &Value, delegated: &Account) -> Result<Placement> {
    let local = |r: &str| Ok(Placement::Local(r.to_string()));
    if !st.settings().cloud_first {
        return local("cloud first is off");
    }
    if let Some(reason) = local_only(args) {
        return Ok(Placement::Local(reason));
    }
    if args.get("device").is_some() || args.get("start_from_branch").is_some() {
        return local("a computer or starting branch was chosen for it");
    }
    if ["model", "effort", "speed"].iter().any(|k| args.get(*k).is_some()) {
        return local("a model, effort or speed was chosen for it, which cloud tasks can't honor");
    }
    if delegated.kind != BackendKind::Codex && (args.get("backend").is_some() || args.get("provider").is_some() || args.get("account").is_some()) {
        return local("a Claude account was chosen for it, and Claude cloud work can't be handed off by itself yet");
    }
    if project.github_repo.as_deref().is_none_or(|r| r.trim().is_empty()) || project.repo_path.is_none() {
        return local("the project isn't on GitHub");
    }
    // The cloud task starts from the base on GitHub, while local work starts from the local
    // base. Local commits GitHub doesn't have would silently be missing in the cloud.
    if let Some(repo) = project.repo_path.as_deref() {
        let base = project.base_branch.as_deref().unwrap_or("main");
        let pushed = format!("refs/remotes/origin/{base}");
        let local_base = format!("refs/heads/{base}");
        if super::git::git(std::path::Path::new(repo), &["merge-base", "--is-ancestor", &local_base, &pushed]).is_err() {
            return local("its base has commits that aren't on GitHub yet");
        }
    }
    let mut facts = task.clone();
    facts["visual"] = serde_json::json!(false);
    let prefer = (delegated.kind == BackendKind::Codex).then_some(delegated.id.as_str());
    match overflow::codex_account(st, &project.id, &facts, prefer, args.get("account").is_some())? {
        Some(a) => Ok(Placement::Cloud(a)),
        None => local("no Codex account can take it now (each is at its cloud task limit or a usage limit, or routing policy doesn't allow a cloud launch)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_only_work_is_recognized() {
        let plain = json!({"title": "Fix login bug", "task": "The login form rejects valid emails. Add a test."});
        assert_eq!(local_only(&plain), None);
        for (args, why) in [
            (json!({"title": "Hero sprite", "task": "x", "visual": true}), "graphical"),
            (json!({"title": "Review 3", "task": "x", "review_of": "3"}), "review"),
            (json!({"title": "Check", "task": "x", "permission_profile": "read_only"}), "read-only"),
            (json!({"title": "Train", "task": "x", "task_kind": "GPU"}), "task kind"),
            (json!({"title": "Speed up inference", "task": "Profile the CUDA kernels."}), "GPU"),
            (json!({"title": "Terrain", "task": "Export a heightmap from Gaea."}), "art software"),
            (json!({"title": "Rig", "task": "Open the model in Blender and fix the rig."}), "art software"),
            (json!({"title": "Flash board", "task": "Flash the firmware over the serial port."}), "hardware"),
            (json!({"title": "iOS", "task": "Run the UI tests in the iOS Simulator."}), "hardware"),
        ] {
            let r = local_only(&args);
            assert!(r.as_deref().is_some_and(|r| r.contains(why)), "{args} -> {r:?}");
        }
        // Whole words only: "debugging" isn't "gpu", "adbc" isn't "adb", "mayan" isn't "maya".
        assert_eq!(local_only(&json!({"title": "Debugging", "task": "adbc driver for the Mayan calendar"})), None);
    }
}
