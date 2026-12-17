//! User settings in `~/.config/council/settings.toml`. Accounts live in SQLite, not here.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Full path to `claude`; empty = find on PATH.
    pub claude_path: String,
    /// Full path to `codex`; empty = find on PATH.
    pub codex_path: String,
    /// Workers allowed to run at once; extra spawns queue.
    pub max_workers: u32,
    /// Shell command prefixes a worker may run under "Edit in worktree" (Claude `Bash(<x>:*)` rules).
    pub command_allowlist: Vec<String>,
    /// "system", "light" or "dark".
    pub theme: String,
    pub github_enabled: bool,
    pub notifications: bool,
    /// Branch name pattern per backend. `{ticket}` and `{slug}` are filled in.
    pub claude_branch_pattern: String,
    pub codex_branch_pattern: String,
    /// Optional model override per backend (empty = the CLI's default).
    pub claude_model: String,
    pub codex_model: String,
    /// The user's display name, used to label their messages in worker histories.
    pub user_name: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            claude_path: String::new(),
            codex_path: String::new(),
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
            github_enabled: false,
            notifications: true,
            claude_branch_pattern: "claude/{ticket}-{slug}".into(),
            codex_branch_pattern: "codex/{ticket}-{slug}".into(),
            claude_model: String::new(),
            codex_model: String::new(),
            user_name: "User".into(),
        }
    }
}

/// Commands that must never be allow-listed, whatever the user types.
const FORBIDDEN_PREFIXES: &[&str] = &["git push", "curl", "wget", "ssh", "scp", "nc", "sudo", "rm -rf /"];

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => Ok(toml::from_str(&s)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(self)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    /// Reject values the UI should never be able to set.
    pub fn validate(&self) -> Result<()> {
        if !(1..=16).contains(&self.max_workers) {
            bail!("Workers at once must be between 1 and 16");
        }
        if !["system", "light", "dark"].contains(&self.theme.as_str()) {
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
    fn missing_keys_take_defaults() {
        let s: Settings = toml::from_str("max_workers = 2").unwrap();
        assert_eq!(s.max_workers, 2);
        assert_eq!(s.theme, "system");
    }
}
