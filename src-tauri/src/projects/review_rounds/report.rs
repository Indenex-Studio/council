//! The report a full review ends with, and whether it is complete. Pure: no store, no network.
//!
//! A report is a JSON object. A local reviewer passes it to `record_review`; a cloud reviewer puts it
//! in a fenced `council-review` block above its `COUNCIL_VERDICT` line.

use super::checklist::{Kind, Spec};
use super::proof::{cut_off, not_run, unattributed, runs, runs as runs_all, shows, tells_of_failure, tests_passed, Shows};
use crate::projects::cloud::{Outcome, VERDICT_PREFIX};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: u32 = 1;
const FENCE: &str = "```council-review";
/// The same words can be the evidence for this many items, and no more.
const SAME_EVIDENCE: usize = 3;

/// Problems that always block. `other` is the only kind of a follow-up.
pub const BLOCKING: [&str; 10] = [
    "crash", "data_damage", "security", "cheating", "broken_feature", "broken_build", "broken_upgrade", "unmet_requirement", "false_proof", "rule_violation",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    pub commit: String,
    pub verdict: String,
    pub checks: Vec<Entry>,
    pub proof: Proof,
    pub findings: Vec<Finding>,
}

/// What was done about one item of the checklist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// checked, blocked or not_applicable
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evidence: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Proof {
    /// The git tree the runs tested.
    #[serde(default)]
    pub tree: String,
    #[serde(default)]
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub command: String,
    /// passed or failed
    #[serde(default)]
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub summary: String,
}

impl Report {
    /// The numbers of the earlier findings that couldn't be checked.
    pub fn blocked_findings(&self) -> BTreeSet<i64> {
        self.checks.iter().filter(|e| e.status == "blocked").filter_map(|e| r_number(&e.id)).collect()
    }
}

impl Run {
    pub fn passed(&self) -> bool {
        self.result == "passed" && self.exit_code == Some(0)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Finding {
    /// The reviewer's own name for it, or the `R` number Council gave it before.
    #[serde(default)]
    pub id: String,
    /// The checklist item it belongs to.
    #[serde(default)]
    pub check: String,
    /// blocking or follow_up
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub locations: Vec<String>,
    #[serde(default)]
    pub reproduction: String,
    #[serde(default)]
    pub acceptance: String,
}

impl Finding {
    pub fn blocking(&self) -> bool {
        self.severity != "follow_up"
    }

    /// The number Council gave this finding in an earlier review of the same job.
    pub fn known(&self) -> Option<i64> {
        r_number(&self.id)
    }

    /// Enough to keep: what is wrong and where.
    pub fn usable(&self) -> bool {
        !self.title.trim().is_empty() && self.locations.iter().any(|l| !l.trim().is_empty())
    }
}

pub fn r_number(id: &str) -> Option<i64> {
    let id = id.trim();
    // Only as Council writes it: `R01` is no other name for `R1`.
    id.strip_prefix('R')?.parse().ok().filter(|n| *n > 0 && id == format!("R{n}"))
}

/// A cloud reviewer's message, taken apart.
#[derive(Debug, Default)]
pub struct Message {
    /// The reviewer's own words: everything above the report.
    pub summary: String,
    pub report: Option<String>,
    pub problems: Vec<String>,
}

/// Split a message into its words and its report block. The verdict line itself is read by
/// `cloud::parse_verdict`; here only another, different one counts, as a contradiction.
pub fn split(text: &str) -> Message {
    let mut out = Message::default();
    let (mut words, mut block, mut inside, mut after) = (vec![], vec![], false, vec![]);
    let mut blocks = 0;
    for line in text.lines() {
        if inside {
            if line.trim() == "```" {
                inside = false;
            } else {
                block.push(line);
            }
        } else if line.trim() == FENCE {
            blocks += 1;
            block.clear();
            inside = true;
        } else if blocks == 0 {
            words.push(line);
        } else {
            after.push(line);
        }
    }
    if blocks > 1 {
        out.problems.push("The message has more than one council-review block. Give exactly one.".into());
    }
    if inside {
        out.problems.push("The council-review block isn't closed with ``` on a line of its own.".into());
    }
    let verdicts: BTreeSet<String> = words.iter().chain(&after).map(|l| l.trim().trim_matches('`').trim()).filter(|l| l.starts_with(VERDICT_PREFIX)).map(|l| l.replace('`', "").to_ascii_uppercase()).collect();
    if verdicts.len() > 1 {
        out.problems.push("The message has COUNCIL_VERDICT lines that contradict each other.".into());
    }
    out.summary = words.iter().filter(|l| !l.trim().trim_matches('`').trim().starts_with(VERDICT_PREFIX)).copied().collect::<Vec<_>>().join("\n").trim().to_string();
    if blocks == 0 {
        out.problems.push("The message has no council-review block.".into());
    } else {
        out.report = Some(block.join("\n"));
    }
    out
}

/// A message that tries to hand in a review: the verdict it names anywhere, its report, and what is
/// wrong with its form. None when it has neither.
pub fn attempt(text: &str) -> Option<(Option<Outcome>, Option<String>, Vec<String>)> {
    let named: Vec<&str> = text.lines().map(|l| l.trim().trim_matches(['`', '*', ' '])).filter(|l| l.starts_with(VERDICT_PREFIX)).collect();
    if named.is_empty() && !text.lines().any(|l| l.trim().starts_with(FENCE)) {
        return None;
    }
    let m = split(text);
    let says = |w: &str| named.iter().any(|l| l[VERDICT_PREFIX.len()..].to_ascii_uppercase().split(|c: char| !c.is_ascii_alphabetic()).any(|x| x.starts_with(w)));
    // The most careful reading, when it names several.
    let said = if says("FAIL") { Some(Outcome::Fail) } else if says("BLOCKED") { Some(Outcome::Blocked) } else if says("PASS") { Some(Outcome::Pass) } else { None };
    Some((said, m.report, m.problems))
}

pub fn parse(json: &str) -> Result<Report, String> {
    serde_json::from_str(json).map_err(|e| format!("The report can't be read as JSON of version {VERSION}: {e}."))
}

pub fn word(o: Outcome) -> &'static str {
    match o {
        Outcome::Pass => "PASS",
        Outcome::Fail => "FAIL",
        Outcome::Blocked => "BLOCKED",
    }
}

/// Words that say something was looked at, and not what was seen.
const EMPTY_WORDS: &[&str] = &[
    "a", "all", "and", "any", "approved", "as", "checked", "clean", "complete", "completed", "correct", "done", "everything", "expected", "fine", "found", "good", "it", "is",
    "in", "inspected", "issue", "issues", "lgtm", "looked", "looks", "na", "no", "none", "not", "nothing", "of", "ok", "okay", "pass", "passed", "passes", "problem", "problems",
    "read", "reviewed", "see", "seems", "tbd", "the", "this", "todo", "verified", "was", "were", "with", "works", "yes", "file", "code", "change", "changes", "requirement", "item",
];

/// Says something about this item. "Looks good" doesn't.
pub fn says_something(text: &str) -> bool {
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).filter(|w| !EMPTY_WORDS.contains(&w.as_str())).count();
    text.trim().chars().count() >= 15 && words >= 2
}

