//! User settings in `~/.config/council/settings.toml`. Accounts live in SQLite, not here.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// One of the user's MCP servers that Council hands to workers (any account, either CLI).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpServer {
    pub name: String,
    /// Local program (stdio) …
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// … or an HTTP endpoint.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl McpServer {
    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty() || self.name.len() > 40 || !self.name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) || self.name == "council" {
            bail!("MCP server name {:?} must be letters, digits, - or _ (and not \"council\")", self.name);
        }
        match (&self.command, &self.url) {
            (Some(c), None) if !c.trim().is_empty() => {}
            (None, Some(u)) if u.starts_with("http://") || u.starts_with("https://") => {}
            _ => bail!("MCP server {:?} needs either a command or an http(s) URL", self.name),
        }
        for k in self.env.keys() {
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                bail!("Bad environment variable name {k:?} in {:?}", self.name);
            }
        }
        Ok(())
    }
}

/// A theme id: the themes themselves are in src/lib/themes.ts, which falls
/// back to the default pair for an id it doesn't know. Only the format is
/// checked here, so settings that still name a removed theme keep loading.
fn theme_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// Limits of `Settings::ui_preferences`: room for hundreds of projects' overrides, and far less nesting
/// than the TOML and JSON parsers allow, so a saved record can always be read again.
const UI_PREFERENCES_MAX_BYTES: usize = 64 * 1024;
const UI_PREFERENCES_MAX_DEPTH: usize = 8;
/// JavaScript's Number.MAX_SAFE_INTEGER. It rounds larger whole numbers, and sends some back in a form
/// that can't be read here, so that no setting could be saved.
const UI_PREFERENCES_MAX_NUMBER: i64 = 9_007_199_254_740_991;

/// Checks only that the record is small and comes back from the file and the front end as it was. What
/// is in it is the front end's business: an unknown version, key or value is passed on, not refused.
/// Two things may differ: JavaScript has one kind of number, so 1.0 comes back as 1 and -0.0 as 0, and
/// serde_json may change the last digit of a fraction with more than 15.
fn check_ui_preferences(record: &toml::Table) -> Result<()> {
    fn plain(v: &toml::Value, depth: usize) -> bool {
        match v {
            toml::Value::Integer(i) => (-UI_PREFERENCES_MAX_NUMBER..=UI_PREFERENCES_MAX_NUMBER).contains(i),
            // Floats beyond that are whole numbers too. Infinity and NaN also fail this: JSON has
            // neither, so the front end would get null and couldn't send it back.
            toml::Value::Float(f) => f.abs() <= UI_PREFERENCES_MAX_NUMBER as f64,
            toml::Value::Array(a) => depth < UI_PREFERENCES_MAX_DEPTH && a.iter().all(|v| plain(v, depth + 1)),
            toml::Value::Table(t) => depth < UI_PREFERENCES_MAX_DEPTH && t.values().all(|v| plain(v, depth + 1)),
            _ => true,
        }
    }
    if !record.values().all(|v| plain(v, 1)) {
        bail!("Appearance preferences are nested too deeply or hold a number that is too large");
    }
    let text = toml::to_string(record)?;
    if text.len() > UI_PREFERENCES_MAX_BYTES {
        bail!("Appearance preferences are limited to {} KB", UI_PREFERENCES_MAX_BYTES / 1024);
    }
    if toml::from_str::<toml::Table>(&text).ok().as_ref() != Some(record) {
        bail!("Appearance preferences hold a value that can't be saved");
    }
    Ok(())
}

