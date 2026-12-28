//! Cloud first (Settings → Workers, `cloud_first`, on by default): where the coordinator's new
//! work runs when it doesn't say. Running on this computer is a last resort: work goes to a Codex
//! cloud task unless it truly can't run there (a GPU, desktop art software, local hardware, or a
//! project that isn't on GitHub). Graphical work runs in the cloud too: it captures screenshots
//! headlessly and commits them, and Council shares them from the branch for sign-off. Reviews run in the cloud too
//! (projects::autopilot). When every Codex account is busy, the work waits for the cloud instead
//! of running here. See docs/cloud-first.md.
//!
//! Codex, not Claude Code on the web: Codex cloud tasks report when a turn ends, so finished
//! work is reviewed and handed off by itself (projects::autopilot). Claude Code on the web has
//! no such signal yet, so Claude cloud stays a project setting or an explicit `cloud=true`.
//!
//! An explicit `cloud=true` always wins. A coordinator's `cloud=false` or `device` doesn't keep
//! work here by itself: under cloud first it is placed like any other request, so a test or
//! build it wanted "on this computer" runs in the cloud, and the reply tells the coordinator to
//! ask the user if it really must run here. Nothing runs on the user's computers automatically
//! unless it needs them (a GPU, desktop art software, local hardware), or the project isn't on
//! GitHub.
//!
//! A `model`, `effort`, `speed`, or a Claude backend or account, can't be honored by a Codex cloud task, so they are dropped and the work
//! still goes to the cloud; the placement says so.

use super::overflow;
use crate::backends::{Account, BackendKind};
use crate::state::AppState;
use crate::store::Project;
use anyhow::Result;
use serde_json::Value;

/// Placement note when a coordinator asked for this computer and cloud first ran it in the cloud.
pub const OVERRULED: &str = "a run on this computer was asked for, but nothing in it needs this computer (a GPU, desktop art software or local hardware), so it runs in the cloud. If the user must check something on their own computer, ask them to run it; Council never runs local tests or builds by itself";

/// Why a graphical worker can't be a Claude web session.
pub const NO_WEB_GRAPHICS: &str = "Claude on the web can't do graphical work: Council can't bring its pictures back for the user's sign-off.";

/// Graphical work the project's "Claude workers run on the web" setting would send where it can't
/// be done. Cloud first places it on Codex cloud instead, also when the request says `cloud=false`,
/// which cloud first overrules. An explicit `cloud=true` is left as asked.
pub fn web_graphics(st: &AppState, project: &Project, args: &Value) -> bool {
    args["visual"] == true && args["cloud"] != true && project.worker_tools.claude_cloud_default && st.settings().cloud_first
}

/// Starts the reason for work that would be on Codex if it had usage left.
pub const LOW_USAGE: &str = "Codex has almost none of its usage left";

pub enum Placement {
    /// Run it in the cloud on this account: a Codex cloud task, or a Claude web session when Codex
    /// is out of usage. The note says what was dropped or changed
    /// to get it there (a model or Claude choice, local commits GitHub doesn't have), if anything.
    Cloud(Account, Option<String>),
    /// Run it on this computer (or the device the request named), and why. Logged.
    Local(String),
}

/// `task_kind` values that name work only this computer can do.
/// ("local" isn't one: wanting this computer isn't a reason to run here.)
const LOCAL_KINDS: &[&str] = &["gpu", "art", "artwork", "hardware", "desktop"];