/// Which items of the checklist this report answers properly. Kept from an unfinished review.
pub fn covered(spec: &Spec, r: &Report) -> Vec<String> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &r.checks {
        *seen.entry(e.id.trim()).or_default() += 1;
    }
    r.checks.iter().filter(|e| e.status == "checked" && seen[e.id.trim()] == 1 && says_something(&e.evidence) && spec.check(e.id.trim()).is_some()).map(|e| e.id.trim().to_string()).collect()
}

/// Everything that keeps this report from counting. Empty for a complete one. `verdict` and `sha`
/// come from the verdict line or the `record_review` arguments.
pub fn problems(spec: &Spec, r: &Report, verdict: Outcome, sha: &str) -> Vec<String> {
    let mut out = vec![];
    if r.version != VERSION {
        out.push(format!("The report says version {}; this review needs version {VERSION}.", r.version));
    }
    if r.commit != sha {
        out.push(format!("The report is about commit {:?}, but the verdict names {sha}.", r.commit));
    }
    if sha != spec.head {
        out.push(format!("The checklist is for commit {}, but the verdict names {sha}.", spec.head));
    }
    if r.verdict != word(verdict) {
        out.push(format!("The report's verdict is {:?}, but the verdict given with it is {}.", r.verdict, word(verdict)));
    }
    let Some(files) = &spec.files else {
        out.push("Council couldn't list the files this commit changes, so it can't tell whether the review is complete.".into());
        return out;
    };
    let Some(tree) = &spec.tree else {
        out.push("Council couldn't read this commit's git tree, so it can't check the proof.".into());
        return out;
    };
    coverage(spec, r, files, &mut out);
    if spec.commands.is_none() {
        out.push("Council couldn't read the repository's rules, so it can't tell which builds and tests the review needs.".into());
        return out;
    }
    proof(spec, r, tree, verdict, &mut out);
    findings(spec, r, &mut out);

    let blocked = r.checks.iter().any(|e| e.status == "blocked");
    let blocking = r.findings.iter().filter(|f| f.blocking()).count();
    match verdict {
        Outcome::Pass => {
            if blocking > 0 {
                out.push(format!("PASS contradicts {blocking} blocking finding(s). Give FAIL."));
            }
            if blocked {
                out.push("PASS contradicts an item marked blocked. Give BLOCKED when nothing needs to change and a check couldn't be made.".into());
            }
        }
        Outcome::Fail if blocking == 0 => out.push("FAIL needs at least one blocking finding. Follow-ups alone pass, and a check that couldn't be made is BLOCKED.".into()),
        Outcome::Blocked => {
            if blocking > 0 {
                out.push(format!("BLOCKED contradicts {blocking} blocking finding(s): something must change, so give FAIL."));
            }
            if !blocked {
                out.push("BLOCKED needs at least one item marked blocked, with the reason.".into());
            }
        }
        _ => {}
    }
    out
}

