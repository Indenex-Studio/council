//! The Design Studio's back end: read-only copies of the folders a person imports (`import`), and what
//! people write about them (`store`). Nothing is ever written back to a source folder. The shapes are the
//! ones in src/lib/design/types.ts.

pub mod evidence;
pub mod import;
pub mod plan;
pub mod store;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    /// json | csv | markdown | image | video
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Revision {
    pub id: String,
    pub label: String,
    pub imported_at: i64,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub id: String,
    /// note | decision | preset | stage
    pub kind: String,
    pub subject: Option<String>,
    pub revision: String,
    pub data: serde_json::Value,
    pub by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewEntry {
    pub id: Option<String>,
    pub kind: String,
    pub subject: Option<String>,
    pub revision: String,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct DesignState {
    pub enabled: bool,
    pub current: Option<String>,
    pub revisions: Vec<Revision>,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportPreview {
    pub revision: String,
    pub label: String,
    pub files: usize,
    pub bytes: u64,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub renamed: Vec<(String, String)>,
    pub skipped: Vec<Skipped>,
    pub same: bool,
}

#[cfg(test)]
mod tests;