/// A record that `check_ui_preferences` refuses counts as unreadable, like any value of the wrong type:
/// `load_lenient` leaves out only the record and `save` keeps the file. Otherwise `validate` would refuse
/// every later change to the other settings because of it.
fn read_ui_preferences<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<toml::Table, D::Error> {
    let record = toml::Table::deserialize(d)?;
    check_ui_preferences(&record).map_err(serde::de::Error::custom)?;
    Ok(record)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Full path to `claude`; empty = find on PATH.
    pub claude_path: String,
    /// Full path to `codex`; empty = find on PATH.
    pub codex_path: String,
    /// Full path to `gh`; empty = find on PATH.
    pub gh_path: String,
    /// Workers allowed to run at once; extra spawns queue.
    pub max_workers: u32,
    /// Shell command prefixes a Claude worker that can edit may run without asking (`Bash(<x>:*)` rules).
    /// Only the prefix is matched; what an allowed script or build does isn't checked.
    pub command_allowlist: Vec<String>,
    /// "system" (follow the OS between `theme_light` and `theme_dark`) or a
    /// theme id from src/lib/themes.ts. "light"/"dark" (older values) mean those two.
    pub theme: String,
    /// Light theme used while following the system.
    pub theme_light: String,
    /// Dark theme used while following the system.
    pub theme_dark: String,
    pub github_enabled: bool,
    /// Ask the user before the coordinator changes anything on GitHub. Per computer: never backed up or
    /// synced (see backup::keep_local).
    /// Off by default; a saved choice (on or off) is kept as it is.
    pub github_confirm_writes: bool,
    /// Days after which a finished local worker's folder is removed, once its work is merged (0 =
    /// never; see projects::worktree_cleanup). Per computer (see backup::keep_local).
    pub worktree_keep_days: u32,
    /// Keep a copy of local workers' unapproved commits in the project's private GitHub repository
    /// (see projects::work_copy). Per computer: never backed up or synced (see backup::keep_local).
    pub copy_unapproved_work: bool,
    pub notifications: bool,
    /// Branch name pattern per backend. `{ticket}` and `{slug}` are filled in.
    pub claude_branch_pattern: String,
    pub codex_branch_pattern: String,
    /// Optional model override per backend (empty = the CLI's default).
    pub claude_model: String,
    pub codex_model: String,
    /// The user's display name, used to label their messages in worker histories.
    pub user_name: String,
    /// Shared tools: MCP servers every worker gets (projects can switch some off).
    pub mcp_servers: Vec<McpServer>,
    /// Check GitHub Releases for a new Council (the app's only network call of its own).
    pub auto_update: bool,
    /// Websites workers may fetch without asking: `example.com` covers it and its subdomains;
    /// `*.example.com` only the subdomains. For others the CLI may raise a request (see
    /// `auto_approve`) or refuse.
    pub allowed_sites: Vec<String>,
    /// Council Remote: serve Council to the user's own devices through `tailscale serve` (off by default).
    pub remote_enabled: bool,
    /// The local port Council Remote listens on (127.0.0.1 only).
    pub remote_port: u16,
    /// Council Remote through a Cloudflare tunnel: the public hostname (e.g. `council.example.com`), or
    /// empty. Cloudflare Access must protect it.
    pub remote_public_host: String,
    /// Rules every project's coordinator follows (added to its prompt; workers don't see them).
    pub coordinator_rules: String,
    /// House rules every worker gets (any provider, account, project or role).
    pub worker_rules: String,
    /// Extra rules for read-only (review) workers.
    pub reviewer_rules: String,
    /// Extra rules for graphical workers.
    pub visual_rules: String,
    /// How often Council checks on workers (stalls, unpublished work, follow-ups), in minutes; 0 = never.
    /// Council checks by itself; the coordinator is only woken when something needs it.
    pub heartbeat_minutes: u32,
    /// A running worker with nothing new for this long counts as stalled.
    pub stall_minutes: u32,
    /// After Council restarts, resume the workers it cut off.
    pub resume_after_restart: bool,
    /// Learn from each project's finished work: prefer the model and effort that have reached
    /// acceptance soonest, counting their review corrections, for routed tasks.
    pub adaptive_routing: bool,
    /// Private GitHub repo (owner/name) Council backs its data up to; empty = no backups.
    pub backup_repo: String,
    /// Back up every this many hours; 0 = only when asked.
    pub backup_hours: u32,
    /// Include visuals (images, videos, models) in backups.
    pub backup_media: bool,
    /// Sync between computers: back up shortly after every change and on quit, and bring in newer
    /// data from the other computer at start-up.
    pub sync: bool,
    /// This computer's name for sync and devices; empty = its hostname.
    pub device_name: String,
    /// Other computers that can run workers (Settings → Devices).
    pub devices: Vec<crate::devices::DeviceConfig>,
    /// Where new local workers run: "" = this computer, else a device name ("Move local work to …").
    pub default_device: String,
    /// Where new graphical work runs ("" = this computer), separately from other local work.
    pub visual_device: String,
    /// CI runner services to manage (systemd unit patterns), on every computer.
    pub runner_units: Vec<String>,
    /// Catch side ideas from conversations into each project's parking lot (a short model call on the
    /// coordinator's account after a conversation turn).
    pub parking_auto: bool,
    /// Index conversations: a one-line summary, category and tags for each question (same model call).
    pub index_auto: bool,
    /// Interface font: an id from the front end's list ("inter", "atkinson", "lexend", …, "system").
    pub font: String,
    /// Message text size in px.
    pub text_size: u32,
    /// Whole-interface zoom, percent.
    pub ui_zoom: u32,
    /// Appearance choices without a field of their own: text weight and spacing, and each project's
    /// overrides. The front end owns the versioned format; this is a free table so that a record from a
    /// newer Council is kept as it is. Empty = nothing recorded yet. It is always written: the front end
    /// takes a missing key to mean a Council that would drop the record.
    #[serde(deserialize_with = "read_ui_preferences")]
    pub ui_preferences: toml::Table,
    /// Decline the coordinator's own requests to change files or run commands (it starts workers for
    /// that), instead of asking the user each time.
    pub coordinator_delegates: bool,
    /// The coordinator and read-only workers may search the web and read pages (the model's own web search).
    pub web_research: bool,
    /// Requests raised by a worker's CLI that Council approves by itself: "off", "reads" (commands that
    /// look read-only, and routine input to a terminal already started), "routine" (also builds, tests,
    /// commits: what the coordinator may approve) or "all" (every request, unchecked, including a
    /// non-delegating coordinator's). "reads" and "routine" are best-effort checks of the command's text,
    /// not a sandbox: they aim to leave pushes, deletes, network and privileges to the user, but can't see
    /// what a script, build or test does, and "routine" doesn't look for secrets. What the CLI allows or
    /// denies itself never comes here for approval. Visual sign-offs, questions and GitHub confirmations
    /// (`github_confirm_writes`) stay with the user in every mode. See projects::routine::auto_decision.
    /// Per computer: never backed up or synced (see backup::keep_local).
    pub auto_approve: String,
    /// Ask models to answer in short, skimmable chunks (headings, bullets, bold key points).
    pub chunked_replies: bool,
    /// Hand off finished local and Codex cloud work by itself: start an independent reviewer for each finished
    /// commit, send failed reviews back for correction, and mark passed work done so dependent work
    /// starts (see projects::autopilot). Independent of `auto_approve`. On by default, also for
    /// installs from before it was (see `migrate`); turning it off is kept.
    pub autonomous_handoffs: bool,
    /// One worker owns each deliverable the coordinator assigns, from the design to its pull
    /// request: checkpoints aren't reviewed, findings are numbered and only corrections are
    /// rechecked (see projects::delivery). On by default. Off, new work goes the classic way, and
    /// work already assigned finishes the way it began.
    pub single_owner: bool,
    /// Let the coordinator start leads: read-only sessions on this computer that run one deliverable
    /// through cloud workers (projects::leads). On by default, for work that needs steering over several turns.
    pub local_leads: bool,
    /// Cloud first: the coordinator's new work runs as a Codex cloud task unless it needs this
    /// computer (GPU, artwork, desktop-only software or hardware) or a Codex account has no room
    /// (see projects::placement). On by default.
    pub cloud_first: bool,
    /// With cloud first on, a review has two steps: Claude tests the commit in the cloud, and only
    /// when that passes Codex reviews it on this computer with the results, building nothing here
    /// (projects::split_review). Off, a review runs as one Codex cloud task. On by default.
    pub codex_reviews_here: bool,
    /// When every local worker slot is busy, move waiting work that has never run to a Codex cloud
    /// task instead (see projects::overflow). Off by default.
    pub cloud_overflow: bool,
    /// Codex cloud tasks at once per account, counting the ones already starting, running or
    /// waiting, before cloud first and overflow stop sending work to that account.
    pub cloud_overflow_limit: u32,
    /// New Codex cloud tasks start only while fewer than this many run on their account; the rest
    /// wait in the queue (see projects::cloud_capacity). Lowered for a while when Codex refuses one.
    pub cloud_task_limit: u32,
    /// Which one-time default changes (`migrate`) this file has had. Missing in files written
    /// before the first one, so it reads as 0 there; new settings start at the current version.
    #[serde(default)]
    pub settings_version: u32,
}