/// Ids in one line, so that a long list stays readable. Every one is named: the reviewer needs them.
fn list(ids: &[String]) -> String {
    ids.join(", ")
}

fn coverage(spec: &Spec, r: &Report, files: &[String], out: &mut Vec<String>) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &r.checks {
        *seen.entry(e.id.trim()).or_default() += 1;
    }
    let expected = spec.ids(files);
    let missing: Vec<String> = expected.iter().filter(|id| !seen.contains_key(id.as_str())).cloned().collect();
    if !missing.is_empty() {
        out.push(format!("Not covered: {}.", list(&missing)));
    }
    let twice: Vec<String> = seen.iter().filter(|(_, n)| **n > 1).map(|(id, _)| id.to_string()).collect();
    if !twice.is_empty() {
        out.push(format!("Listed more than once: {}.", list(&twice)));
    }
    let known: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
    let unknown: Vec<String> = seen.keys().filter(|id| !known.contains(*id)).map(|id| id.to_string()).collect();
    if !unknown.is_empty() {
        out.push(format!("Not on the checklist: {}.", list(&unknown)));
    }
    let mut same: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let (mut vague, mut unexplained, mut status, mut skipped) = (vec![], vec![], vec![], vec![]);
    for e in &r.checks {
        let id = e.id.trim();
        match e.status.as_str() {
            "checked" => {
                if says_something(&e.evidence) {
                    same.entry(e.evidence.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()).or_default().push(id.into());
                } else {
                    vague.push(id.to_string());
                }
            }
            "blocked" | "not_applicable" => {
                if !says_something(&e.reason) {
                    unexplained.push(id.to_string());
                }
                if e.status == "not_applicable" && (id == "proof" || spec.check(id) == Some(Kind::File)) {
                    skipped.push(id.to_string());
                }
            }
            _ => status.push(id.to_string()),
        }
    }
    if !vague.is_empty() {
        out.push(format!("Checked without saying what was seen: {}. Name what you read or ran and what it showed.", list(&vague)));
    }
    if !unexplained.is_empty() {
        out.push(format!("Blocked or not applicable without a reason: {}.", list(&unexplained)));
    }
    if !status.is_empty() {
        out.push(format!("Status must be checked, blocked or not_applicable: {}.", list(&status)));
    }
    if !skipped.is_empty() {
        out.push(format!("Changed files and the proof always apply: {}. Mark them checked, or blocked with the reason.", list(&skipped)));
    }
    for ids in same.into_values().filter(|ids| ids.len() > SAME_EVIDENCE) {
        out.push(format!("The same evidence is given for {} items: {}. Say what you saw for each.", ids.len(), list(&ids)));
    }
}

