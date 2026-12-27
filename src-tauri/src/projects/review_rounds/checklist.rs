//! What a full review has to cover: every requirement, the user's later decisions, every changed
//! file, earlier findings, and what applies to any change.

use super::decisions::Note;
use serde::{Deserialize, Serialize};

/// More requirements than this are grouped, never dropped.
const MOST_REQUIREMENTS: usize = 60;
/// More changed files than this are checked folder by folder.
pub const MOST_FILES: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Requirement,
    /// Something the user or the coordinator told the worker or decided later.
    Decision,
    File,
    /// A finding of an earlier review of this job.
    Earlier,
    Standing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub kind: Kind,
    pub text: String,
}

/// The items that apply to any change.
pub const STANDING: [(&str, &str); 6] = [
    ("proof", "Every build, test and proof the project requires of a reviewer, run by you on exactly this commit. The worker's own report is only a claim."),
    ("rules", "The house rules, the project instructions and the repository's own rules (AGENTS.md, CLAUDE.md, COORDINATION.md)."),
    ("upgrades", "Upgrades and saved data: existing installations, settings, stored data, migrations, and work that was under way during an update."),
    ("permissions", "Permissions and security: access, approvals, secrets, untrusted input, and that no check, test or limit was weakened, skipped or faked."),
    ("downstream", "Everything that uses what changed: callers, other platforms and providers, saved formats, documentation."),
    ("instances", "For every problem found, the whole repository was searched for other instances, and each one is in `locations`."),
];

/// The checklist of one review round, as saved with it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Spec {
    pub head: String,
    /// The excerpts were made safe for a cloud environment.
    #[serde(default)]
    pub cloud: bool,
    /// The assignment with its requirements numbered in place.
    #[serde(default)]
    pub task: String,
    /// Everything but the changed files.
    pub checks: Vec<Check>,
    #[serde(default)]
    pub notes: Vec<Note>,
    /// None while Council couldn't read them from GitHub.
    pub files: Option<Vec<String>>,
    pub tree: Option<String>,
    /// Numbers Council gave to findings of this job.
    #[serde(default)]
    pub known_findings: Vec<i64>,
}

impl Spec {
    pub fn check(&self, id: &str) -> Option<Kind> {
        self.kind_in(id, self.files.as_deref().unwrap_or_default())
    }

    pub fn kind_of(&self, id: &str) -> Option<Kind> {
        self.check(id)
    }

    pub fn kind_in(&self, id: &str, files: &[String]) -> Option<Kind> {
        self.checks.iter().find(|c| c.id == id).map(|c| c.kind).or_else(|| file_ids(files).iter().any(|f| f == id).then_some(Kind::File))
    }

    /// Every id a report has to answer.
    pub fn ids(&self, files: &[String]) -> Vec<String> {
        self.checks.iter().map(|c| c.id.clone()).chain(file_ids(files)).collect()
    }

    /// What replaced this decision, if it was replaced.
    pub fn superseded(&self, id: &str) -> Option<&str> {
        self.notes.iter().find(|n| n.id == id)?.superseded_by.as_deref()
    }

    /// Add later decisions: each still standing one becomes an item, and a replaced one stops being one.
    pub fn add_notes(&mut self, notes: Vec<Note>) {
        for n in &notes {
            let known = self.checks.iter().position(|c| c.id == n.id);
            match (known, &n.superseded_by) {
                (Some(at), Some(_)) => {
                    self.checks.remove(at);
                }
                (None, None) => self.checks.push(Check { id: n.id.clone(), kind: Kind::Decision, text: n.text() }),
                _ => {}
            }
        }
        self.notes = notes;
    }
}

/// `file:<path>` for each changed file, or `file:<folder>/` when there are very many.
pub fn file_ids(files: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = if files.len() > MOST_FILES {
        files.iter().map(|f| format!("file:{}/", f.rsplit_once('/').map(|(d, _)| d).unwrap_or("."))).collect()
    } else {
        files.iter().map(|f| format!("file:{f}")).collect()
    };
    ids.sort();
    ids.dedup();
    ids
}

/// The assignment with `[REQ-n]` before each requirement, and those requirements. All of the text
/// stays: a sentence too many costs the reviewer a line, one too few hides an omission.
pub fn requirements(task: &str) -> (String, Vec<Check>) {
    let mut parts: Vec<String> = vec![];
    let (mut fenced, mut heading) = (false, false);
    for line in task.split_inclusive('\n') {
        let t = line.trim();
        let fence = t.starts_with("```");
        let bullet = t.starts_with(['-', '*', '+', '•']) || t.split_once(['.', ')']).is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let continues = fenced || fence || t.is_empty() || (line.starts_with([' ', '\t']) && !bullet) || heading;
        if fence {
            fenced = !fenced;
        }
        if continues && !parts.is_empty() {
            parts.last_mut().unwrap().push_str(line);
            heading = heading && t.is_empty();
            continue;
        }
        parts.extend(if fence { vec![line.to_string()] } else { sentences(line) });
        heading = !fence && (t.ends_with(':') || t.starts_with('#'));
    }
    if parts.len() > MOST_REQUIREMENTS {
        let size = parts.len().div_ceil(MOST_REQUIREMENTS);
        parts = parts.chunks(size).map(|c| c.concat()).collect();
    }
    if parts.is_empty() {
        parts.push("(The assignment has no text: judge the commit by its title.)".into());
    }
    let mut out = String::new();
    let mut checks = vec![];
    for (i, p) in parts.iter().enumerate() {
        let id = format!("REQ-{}", i + 1);
        let start = p.len() - p.trim_start().len();
        out.push_str(&format!("{}[{id}] {}", &p[..start], &p[start..]));
        checks.push(Check { id, kind: Kind::Requirement, text: p.trim().to_string() });
    }
    (out, checks)
}

/// A line cut after each sentence. Nothing is lost: the pieces add up to the line.
fn sentences(line: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let (mut out, mut start) = (vec![], 0);
    for w in chars.windows(3) {
        let [(_, end), (at, gap), (_, next)] = [w[0], w[1], w[2]];
        // "1. Keep" is a number, not a sentence.
        let numbered = line[start..=at].trim().trim_end_matches('.').bytes().all(|b| b.is_ascii_digit());
        if matches!(end, '.' | '!' | '?') && gap == ' ' && next.is_uppercase() && !numbered {
            out.push(line[start..=at].to_string());
            start = at + 1;
        }
    }
    out.push(line[start..].to_string());
    out
}