/// See `Settings::migrate`.
pub const SETTINGS_VERSION: u32 = 2;

impl Default for Settings {
    fn default() -> Self {
        Self {
            claude_path: String::new(),
            codex_path: String::new(),
            gh_path: String::new(),
            max_workers: 3,
            command_allowlist: [
                "cargo build", "cargo test", "cargo check", "cargo clippy", "cargo fmt",
                "npm run build", "npm test", "npm run lint", "npm run check",
                "git status", "git diff", "git add", "git commit", "git log",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            theme: "system".into(),
            theme_light: "paper".into(),
            theme_dark: "navy".into(),
            github_enabled: false,
            github_confirm_writes: false,
            worktree_keep_days: 3,
            copy_unapproved_work: true,
            notifications: true,
            claude_branch_pattern: "claude/{ticket}-{slug}".into(),
            codex_branch_pattern: "codex/{ticket}-{slug}".into(),
            claude_model: String::new(),
            codex_model: String::new(),
            user_name: "User".into(),
            mcp_servers: vec![],
            auto_update: true,
            allowed_sites: vec![],
            remote_enabled: false,
            remote_port: 47613,
            remote_public_host: String::new(),
            coordinator_rules: String::new(),
            worker_rules: String::new(),
            reviewer_rules: String::new(),
            visual_rules: String::new(),
            heartbeat_minutes: 5,
            stall_minutes: 20,
            resume_after_restart: false,
            adaptive_routing: true,
            backup_repo: String::new(),
            backup_hours: 24,
            backup_media: true,
            sync: false,
            device_name: String::new(),
            devices: vec![],
            default_device: String::new(),
            visual_device: String::new(),
            runner_units: vec!["actions.runner.*".into(), "hearthwood-*".into(), "*-laptop-*".into()],
            parking_auto: true,
            index_auto: true,
            font: "inter".into(),
            text_size: 15,
            ui_zoom: 100,
            ui_preferences: toml::Table::new(),
            chunked_replies: true,
            autonomous_handoffs: true,
            single_owner: true,
            local_leads: true,
            cloud_first: true,
            codex_reviews_here: true,
            cloud_overflow: false,
            cloud_overflow_limit: crate::projects::overflow::DEFAULT_LIMIT,
            cloud_task_limit: crate::projects::cloud_capacity::DEFAULT_LIMIT,
            coordinator_delegates: true,
            web_research: true,
            auto_approve: "reads".into(),
            settings_version: SETTINGS_VERSION,
        }
    }
}

/// `example.com` or `*.example.com`: lowercase letters, digits, hyphens, at least one dot, no scheme,
/// path, port, IP-only wildcard or bare `*`.
pub fn valid_site(s: &str) -> bool {
    let host = s.strip_prefix("*.").unwrap_or(s);
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        && labels.last().is_some_and(|tld| tld.chars().any(|c| c.is_ascii_lowercase()))
}

/// Claude Code rules for an allowed site (`domain:x` is that host only, `domain:*.x` its subdomains).
pub fn claude_site_rules(site: &str) -> Vec<String> {
    if !valid_site(site) {
        return vec![];
    }
    if site.starts_with("*.") {
        vec![format!("WebFetch(domain:{site})")]
    } else {
        vec![format!("WebFetch(domain:{site})"), format!("WebFetch(domain:*.{site})")]
    }
}

/// Codex network-proxy pattern for an allowed site (`**.x` is x and its subdomains).
pub fn codex_site_pattern(site: &str) -> Option<String> {
    valid_site(site).then(|| if site.starts_with("*.") { site.to_string() } else { format!("**.{site}") })
}

/// Allowlist entries refused when they are, or start with, one of these. A prefix check only: it doesn't
/// catch the same command written another way or run from an allowed script.
const FORBIDDEN_PREFIXES: &[&str] = &["git push", "curl", "wget", "ssh", "scp", "nc", "sudo", "rm -rf /"];

impl Settings {
    /// Called once at startup after restore/sync and before SQLite creates its file.
    /// Keep serde defaults unchanged for older files and installations without a saved theme.
    pub(crate) fn initialize_appearance(&mut self, file: &Path, db: &Path) -> Result<()> {
        if file.try_exists()? || db.try_exists()? {
            return Ok(());
        }
        let mut fresh = self.clone();
        fresh.theme = "linen-cream".into();
        fresh.theme_light = "linen-cream".into();
        fresh.theme_dark = "driftwood".into();
        fresh.font = "lexend".into();
        fresh.text_size = 16;
        fresh.ui_preferences.insert("version".into(), toml::Value::Integer(1));
        fresh.ui_preferences.insert("preset".into(), toml::Value::String("open".into()));
        fresh.save(file)?;
        *self = fresh;
        Ok(())
    }