fn proof(spec: &Spec, r: &Report, tree: &str, verdict: Outcome, out: &mut Vec<String>) {
    required(spec, r, verdict, out);
    let entry = r.checks.iter().find(|e| e.id.trim() == "proof").map(|e| e.status.as_str());
    let runs = &r.proof.runs;
    if runs.is_empty() {
        if entry == Some("checked") || verdict == Outcome::Pass {
            out.push("The proof lists no run. Give each command you ran on this commit and its result.".into());
        }
        return;
    }
    if r.proof.tree != tree {
        out.push(format!("The proof names tree {:?}, which isn't the tree of this commit. Run the checks on exactly this commit and give what `git rev-parse <commit>^{{tree}}` prints there.", r.proof.tree));
    }
    if runs.iter().any(|x| x.command.trim().is_empty() || !matches!((x.result.as_str(), x.exit_code), ("passed", Some(0)) | ("failed", Some(1..) | Some(..=-1))) || x.summary.trim().is_empty()) {
        out.push("Every run in the proof needs its command, a result (passed or failed), the exit_code that goes with it (0 only for passed) and a summary such as the number of tests.".into());
    }
    let uncounted: Vec<String> = runs.iter().filter(|x| x.passed() && shows(&x.command) >= Shows::Tests && !tests_passed(&x.summary)).map(|x| format!("`{}`", x.command.trim())).collect();
    if !uncounted.is_empty() {
        out.push(format!("No test passed in {}, or the summary doesn't say how many did (for example \"212 passed, 0 failed, 3 skipped\"). A run that tested nothing proves nothing.", list(&uncounted)));
    }
    let stopped: Vec<String> = runs.iter().filter(|x| x.result == "failed" && x.exit_code.is_some_and(cut_off)).map(|x| format!("`{}`", x.command.trim())).collect();
    if !stopped.is_empty() {
        out.push(format!("Stopped from outside (a time limit or a kill), which says nothing about the commit: {}. Leave it out and mark its item blocked with what happened. If the commit itself makes it hang, report that as a finding with steps that show it.", list(&stopped)));
    }
    let unknown: Vec<String> = runs.iter().filter(|x| x.result == "failed" && x.exit_code.is_some_and(|c| not_run(&x.command, c, &x.summary))).map(|x| format!("`{}`", x.command.trim())).collect();
    if !unknown.is_empty() {
        out.push(format!("It couldn't run there, which says nothing about the commit: {}. Leave the run out, mark its item and `proof` blocked with what is missing, and give BLOCKED, or FAIL only for another finding that must change.", list(&unknown)));
    }
    let asked = |c: &str| spec.commands.iter().flatten().any(|n| runs_all(c, &n.command));
    let whole = |c: &str| spec.commands.iter().flatten().any(|n| runs_all(c, &n.command) && runs_all(&n.command, c));
    let chains: Vec<String> = runs.iter().filter(|x| x.result == "failed" && unattributed(&x.command, &x.summary, whole(&x.command))).map(|x| format!("`{}`", x.command.trim())).collect();
    if !chains.is_empty() {
        out.push(format!("Several commands in one failed run: {}. Nobody can tell which of them failed, and those after it never started. Run each on its own and list each. If set-up failed, that is no failure of the commit.", list(&chains)));
    }
    let red: Vec<String> = runs.iter().filter(|x| x.passed() && (shows(&x.command) > Shows::Nothing || asked(&x.command)) && tells_of_failure(&x.summary)).map(|x| format!("`{}`", x.command.trim())).collect();
    if !red.is_empty() {
        out.push(format!("Called passed, but the summary tells of a failure: {}. A run with a failure in it is a failed run. If nothing failed, say \"0 failed\".", list(&red)));
    }
    let failed: Vec<String> = runs.iter().filter(|x| x.result == "failed").map(|x| format!("`{}`", x.command.trim())).collect();
    if !failed.is_empty() && verdict == Outcome::Pass {
        out.push(format!("PASS contradicts a failed run: {}.", list(&failed)));
    }
    if !failed.is_empty() && verdict == Outcome::Blocked {
        out.push(format!("BLOCKED contradicts a failed run: {}. If the commit broke it, report the finding and give FAIL. If the environment couldn't run it, leave it out and mark `proof` blocked with what is missing.", list(&failed)));
    }
}

