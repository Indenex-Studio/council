//! Where Council keeps things, and the checks that keep paths inside those places.

use anyhow::{anyhow, bail, Context, Result};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Root folders. Built once at start-up; tests build their own under a temp dir.
#[derive(Debug, Clone)]
pub struct Paths {
    /// `~/.local/share/council`: SQLite database and project folders.
    pub data: PathBuf,
    /// `~/.config/council`: settings.toml.
    pub config: PathBuf,
    /// `$XDG_RUNTIME_DIR/council` (mode 0700): chat-seat temp folders, later the MCP socket.
    pub runtime: PathBuf,
    pub home: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let home = dirs::home_dir().context("no home directory")?;
        let data = dirs::data_dir().unwrap_or_else(|| home.join(".local/share")).join("council");
        let config = dirs::config_dir().unwrap_or_else(|| home.join(".config")).join("council");
        let runtime = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(d) if !d.is_empty() => PathBuf::from(d).join("council"),
            // Fallback keeps the same privacy: a 0700 folder we own.
            _ => data.join("run"),
        };
        Ok(Self { data, config, runtime, home })
    }

    pub fn under(root: &Path) -> Self {
        Self {
            data: root.join("data"),
            config: root.join("config"),
            runtime: root.join("run"),
            home: root.join("home"),
        }
    }

    pub fn ensure(&self) -> Result<()> {
        // Chats and settings are private: 0700 like the CLIs' own folders.
        for d in [&self.data, &self.config, &self.runtime] {
            private_dir(d).with_context(|| format!("creating {}", d.display()))?;
        }
        fs::create_dir_all(self.projects())?;
        Ok(())
    }

    pub fn db(&self) -> PathBuf {
        self.data.join("council.db")
    }
    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.toml")
    }
    pub fn projects(&self) -> PathBuf {
        self.data.join("projects")
    }

    /// A fresh, empty, private folder for a chat seat or a setup check.
    pub fn new_scratch(&self, prefix: &str) -> Result<PathBuf> {
        let d = self.runtime.join("seats").join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        private_dir(&d)?;
        Ok(d)
    }
}

/// Create a folder (and parents) with mode 0700, and fix the mode if it already exists.
pub fn private_dir(p: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(p)?;
    fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Expand a leading `~/` against `home`.
pub fn expand_tilde(input: &str, home: &Path) -> PathBuf {
    if input == "~" {
        home.to_path_buf()
    } else if let Some(rest) = input.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(input)
    }
}

/// Check a user-supplied account folder: absolute after `~` expansion, no `..`, and an existing
/// directory. Council never reads anything inside it.
pub fn validate_account_folder(input: &str, home: &Path) -> Result<PathBuf> {
    let p = expand_tilde(input.trim(), home);
    if !p.is_absolute() {
        bail!("Folder must be an absolute path (or start with ~/)");
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        bail!("Folder must not contain '..'");
    }
    if !p.is_dir() {
        bail!("{} is not an existing folder. Sign in once with the CLI to create it.", p.display());
    }
    Ok(p)
}

/// Check a user-supplied executable path: absolute, a regular file, executable.
pub fn validate_executable(input: &str, home: &Path) -> Result<PathBuf> {
    let p = expand_tilde(input.trim(), home);
    if !p.is_absolute() {
        bail!("Program path must be absolute");
    }
    let meta = fs::metadata(&p).map_err(|_| anyhow!("{} does not exist", p.display()))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        bail!("{} is not an executable file", p.display());
    }
    Ok(p)
}

/// Resolve `candidate` and make sure it stays inside `root` (both canonicalized).
#[allow(dead_code)] // used from milestone 4 on (files, artifacts)
pub fn ensure_within(root: &Path, candidate: &Path) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let full = if candidate.is_absolute() { candidate.to_path_buf() } else { root.join(candidate) };
    let full = full.canonicalize()?;
    if !full.starts_with(&root) {
        bail!("path escapes {}", root.display());
    }
    Ok(full)
}

/// Find a program on `PATH` (no shell involved).
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|c| fs::metadata(c).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expansion() {
        let home = Path::new("/home/u");
        assert_eq!(expand_tilde("~/.claude-new", home), PathBuf::from("/home/u/.claude-new"));
        assert_eq!(expand_tilde("~", home), PathBuf::from("/home/u"));
        assert_eq!(expand_tilde("/x/y", home), PathBuf::from("/x/y"));
    }

    #[test]
    fn account_folder_rules() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        fs::create_dir(home.join(".claude-new")).unwrap();
        assert!(validate_account_folder("~/.claude-new", home).is_ok());
        assert!(validate_account_folder("relative/dir", home).is_err());
        assert!(validate_account_folder("~/missing", home).is_err());
        assert!(validate_account_folder("~/.claude-new/../.claude-new", home).is_err());
    }

    #[test]
    fn within_root() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("files");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "x").unwrap();
        fs::write(t.path().join("secret"), "x").unwrap();
        assert!(ensure_within(&root, Path::new("a.txt")).is_ok());
        assert!(ensure_within(&root, Path::new("../secret")).is_err());
        assert!(ensure_within(&root, &t.path().join("secret")).is_err());
    }

    #[test]
    fn scratch_is_private() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let s = p.new_scratch("check").unwrap();
        assert_eq!(fs::metadata(&s).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::read_dir(&s).unwrap().count(), 0);
    }
}