    /// One-time changes to defaults for a file saved by an older Council. Only values the user
    /// couldn't have chosen yet change; everything else, Everything (`auto_approve = "all"`)
    /// included, stays exactly as it was. The next save records the version, so a choice made
    /// after this (turning handoffs off again) is kept.
    fn migrate(mut self) -> Self {
        if self.settings_version < 1 {
            // Handoffs were off by default and every save wrote that default, so `false` here
            // can't be told apart from a choice. It's on by default now.
            self.autonomous_handoffs = true;
        }
        if self.settings_version < 2 {
            // "Ask before changing GitHub" was on by default and every save wrote it, so `true`
            // here can't be told apart from a choice either. It's off by default now; turning it
            // on again after this is kept.
            self.github_confirm_writes = false;
        }
        self.settings_version = self.settings_version.max(SETTINGS_VERSION);
        self
    }

    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => Ok(toml::from_str::<Self>(&s)?.migrate()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Settings from `path`, keeping every value that can still be read, and the names of those that
    /// can't. A strict `load` fails on one bad value (a file from a newer or older Council whose field
    /// changed type, or a hand edit), and starting from the defaults then would turn the user's own
    /// choices, such as "Approve by itself: Everything", back into the defaults, for good at the next
    /// save. Here only the unreadable values take their defaults. Fails only when the file can't be read
    /// or isn't TOML at all. Never writes.
    pub fn load_lenient(path: &Path) -> Result<(Self, Vec<String>)> {
        let text = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Self::default(), vec![])),
            Err(e) => return Err(e.into()),
        };
        if let Ok(s) = toml::from_str::<Self>(&text) {
            return Ok((s.migrate(), vec![]));
        }
        let table: toml::Table = toml::from_str(&text)?;
        let mut kept = toml::Table::new();
        let mut dropped = vec![];
        for (k, v) in table {
            // Every field has a default, so each key can be tried on its own.
            let one = toml::Table::from_iter([(k.clone(), v.clone())]);
            if toml::Value::Table(one).try_into::<Self>().is_ok() {
                kept.insert(k, v);
            } else {
                dropped.push(k);
            }
        }
        Ok((toml::Value::Table(kept).try_into::<Self>()?.migrate(), dropped))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // A file this version can't read in full (see `load_lenient`) is kept beside the new one, so
        // the values it couldn't read aren't lost.
        if let Ok(old) = fs::read_to_string(path) {
            if toml::from_str::<Self>(&old).is_err() {
                fs::write(path.with_extension("toml.unreadable"), old)?;
            }
        }
        // Whatever is saved has had every migration (a value sent back without the version, say
        // by an older window, must not have its choices migrated again at the next load).
        let mut current = self.clone();
        current.settings_version = current.settings_version.max(SETTINGS_VERSION);
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(&current)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    /// Reject values the UI should never be able to set.
    pub fn validate(&self) -> Result<()> {
        let h = &self.remote_public_host;
        if !h.is_empty() && (h.len() > 253 || !h.contains('.') || h.starts_with(['.', '-']) || !h.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')) {
            bail!("The public hostname should look like council.example.com (lowercase, no https://)");
        }
        if [&self.worker_rules, &self.reviewer_rules, &self.visual_rules].iter().any(|r| r.len() > 20_000) {
            bail!("House rules are limited to 20,000 characters each");
        }
        if self.heartbeat_minutes > 1440 || !(5..=1440).contains(&self.stall_minutes) {
            bail!("Heartbeat must be 0–1440 minutes, and the stall time 5–1440 minutes");
        }
        if self.worktree_keep_days > 365 {
            bail!("Keep finished workers' folders for at most 365 days (0 = always)");
        }
        if !self.backup_repo.is_empty() && crate::github::check_repo(&self.backup_repo).is_err() {
            bail!("The backup repository should look like owner/name");
        }
        if self.backup_hours > 24 * 30 {
            bail!("Back up at least once a month (or turn scheduled backups off)");
        }
        for d in &self.devices {
            crate::devices::validate(d)?;
        }
        if !self.default_device.is_empty() && !self.devices.iter().any(|d| d.name == self.default_device) {
            bail!("Unknown device {:?}", self.default_device);
        }
        if !self.visual_device.is_empty() && !self.devices.iter().any(|d| d.name == self.visual_device) {
            bail!("Unknown device {:?}", self.visual_device);
        }
        if self.runner_units.iter().any(|p| !crate::runners::valid_pattern(p)) || self.runner_units.len() > 20 {
            bail!("Runner service patterns use letters, digits, . _ - @ and *");
        }
        if !(12..=22).contains(&self.text_size) || !(70..=175).contains(&self.ui_zoom) || self.font.len() > 40 {
            bail!("Text size must be 12–22 px and zoom 70–175%");
        }
        check_ui_preferences(&self.ui_preferences)?;
        if self.coordinator_rules.len() > 20_000 {
            bail!("Coordinator rules are limited to 20,000 characters");
        }
        if self.remote_port < 1024 {
            bail!("Council Remote's port must be 1024 or higher");
        }
        if !(1..=64).contains(&self.max_workers) {
            bail!("Workers at once must be between 1 and 64");
        }
        if !(1..=32).contains(&self.cloud_overflow_limit) {
            bail!("Cloud tasks per account must be between 1 and 32");
        }
        if !(1..=64).contains(&self.cloud_task_limit) {
            bail!("Running cloud tasks per account must be between 1 and 64");
        }
        if !theme_id_ok(&self.theme) || !theme_id_ok(&self.theme_light) || !theme_id_ok(&self.theme_dark) {
            bail!("Unknown theme");
        }
        for c in &self.command_allowlist {
            let c = c.trim();
            if c.is_empty() {
                bail!("Empty command in the allowlist");
            }
            // Claude permission rules use these characters as syntax.
            if c.contains(['(', ')', '*', ',', '\n']) {
                bail!("Allowlist entry {c:?} may not contain ( ) * , or new lines");
            }
            if FORBIDDEN_PREFIXES.iter().any(|f| c == *f || c.starts_with(&format!("{f} "))) {
                bail!("{c:?} can't be allow-listed: network and push commands always need approval");
            }
        }
        for site in &self.allowed_sites {
            if !valid_site(site) {
                bail!("{site:?} isn't a website name. Use a host like docs.godotengine.org, or *.example.com for its subdomains (no https://, paths or ports)");
            }
        }
        for p in [&self.claude_branch_pattern, &self.codex_branch_pattern] {
            if !p.contains("{slug}") || p.contains(char::is_whitespace) || p.contains("..") {
                bail!("Branch pattern {p:?} must contain {{slug}} and no spaces or '..'");
            }
        }
        for m in [&self.claude_model, &self.codex_model] {
            if !m.chars().all(|ch| ch.is_ascii_alphanumeric() || "-._[]:".contains(ch)) {
                bail!("Model name {m:?} has unexpected characters");
            }
        }
        let mut names = std::collections::HashSet::new();
        for m in &self.mcp_servers {
            m.validate()?;
            if !names.insert(&m.name) {
                bail!("Two MCP servers are named {:?}", m.name);
            }
        }
        if self.user_name.trim().is_empty() || self.user_name.len() > 64 {
            bail!("Your name must be 1 to 64 characters");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_appearance_is_persistent_and_never_replaces_old_settings_or_databases() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        let db = dir.path().join("council.db");
        let mut s = Settings::default();
        s.initialize_appearance(&file, &db).unwrap();
        s.validate().unwrap();
        assert_eq!(s, Settings::load(&file).unwrap());
        assert_eq!(s.theme, "linen-cream");
        assert_eq!(s.theme_dark, "driftwood");
        assert_eq!(s.font, "lexend");
        assert_eq!(s.text_size, 16);
        assert_eq!(s.ui_preferences["preset"].as_str(), Some("open"));
        fs::write(&file, "theme = 'paper'").unwrap();
        let mut old = Settings::load(&file).unwrap();
        old.initialize_appearance(&file, &db).unwrap();
        assert_eq!(old.theme, "paper");
        assert_eq!(fs::read_to_string(&file).unwrap(), "theme = 'paper'");
        fs::write(&db, "").unwrap();
        let missing = dir.path().join("absent.toml");
        let mut defaults = Settings::default();
        defaults.initialize_appearance(&missing, &db).unwrap();
        assert_eq!(defaults, Settings::default());
        assert!(!missing.exists());
    }

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("c/settings.toml");
        assert_eq!(Settings::load(&f).unwrap(), Settings::default());
        let mut s = Settings::default();
        s.max_workers = 5;
        s.validate().unwrap();
        s.save(&f).unwrap();
        assert_eq!(Settings::load(&f).unwrap(), s);
    }