/// Every build and test the project asks for was run whole, or says why it doesn't apply.
fn required(spec: &Spec, r: &Report, verdict: Outcome, out: &mut Vec<String>) {
    let (mut unrun, mut skipped, mut parts, mut named) = (vec![], vec![], vec![], vec![]);
    let done = |command: &str, ok: bool| r.proof.runs.iter().any(|x| (!ok || x.passed()) && runs(&x.command, command));
    let needed: Vec<_> = spec.commands.iter().flatten().filter(|c| c.waived.is_none()).collect();
    let whole = needed.iter().any(|c| c.whole && done(&c.command, verdict == Outcome::Pass));
    for need in spec.commands.iter().flatten() {
        let id = format!("run:{}", need.command);
        match r.checks.iter().find(|e| e.id.trim() == id).map(|e| e.status.as_str()) {
            Some("checked") if !done(&need.command, verdict == Outcome::Pass) => unrun.push(id),
            Some("not_applicable") if need.waived.is_some() => {}
            Some("not_applicable") if need.whole => skipped.push(id),
            Some("not_applicable") if need.must => named.push(id),
            Some("not_applicable") if !whole => parts.push(id),
            _ => {}
        }
    }
    if !named.is_empty() {
        out.push(format!("The user asked for exactly this, so nothing else stands in for it: {}. Run it, or mark it blocked with what is missing. Only the user can say that it isn't needed.", list(&named)));
    }
    if !unrun.is_empty() {
        out.push(format!("Marked checked, but the proof has no such run of the whole command: {}. A part of it, a filter, a variable that can choose the tests, a preflight or the same command in another folder doesn't count.", list(&unrun)));
    }
    if !skipped.is_empty() {
        out.push(format!("The project's own proof always applies, also when this commit takes it out of the rules: {}. Run it, or mark it blocked with what is missing. Only the user can say that it isn't needed.", list(&skipped)));
    }
    if !parts.is_empty() {
        out.push(format!("Not run, and no whole proof of the project ran instead: {}. Run them, or mark them blocked with what is missing. Only the user can say that one isn't needed.", list(&parts)));
    }
    if verdict == Outcome::Pass && !needed.is_empty() && !needed.iter().any(|c| done(&c.command, true)) {
        out.push("PASS needs at least one of the builds and tests the project names, run whole. If none can run here, mark `proof` blocked and give BLOCKED.".into());
    }
    if verdict == Outcome::Pass && !r.proof.runs.is_empty() && !r.proof.runs.iter().any(|x| x.passed() && shows(&x.command) > Shows::Nothing) {
        out.push("PASS needs a build or test that really ran on this commit. Set-up and preflight commands prove nothing. If the project names none, the user can add one to its instructions; until then mark `proof` blocked.".into());
    }
}

fn findings(spec: &Spec, r: &Report, out: &mut Vec<String>) {
    let mut names = BTreeSet::new();
    for (i, f) in r.findings.iter().enumerate() {
        let name = if f.id.trim().is_empty() { format!("Finding {}", i + 1) } else { format!("Finding {}", f.id.trim()) };
        if f.id.trim().is_empty() || !names.insert(f.id.trim()) {
            out.push(format!("{name} needs an id of its own, such as F1."));
        }
        let digits = f.id.trim().strip_prefix(['R', 'r']).map(|n| n.trim_start_matches(['+', ' ', '-']));
        if f.known().is_none() && digits.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
            out.push(format!("{name}: write an earlier finding's number exactly as Council gave it, such as R1, and use an id such as F1 for a new one."));
        }
        if let Some(n) = f.known() {
            if !spec.known_findings.contains(&n) {
                out.push(format!("{name}: Council gave no finding of this job that number. Use an id such as F1 for a new one."));
            }
        }
        let missing: Vec<&str> = [("title", !f.title.trim().is_empty()), ("locations", f.locations.iter().any(|l| !l.trim().is_empty())),
            ("reproduction", says_something(&f.reproduction)), ("acceptance", says_something(&f.acceptance))].into_iter().filter(|(_, ok)| !ok).map(|(n, _)| n).collect();
        if !missing.is_empty() {
            out.push(format!("{name} lacks: {}.", missing.join(", ")));
        }
        match (f.severity.as_str(), f.kind.as_str()) {
            ("blocking", k) if BLOCKING.contains(&k) => {}
            ("follow_up", "other") => {}
            ("follow_up", k) if BLOCKING.contains(&k) => out.push(format!("{name} is a {k}, which always blocks. Make it blocking, or give it the kind `other` if it is none.")),
            ("blocking", _) => out.push(format!("{name} blocks, so its kind must be one of: {}.", BLOCKING.join(", "))),
            _ => out.push(format!("{name}: severity must be blocking or follow_up, and the kind of a follow-up is `other`.")),
        }
        if let Some(n) = f.known().filter(|n| f.severity == "follow_up" && spec.check(&format!("R{n}")) == Some(Kind::Earlier)) {
            out.push(format!("{name}: R{n} was confirmed as blocking. If it is fixed, mark R{n} checked and say what you saw. If it was never right, mark it not_applicable with the reason. Report what is left of it under a new id."));
        }
        let check = f.check.trim();
        if let Some(newer) = spec.superseded(check) {
            out.push(format!("{name} rests on {check}, which the user replaced with {newer}. Judge the commit by {newer}."));
        } else if spec.check(check).is_none() {
            out.push(format!("{name} names no item of the checklist in `check`."));
        }
        // What was found there was found by checking it.
        for id in std::iter::once(check.to_string()).chain(f.known().map(|n| format!("R{n}"))) {
            if let Some(status) = r.checks.iter().find(|e| e.id.trim() == id).map(|e| e.status.as_str()).filter(|s| matches!(*s, "not_applicable" | "blocked")) {
                out.push(format!("{name} contradicts {id}, which is marked {status}. Mark {id} checked and say what you saw, or name the item the finding belongs to."));
            }
        }
    }
}