/// Words and phrases in a task that mean it needs this computer, with the reason. Matched on
/// whole words, case-insensitively. Running here is a last resort, so the list is only what the
/// cloud can't do: a GPU, desktop art software, and local hardware or desktop-only software.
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
/// Reviews and read-only work are not on this list: they run in the cloud.
pub fn local_only(args: &Value) -> Option<String> {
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

/// Every Codex account is at a usage limit or close to one, so work moves to Claude.
pub(crate) fn codex_nearly_out(st: &AppState) -> bool {
    overflow::codex_nearly_out(st).unwrap_or(false)
}

/// Read-only work that came to Claude for lack of Codex usage. A web session can't do it, so the
/// project's "Claude workers run on the web" setting doesn't apply to it.
pub(crate) fn read_only_here(st: &AppState, args: &Value) -> bool {
    args["permission_profile"] == "read_only" && st.settings().cloud_first && codex_nearly_out(st)
}

/// Whether a Claude web session can take this work: it writes on its own branch, and nothing about
/// it (a policy or task hint) needs what the web session can't enforce.
fn claude_web_takes(st: &AppState, project: &Project, args: &Value, task: &Value, account: &Account) -> bool {
    let mut options = serde_json::json!({"cloud": true, "task": task});
    let profile = if args["review_of"].is_string() {
        options["task"]["routing_fallback"] = serde_json::json!(true);
        "read_only"
    } else {
        "edit_in_worktree"
    };
    args.get("permission_profile").map_or(profile == "edit_in_worktree", |p| p == profile)
        && st.settings().github_enabled
        && crate::orchestration::launch(&st.store, &st.settings(), account, Some(&project.id), None, None, Some(&options)).is_ok()
}

/// Where a coordinator's new worker runs when its request has no `cloud` and the project's
/// own cloud default for that backend is off. `delegated` is the account routing picked.
pub fn choose(st: &AppState, project: &Project, args: &Value, task: &Value, delegated: &Account) -> Result<Placement> {
    let placement = decide(st, project, args, task, delegated)?;
    if let Placement::Local(why) = &placement {
        eprintln!("council: cloud first kept a worker for project {} on this computer: {why}", project.id);
    }
    Ok(placement)
}

fn decide(st: &AppState, project: &Project, args: &Value, task: &Value, delegated: &Account) -> Result<Placement> {
    let local = |r: &str| Ok(Placement::Local(r.to_string()));
    if !st.settings().cloud_first {
        return local("cloud first is off");
    }
    if let Some(reason) = local_only(args) {
        return Ok(Placement::Local(reason));
    }
    // A cloud reviewer fetches the reviewed branch from GitHub. Council pushes work from this
    // computer there first (spawn_worker); work on another computer can't be pushed from here.
    if let Some(id) = args["review_of"].as_str() {
        let target = st.store.thread(id)?;
        if !target.cloud && target.worktree_path.as_deref().is_none_or(|w| crate::devices::split(w).is_some()) {
            return local("it reviews work on another computer, which Council can't push for a cloud review");
        }
    }
    if args.get("start_from_branch").is_some() {
        return local("a starting branch was chosen for it, and cloud tasks start from the base on GitHub");
    }
    if project.github_repo.as_deref().is_none_or(|r| r.trim().is_empty()) || project.repo_path.is_none() {
        return local("the project isn't on GitHub");
    }
    let mut notes = vec![];
    let claude_named = delegated.kind != BackendKind::Codex && (args.get("backend").is_some() || args.get("provider").is_some() || args.get("account").is_some());
    if ["model", "effort", "speed"].iter().any(|k| args.get(*k).is_some()) {
        notes.push("its model, effort or speed choice was dropped, because cloud tasks can't honor it".to_string());
    }
    let is_review = super::worker_accounts::is_review(task) || super::worker_accounts::is_review(args);
    // The project left Codex out, so its review stays with Claude: on the web when that can take it.
    // Critical work keeps its routing, which a web session can't enforce.
    if is_review && delegated.kind == BackendKind::Claude && super::worker_accounts::no_codex(st, project)? {
        let critical = args["review_of"].as_str().map(|id| st.store.thread(id).and_then(|t| crate::orchestration::dispatch::critical(&st.store, &t))).transpose()?;
        if critical == Some(false) && args["visual"] != true && claude_web_takes(st, project, args, task, delegated) {
            return Ok(Placement::Cloud(delegated.clone(), (!notes.is_empty()).then(|| notes.join("; "))));
        }
        return local("this project's worker accounts include no Codex account, and Claude on the web can't take this review");
    }
    let low = if is_review { overflow::nearly_out_among(st, &super::worker_accounts::allowed(st, project)?) } else { overflow::codex_nearly_out(st)? };
    // Usage is a reason to change provider, not to wait: when Codex is out or nearly out and
    // routing picked a Claude account that isn't, the work goes there.
    if delegated.kind == BackendKind::Claude && args["visual"] != true && low && !crate::chats::nearly_out(st, &delegated.id) {
        // A web session has no reply Council can read: only a review comes back (as a commit).
        let review = args["review_of"].is_string();
        if (!review && args["permission_profile"] == "read_only") || (review && !claude_web_takes(st, project, args, task, delegated)) {
            return local(&format!("{LOW_USAGE} and Claude on the web can't take it, so {} does it here, read-only", delegated.name));
        }
        if claude_web_takes(st, project, args, task, delegated) {
            notes.push(format!("{LOW_USAGE}, so it runs on {} on the web instead", delegated.name));
            return Ok(Placement::Cloud(delegated.clone(), Some(notes.join("; "))));
        }
    }
    // Someone chose Claude for this review, and a web session can hand its verdict in.
    if claude_named && args["review_of"].is_string() && args["visual"] != true && claude_web_takes(st, project, args, task, delegated) {
        return Ok(Placement::Cloud(delegated.clone(), (!notes.is_empty()).then(|| notes.join("; "))));
    }
    if claude_named && args["visual"] == true {
        notes.push(format!("it runs on Codex, not the Claude account chosen for it. {NO_WEB_GRAPHICS}").trim_end_matches('.').to_string());
    } else if claude_named {
        notes.push("it runs on Codex, not the Claude account chosen for it, because Claude cloud work can't be handed off by itself yet".to_string());
    }
    // The cloud task starts from the base on GitHub. Local commits GitHub doesn't have are not
    // a reason to run here: the work starts from GitHub's base, and the placement says so.
    if let Some(repo) = project.repo_path.as_deref() {
        let base = project.base_branch.as_deref().unwrap_or("main");
        let pushed = format!("refs/remotes/origin/{base}");
        let local_base = format!("refs/heads/{base}");
        if super::git::git(std::path::Path::new(repo), &["merge-base", "--is-ancestor", &local_base, &pushed]).is_err() {
            notes.push(format!("it starts from {base} on GitHub; local commits on {base} that aren't pushed yet aren't included"));
        }
    }
    let mut facts = task.clone();
    facts["visual"] = serde_json::json!(false);
    let named = delegated.kind == BackendKind::Codex && args.get("account").is_some();
    let prefer = (delegated.kind == BackendKind::Codex).then_some(delegated.id.as_str());
    if let Some(a) = overflow::codex_account(st, &project.id, &facts, prefer, named)? {
        return Ok(Placement::Cloud(a, (!notes.is_empty()).then(|| notes.join("; "))));
    }
    // Every Codex account is at its cloud task limit or a usage limit: wait for the cloud.
    if let Some(a) = overflow::codex_account_waiting(st, &project.id, &facts, prefer, named)? {
        notes.push(format!("{} is busy, so it waits in the cloud queue", a.name));
        return Ok(Placement::Cloud(a, Some(notes.join("; "))));
    }
    local("no Codex account is set up, or routing policy doesn't allow a cloud launch for it")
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
        // Reviews, read-only work and vague mentions of this machine run in the cloud.
        for args in [
            json!({"title": "Review 3", "task": "x", "review_of": "3"}),
            json!({"title": "Check", "task": "x", "permission_profile": "read_only"}),
            json!({"title": "Review", "task": "x", "task_kind": "review"}),
            json!({"title": "Assets", "task": "Regenerate the asset manifest", "task_kind": "assets"}),
            json!({"title": "Speed", "task": "Builds are slow on this machine and my laptop."}),
            // Graphical work is screenshotted headlessly in the cloud...
            json!({"title": "Settings page", "task": "Restyle the settings page.", "visual": true}),
            json!({"title": "Menu", "task": "x", "task_kind": "visual"}),
            // Headless engine tests and builds, even asked for "on this computer".
            json!({"title": "launcher-build-18020-local-authentication", "task": "On the affected computer, run tools/release/test-launcher-auth-rejected.sh: fake-stdb.py, then Godot mono --headless --auto --no-play --quit.", "task_kind": "local"}),
            json!({"title": "Build", "task": "dotnet build and run the Godot tests locally."}),
        ] {
            assert_eq!(local_only(&args), None, "{args}");
        }
        // ...unless it drives a GPU or a desktop app.
        assert!(local_only(&json!({"title": "Hero", "task": "Sculpt it in Blender.", "visual": true})).is_some());
        // Whole words only: "debugging" isn't "gpu", "adbc" isn't "adb", "mayan" isn't "maya".
        assert_eq!(local_only(&json!({"title": "Debugging", "task": "adbc driver for the Mayan calendar"})), None);
    }
}