    /// Handoffs became on by default. A file saved before that always held `false` (the old
    /// default), so it is turned on once, with nothing else changed; after that a choice to turn
    /// it off is kept, even if a window sends settings back without the version.
    #[test]
    fn handoffs_turn_on_once_for_older_files() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        assert!(Settings::default().autonomous_handoffs && Settings::default().cloud_first);
        fs::write(&f, "auto_approve = \"all\"\nautonomous_handoffs = false\nmax_workers = 6\n").unwrap();
        for s in [Settings::load(&f).unwrap(), Settings::load_lenient(&f).unwrap().0] {
            assert!(s.autonomous_handoffs);
            assert_eq!((s.auto_approve.as_str(), s.max_workers, s.settings_version), ("all", 6, SETTINGS_VERSION));
        }
        // Lenient load of a file with one unreadable value migrates too.
        fs::write(&f, "auto_approve = \"all\"\nautonomous_handoffs = false\nmax_workers = \"six\"\n").unwrap();
        let (s, dropped) = Settings::load_lenient(&f).unwrap();
        assert!(s.autonomous_handoffs && s.auto_approve == "all" && dropped == ["max_workers"]);

        // The user turns it off: kept across saves and loads.
        let mut s = Settings::load(&f.with_extension("none")).unwrap();
        s.auto_approve = "all".into();
        s.autonomous_handoffs = false;
        s.save(&f).unwrap();
        assert!(!Settings::load(&f).unwrap().autonomous_handoffs);
        // Sent back without the version (it reads as 0): saving records the current one.
        s.settings_version = 0;
        s.save(&f).unwrap();
        let back = Settings::load(&f).unwrap();
        assert!(!back.autonomous_handoffs);
        assert_eq!(back.auto_approve, "all");
    }

    /// "Ask before changing GitHub" became off by default. Files saved before that always held
    /// `true` (the old default), so it is turned off once, with Everything and the rest unchanged;
    /// a choice to turn it on afterwards is kept.
    #[test]
    fn github_asks_turn_off_once_for_older_files() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        assert!(!Settings::default().github_confirm_writes);
        for version in ["", "settings_version = 1\n"] {
            fs::write(&f, format!("auto_approve = \"all\"\ngithub_confirm_writes = true\nautonomous_handoffs = false\nmax_workers = 6\n{version}")).unwrap();
            for s in [Settings::load(&f).unwrap(), Settings::load_lenient(&f).unwrap().0] {
                assert!(!s.github_confirm_writes, "{version}");
                assert_eq!((s.auto_approve.as_str(), s.max_workers, s.settings_version), ("all", 6, SETTINGS_VERSION));
                // Version 1 already had its handoffs migration: a later "off" is kept.
                assert_eq!(s.autonomous_handoffs, version.is_empty(), "{version}");
            }
        }
        // The user turns it on again: kept across saves and loads, also when sent back without the version.
        let mut s = Settings::load(&f).unwrap();
        s.github_confirm_writes = true;
        s.save(&f).unwrap();
        assert!(Settings::load(&f).unwrap().github_confirm_writes);
        s.settings_version = 0;
        s.save(&f).unwrap();
        let back = Settings::load(&f).unwrap();
        assert!(back.github_confirm_writes);
        assert_eq!(back.auto_approve, "all");
    }

    #[test]
    fn website_names() {
        for ok in ["example.com", "docs.godotengine.org", "*.github.io", "a-b.co.uk"] {
            assert!(super::valid_site(ok), "{ok}");
        }
        for bad in ["*", "*.com.", "https://example.com", "example.com/docs", "example.com:443", "localhost", "Example.com", "*.*.x.com", "10.0.0.1", "ex ample.com", "-x.com"] {
            assert!(!super::valid_site(bad), "{bad}");
        }
    }

    #[test]
    fn rejects_dangerous_allowlist_entries() {
        for bad in ["git push", "git push origin main", "curl", "curl https://x", "cargo build:*", "a(b)"] {
            let mut s = Settings::default();
            s.command_allowlist.push(bad.into());
            assert!(s.validate().is_err(), "{bad} should be rejected");
        }
        let mut s = Settings::default();
        s.command_allowlist.push("curlew-tool check".into()); // only exact prefix words are blocked
        assert!(s.validate().is_ok());
    }

    #[test]
    fn rejects_out_of_range_cap_and_bad_patterns() {
        let mut s = Settings::default();
        s.max_workers = 0;
        assert!(s.validate().is_err());
        let mut s = Settings::default();
        s.claude_branch_pattern = "claude/{ticket}".into();
        assert!(s.validate().is_err());
    }

    #[test]
    fn mcp_servers_are_checked() {
        let ok = McpServer { name: "blender".into(), command: Some("/bin/uv".into()), args: vec!["run".into()], env: Default::default(), url: None, enabled: true };
        let mut s = Settings::default();
        s.mcp_servers = vec![ok.clone(), McpServer { name: "cascadeur".into(), command: None, url: Some("http://127.0.0.1:8765/mcp".into()), ..ok.clone() }];
        s.validate().unwrap();
        for bad in [
            McpServer { name: "has space".into(), ..ok.clone() },
            McpServer { name: "council".into(), ..ok.clone() },
            McpServer { command: None, url: None, ..ok.clone() },
            McpServer { command: None, url: Some("file:///x".into()), ..ok.clone() },
        ] {
            let mut s = Settings::default();
            s.mcp_servers = vec![bad];
            assert!(s.validate().is_err());
        }
        let mut s = Settings::default();
        s.mcp_servers = vec![ok.clone(), ok];
        assert!(s.validate().is_err(), "duplicate names");
    }

    #[test]
    fn local_leads_are_on_until_turned_off() {
        let read = |text: &str| toml::from_str::<Settings>(text).unwrap().migrate().local_leads;
        assert!(Settings::default().local_leads && read("user_name = \"Me\"\n"), "also for a file from before it existed");
        assert!(!read("local_leads = false\n"));
    }

    #[test]
    fn missing_keys_take_defaults() {
        let s: Settings = toml::from_str("max_workers = 2").unwrap();
        assert_eq!(s.max_workers, 2);
        assert_eq!(s.theme, "system");
        assert_eq!(s.theme_light, "paper");
        assert_eq!(s.theme_dark, "navy");
    }

    fn everything() -> Settings {
        Settings { auto_approve: "all".into(), github_confirm_writes: false, ..Settings::default() }
    }

    /// One value this version can't read (a hand edit, a downgrade) leaves the rest, Everything
    /// included, as the user set them; the file itself is not touched by loading.
    #[test]
    fn lenient_load_keeps_readable_values() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        let text = "auto_approve = \"all\"\ngithub_confirm_writes = false\nmax_workers = \"three\"\ntheme = \"dark\"\n";
        fs::write(&f, text).unwrap();
        assert!(Settings::load(&f).is_err());
        let (s, dropped) = Settings::load_lenient(&f).unwrap();
        assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes, s.theme.as_str()), ("all", false, "dark"));
        assert_eq!(s.max_workers, Settings::default().max_workers);
        assert_eq!(dropped, ["max_workers"]);
        assert_eq!(fs::read_to_string(&f).unwrap(), text, "loading never writes");

        assert_eq!(Settings::load_lenient(&t.path().join("none.toml")).unwrap(), (Settings::default(), vec![]));
        fs::write(&f, "auto_approve = \"all\"\nthis is not toml").unwrap();
        assert!(Settings::load_lenient(&f).is_err(), "not TOML at all: the caller decides");
    }

    /// Saving over a file this version couldn't read in full keeps the original beside it.
    #[test]
    fn save_keeps_an_unreadable_file() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        let text = "auto_approve = \"all\"\nmax_workers = { future = 1 }\n";
        fs::write(&f, text).unwrap();
        let (mut s, _) = Settings::load_lenient(&f).unwrap();
        s.user_name = "Justin".into();
        s.save(&f).unwrap();
        let copy = t.path().join("settings.toml.unreadable");
        assert_eq!(fs::read_to_string(&copy).unwrap(), text);
        assert_eq!(Settings::load(&f).unwrap(), s);
        assert_eq!(Settings::load(&f).unwrap().auto_approve, "all");
        // A readable file is simply replaced; the earlier copy stays as it was.
        s.save(&f).unwrap();
        assert_eq!(fs::read_to_string(&copy).unwrap(), text);
    }

    /// Upgrades: a file saved by an older Council lacks newer keys, whichever they are. Each missing key
    /// takes its default and every other value, Everything included, loads as saved.
    #[test]
    fn older_files_without_any_newer_key_keep_everything() {
        let mut saved = everything();
        saved.max_workers = 9;
        let full: toml::Table = toml::from_str(&toml::to_string(&saved).unwrap()).unwrap();
        for key in full.keys().filter(|k| !["auto_approve", "github_confirm_writes", "max_workers"].contains(&k.as_str())) {
            let mut older = full.clone();
            older.remove(key);
            let s: Settings = toml::Value::Table(older).try_into().unwrap_or_else(|e| panic!("without {key}: {e}"));
            assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes, s.max_workers), ("all", false, 9), "without {key}");
        }
        // The first files with approval choices had only the mode.
        let s: Settings = toml::from_str("auto_approve = \"all\"\n").unwrap();
        assert_eq!(s.auto_approve, "all");
        // Before approval choices existed: the defaults.
        let s: Settings = toml::from_str("user_name = \"Old\"\n").unwrap();
        assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes), ("reads", false));
    }

    /// Downgrades and sync with a newer computer: a newer Council may add keys or change the type of
    /// any other key. Unknown keys are ignored, and with any one other value unreadable the approval
    /// choices still load as saved.
    #[test]
    fn newer_files_keep_everything() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        let full: toml::Table = toml::from_str(&toml::to_string(&everything()).unwrap()).unwrap();
        let mut newer = full.clone();
        newer.insert("approval_profiles".into(), toml::Value::Table(toml::Table::from_iter([("mode".to_string(), toml::Value::from("all"))])));
        newer.insert("future_flag".into(), toml::Value::from(true));
        let s: Settings = toml::Value::Table(newer).try_into().unwrap();
        assert_eq!(s, everything(), "unknown keys are ignored");
        for key in full.keys().filter(|k| !["auto_approve", "github_confirm_writes"].contains(&k.as_str())) {
            let mut changed = full.clone();
            let other_type = if key == "ui_preferences" { toml::Value::from("v2") } else { toml::Value::Table(toml::Table::from_iter([("v2".to_string(), toml::Value::from(1))])) };
            changed.insert(key.clone(), other_type);
            fs::write(&f, toml::to_string(&changed).unwrap()).unwrap();
            let (s, dropped) = Settings::load_lenient(&f).unwrap();
            assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes), ("all", false), "{key} changed type");
            assert_eq!(dropped, [key.clone()]);
        }
    }

    #[test]
    fn theme_values() {
        for t in ["system", "light", "dark", "navy", "paper", "hc-light", "forest"] {
            let mut s = Settings::default();
            s.theme = t.into();
            assert!(s.validate().is_ok(), "{t}");
        }
        let mut s = Settings::default();
        s.theme = "Brown theme!".into();
        assert!(s.validate().is_err());
        let mut s = Settings::default();
        s.theme_dark = "".into();
        assert!(s.validate().is_err());
        // Settings files from before themes still load and validate.
        let s: Settings = toml::from_str("theme = \"dark\"").unwrap();
        assert!(s.validate().is_ok());
    }

    /// Every setting except the record, to show that it leaves them alone.
    fn others(s: &Settings) -> Settings {
        Settings { ui_preferences: toml::Table::new(), ..s.clone() }
    }

    /// Choices the user made before the record existed, none of them a default.
    const CHOSEN: &str = "auto_approve = \"all\"\ngithub_confirm_writes = true\nsettings_version = 2\nmax_workers = 9\n\
        theme = \"forest\"\ntheme_light = \"hc-light\"\ntheme_dark = \"dark\"\nfont = \"atkinson\"\ntext_size = 18\nui_zoom = 120\n\
        backup_repo = \"me/backup\"\nsync = true\ndevice_name = \"desk\"\n";

    const RECORD: &str = r#"
        [ui_preferences]
        version = 1
        preset = "open"
        [ui_preferences.typography]
        weight = 550
        line_height = 175
        letter_spacing = 20
        word_spacing = 100
        [ui_preferences.projects.p1]
        theme = "navy"
        font = "lexend"
        text_size = 16
        weight = 500
        [ui_preferences.projects."a.b \"c\" é"]
        line_height = 200
    "#;

    /// JSON after JavaScript's JSON.parse and JSON.stringify: every number becomes an f64 and is written
    /// with the fewest digits that name it, whole ones below 1e21 without a fraction or exponent.
    fn javascript(v: serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match v {
            Value::Number(n) => {
                let f = n.as_f64().unwrap() + 0.0; // -0 is written as 0
                serde_json::from_str(&if f.abs() < 1e21 { format!("{f}") } else { format!("{f:e}") }).unwrap()
            }
            Value::Array(a) => a.into_iter().map(javascript).collect(),
            Value::Object(o) => o.into_iter().map(|(k, v)| (k, javascript(v))).collect(),
            v => v,
        }
    }

    /// What the front end gets and sends back, as `settings_get` and `settings_set` do.
    fn try_through_the_front_end(s: &Settings) -> serde_json::Result<Settings> {
        serde_json::from_value(javascript(serde_json::from_str(&serde_json::to_string(s)?)?))
    }

    fn through_the_front_end(s: &Settings) -> Settings {
        try_through_the_front_end(s).unwrap()
    }

    #[test]
    fn ui_preferences_start_empty_and_are_always_written() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        let new = Settings::load(&f).unwrap();
        assert!(new.ui_preferences.is_empty());
        assert_eq!((new.theme.as_str(), new.font.as_str(), new.text_size), ("system", "inter", 15), "the look of a new install hasn't changed");

        // A file from before the record: every choice stays, and nothing is invented.
        fs::write(&f, CHOSEN).unwrap();
        let old = Settings::load(&f).unwrap();
        assert_eq!(Settings::load_lenient(&f).unwrap(), (old.clone(), vec![]));
        assert!(old.ui_preferences.is_empty());
        assert_eq!(fs::read_to_string(&f).unwrap(), CHOSEN, "loading never writes");
        old.validate().unwrap();

        for s in [new, old] {
            assert_eq!(serde_json::to_value(&s).unwrap()["ui_preferences"], serde_json::json!({}));
            s.save(&f).unwrap();
            let saved: toml::Table = toml::from_str(&fs::read_to_string(&f).unwrap()).unwrap();
            assert_eq!(saved["ui_preferences"], toml::Value::Table(toml::Table::new()));
            assert_eq!(through_the_front_end(&Settings::load(&f).unwrap()), s);
        }
    }

    #[test]
    fn ui_preferences_survive_saves_and_leave_the_rest_alone() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        fs::write(&f, CHOSEN).unwrap();
        let before = Settings::load(&f).unwrap();
        fs::write(&f, format!("{CHOSEN}{RECORD}")).unwrap();
        let s = Settings::load(&f).unwrap();
        s.validate().unwrap();
        assert_eq!(others(&s), before);
        let record = &s.ui_preferences;
        assert_eq!(record["preset"].as_str(), Some("open"));
        assert_eq!(record["typography"]["word_spacing"].as_integer(), Some(100));
        assert_eq!(record["projects"]["p1"]["theme"].as_str(), Some("navy"));
        assert_eq!(record["projects"]["a.b \"c\" é"]["line_height"].as_integer(), Some(200));

        // Reload, a trip through the front end, and changing something else: the record stays.
        let mut now = s.clone();
        for workers in [2, 3] {
            now = through_the_front_end(&now);
            now.max_workers = workers;
            now.validate().unwrap();
            now.save(&f).unwrap();
            assert_eq!(Settings::load(&f).unwrap(), now);
            assert_eq!(now.ui_preferences, s.ui_preferences);
            assert_eq!(others(&now), Settings { max_workers: workers, ..before.clone() });
        }
        assert!(!f.with_extension("toml.unreadable").exists());
    }

    /// Unknown versions, keys and values belong to the front end and are kept, not judged.
    #[test]
    fn ui_preferences_from_a_newer_council_are_kept() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        for record in [
            "version = 99\npreset = \"galaxy\"\nmotion = { level = 0.5, on = true }\nstops = [1, [2, 3], { at = \"x\" }]\nsince = 2027-01-02T03:04:05Z",
            "version = \"two\"\ntypography = \"big\"",
            "version = 1\ntypography = { weight = 9999, line_height = \"tall\", optical_size = 3 }\nprojects = { p1 = 7 }",
            "typography = { weight = 500 }",
        ] {
            let record: toml::Table = toml::from_str(record).unwrap();
            let mut s: Settings = toml::from_str(CHOSEN).unwrap();
            s.ui_preferences = record.clone();
            s.validate().unwrap_or_else(|e| panic!("{record}: {e}"));
            through_the_front_end(&s).save(&f).unwrap();
            let back = Settings::load(&f).unwrap();
            assert_eq!(back.ui_preferences, record);
            assert_eq!(others(&back), others(&s));
        }
    }

    fn nested(levels: usize) -> toml::Value {
        (1..levels).fold(toml::Value::Table(toml::Table::new()), |v, _| toml::Value::Table(toml::Table::from_iter([("d".to_string(), v)])))
    }

    /// Records no save accepts. In a file (a hand edit, another computer) they cost only themselves: the
    /// other settings load and can still be saved, and the original stays beside the new file.
    #[test]
    fn bad_ui_preferences_are_refused_without_touching_other_settings() {
        let one = |v: toml::Value| toml::Table::from_iter([("x".to_string(), v)]);
        let table = |v: toml::Value| v.as_table().unwrap().clone();
        let mut s: Settings = toml::from_str(CHOSEN).unwrap();
        for ok in [one("x".repeat(UI_PREFERENCES_MAX_BYTES - 100).into()), table(nested(UI_PREFERENCES_MAX_DEPTH))] {
            s.ui_preferences = ok;
            s.validate().unwrap();
        }

        let t = tempfile::tempdir().unwrap();
        let refused = [
            one("x".repeat(UI_PREFERENCES_MAX_BYTES).into()),
            table(nested(UI_PREFERENCES_MAX_DEPTH + 1)),
            one(f64::NAN.into()),
            one(toml::Value::Array(vec![f64::INFINITY.into()])),
        ];
        for (i, record) in refused.iter().enumerate() {
            s.ui_preferences = record.clone();
            assert!(s.validate().is_err(), "{i}");
        }
        let wrong_type = ["\"open\"", "3", "[1, 2]"].map(|v| format!("ui_preferences = {v}\n{CHOSEN}"));
        let files = refused.iter().map(|r| format!("{CHOSEN}{}", toml::to_string(&toml::Table::from_iter([("ui_preferences".to_string(), toml::Value::Table(r.clone()))])).unwrap()));
        let before: Settings = toml::from_str(CHOSEN).unwrap();
        for (i, text) in files.chain(wrong_type).enumerate() {
            let f = t.path().join(format!("{i}/settings.toml"));
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, &text).unwrap();
            assert!(Settings::load(&f).is_err(), "{i}");
            let (mut s, dropped) = Settings::load_lenient(&f).unwrap();
            assert_eq!(dropped, ["ui_preferences"], "{i}");
            assert_eq!(s, before, "{i}");
            assert_eq!(fs::read_to_string(&f).unwrap(), text, "{i}: loading never writes");
            s.max_workers = 2;
            s.validate().unwrap();
            s.save(&f).unwrap();
            assert_eq!(Settings::load(&f).unwrap(), s, "{i}");
            assert_eq!(fs::read_to_string(f.with_extension("toml.unreadable")).unwrap(), text, "{i}");
        }

        // The same from the front end: the whole save is refused, before anything is written.
        let json = |record: serde_json::Value| {
            let mut v = serde_json::to_value(&before).unwrap();
            v["ui_preferences"] = record;
            serde_json::from_value::<Settings>(v)
        };
        assert!(json(serde_json::json!({ "version": 1 })).is_ok());
        for bad in [serde_json::json!(null), serde_json::json!("open"), serde_json::json!([]), serde_json::json!({ "x": null }), serde_json::json!({ "x": u64::MAX }), serde_json::json!({ "x": "y".repeat(UI_PREFERENCES_MAX_BYTES) }), serde_json::to_value(nested(UI_PREFERENCES_MAX_DEPTH + 1)).unwrap()] {
            assert!(json(bad.clone()).is_err(), "{:.60}", bad.to_string());
        }
    }

    /// The record holding `v` at the top level, in a table and in arrays.
    fn holding(v: &toml::Value) -> [toml::Table; 3] {
        let one = |v: toml::Value| toml::Table::from_iter([("x".to_string(), v), ("version".to_string(), 99.into())]);
        [one(v.clone()), one(toml::Value::Table(one(v.clone()))), one(toml::Value::Array(vec![toml::Value::Array(vec![v.clone()])]))]
    }

    /// The front end sends every setting back with each save, so a number JavaScript would round must
    /// not get that far: it is kept exactly or refused, never changed.
    #[test]
    fn ui_preferences_keep_or_refuse_large_numbers() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settings.toml");
        let before: Settings = toml::from_str(CHOSEN).unwrap();
        let max = UI_PREFERENCES_MAX_NUMBER;
        for v in [max, -max, 0] {
            for record in holding(&v.into()) {
                let mut s = Settings { ui_preferences: record.clone(), ..before.clone() };
                s.validate().unwrap();
                s.save(&f).unwrap();
                s = through_the_front_end(&Settings::load(&f).unwrap());
                s.max_workers = 2;
                s.validate().unwrap();
                s.save(&f).unwrap();
                assert_eq!(Settings::load(&f).unwrap(), Settings { ui_preferences: record, max_workers: 2, ..before.clone() }, "{v}");
            }
        }

        let whole = [max + 1, -max - 1, max + 2, -max - 2, 1_152_921_504_606_846_977, i64::MAX, i64::MIN].map(toml::Value::from);
        let floats = [max as f64 + 1.0, -(max as f64) - 1.0, 1e19, -1e19, 1e300].map(toml::Value::from);
        for (i, v) in whole.iter().chain(&floats).enumerate() {
            for (j, record) in holding(v).into_iter().enumerate() {
                let bad = Settings { ui_preferences: record.clone(), ..before.clone() };
                assert!(bad.validate().is_err(), "{v}");
                let f = t.path().join(format!("{i}-{j}/settings.toml"));
                fs::create_dir_all(f.parent().unwrap()).unwrap();
                let text = toml::to_string(&bad).unwrap();
                fs::write(&f, &text).unwrap();
                assert!(Settings::load(&f).is_err(), "{v}");
                let (s, dropped) = Settings::load_lenient(&f).unwrap();
                assert_eq!((&s, dropped), (&before, vec!["ui_preferences".to_string()]), "{v}");
                let mut s = through_the_front_end(&s);
                s.max_workers = 2;
                s.validate().unwrap();
                s.save(&f).unwrap();
                assert_eq!(Settings::load(&f).unwrap(), Settings { max_workers: 2, ..before.clone() }, "{v}");
                assert_eq!(fs::read_to_string(f.with_extension("toml.unreadable")).unwrap(), text, "{v}");
            }
        }

        // The stand-in for JavaScript does what a real one does with these.
        let js = |v: i64| javascript(v.into()).to_string();
        assert_eq!([js(max + 2), js(1_152_921_504_606_846_977), js(i64::MAX)], ["9007199254740992", "1152921504606847000", "9223372036854776000"]);
        assert_eq!([javascript(1.0.into()), javascript((-0.0).into()), javascript(0.5.into())], [serde_json::json!(1), 0.into(), 0.5.into()]);
    }
}
