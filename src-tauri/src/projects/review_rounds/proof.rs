//! Which builds and tests a reviewer has to run itself: the commands the user's instructions and the
//! repository's own rule files name. Pure: no store, no network.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The files a repository keeps its rules for workers and reviewers in.
pub const RULE_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "COORDINATION.md"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Required {
    pub command: String,
    /// Where it is asked for.
    pub source: String,
    /// The project's own proof: nothing can stand in for it.
    pub whole: bool,
    /// The commit's own rules no longer ask for it. It still has to run: a commit can't excuse itself.
    #[serde(default)]
    pub dropped: bool,
    /// Where the user's own instructions say that it isn't needed.
    #[serde(default)]
    pub waived: Option<String>,
}

/// What a command shows about a commit.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum Shows {
    /// Set-up, a look at the tools, or anything else: nothing about the commit.
    Nothing,
    /// It compiles or lints.
    Builds,
    /// Tests ran.
    Tests,
    /// The project's own proof ran.
    Whole,
}

/// One command of a line: the folder it runs in, from the top of the checkout ("" is the top), the
/// variables set for it, and its words. What changes nothing about what is run is left out.
#[derive(Debug, Clone, PartialEq)]
struct Step {
    folder: String,
    env: BTreeMap<String, String>,
    words: Vec<String>,
}

/// Variables that can't change which tests run. Any other one can (`PYTEST_ADDOPTS`, `CI`).
const HARMLESS: [&str; 15] = ["CARGO_BUILD_JOBS", "CARGO_INCREMENTAL", "CARGO_TARGET_DIR", "CARGO_TERM_COLOR", "COUNCIL_PROOF_CLOUD", "DISPLAY", "FORCE_COLOR", "LANG", "LC_ALL",
    "NO_COLOR", "PYTHONDONTWRITEBYTECODE", "PYTHONUNBUFFERED", "RUST_BACKTRACE", "RUST_LOG", "TMPDIR"];

/// The words of a command, with quoted ones whole. None when it can't be told.
fn words(part: &str) -> Option<Vec<String>> {
    let (mut out, mut word, mut quote) = (vec![], None::<String>, None);
    for c in part.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, '\\') => return None,
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    quote.is_none().then_some(out)
}

fn assignment(word: &str) -> Option<(&str, &str)> {
    word.split_once('=').filter(|(n, _)| !n.is_empty() && !n.starts_with(|c: char| c.is_ascii_digit()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// Take out the options that change nothing about what is run.
fn plain(words: &mut Vec<String>) {
    if words[0] == "python" {
        words[0] = "python3".into();
    }
    if words[0] == "python3" && words.get(1).is_some_and(|w| w == "-B") {
        words.remove(1);
    }
    if words[0] == "cargo" {
        let end = words.iter().position(|w| w == "--").unwrap_or(words.len());
        let mut at = 0;
        words.retain(|w| {
            at += 1;
            at > end || !matches!(w.as_str(), "--locked" | "--offline" | "--frozen")
        });
    }
    let mut drop = |name: &str, value: Option<&str>| {
        if let Some(i) = words.iter().position(|w| w == name).filter(|i| words.get(i + 1).is_some_and(|v| value.is_none_or(|x| x == v))) {
            words.drain(i..i + 2);
        }
    };
    drop("--trace", Some("off"));
    // The proof names the commit it is on top of; it runs the same checks.
    if words.iter().take(2).any(|w| w.contains('/') && stem(w) == "proof") {
        let mut drop = |name: &str| if let Some(i) = words.iter().position(|w| w == name).filter(|i| i + 1 < words.len()) { words.drain(i..i + 2); };
        drop("--base");
    }
    if words.last().is_some_and(|w| w == "--") {
        words.pop();
    }
}

/// `to` as seen from `from`. None when it leaves the checkout or can't be placed in it.
fn folder(from: &str, to: &str) -> Option<String> {
    if to.is_empty() || to.starts_with(['/', '~', '-', '$']) || to.contains(['*', '?', '\\']) {
        return None;
    }
    let mut at: Vec<&str> = from.split('/').filter(|p| !p.is_empty()).collect();
    for part in to.split('/') {
        match part {
            "" | "." => {}
            ".." => { at.pop()?; }
            p => at.push(p),
        }
    }
    Some(at.join("/"))
}

/// The commands of a line that starts in `at`, and the folder it ends in. None for shell syntax that
/// can hide a failure, and for a folder that can't be told.
fn steps(line: &str, at: &str) -> Option<(Vec<Step>, String)> {
    if ["|", ";", "`", "$(", ">", "<", "\n"].iter().any(|s| line.contains(s)) || line.replace("&&", "").contains('&') {
        return None;
    }
    let mut at = at.to_string();
    let (mut out, mut set) = (vec![], BTreeMap::new());
    for part in line.split("&&") {
        let mut words = words(part)?;
        let exports = words.first().is_some_and(|w| w == "export");
        if exports {
            words.remove(0);
        }
        let mut env: BTreeMap<String, String> = set.clone();
        while let Some((n, v)) = words.first().and_then(|w| assignment(w)) {
            env.insert(n.into(), v.into());
            words.remove(0);
        }
        env.retain(|n, _| !HARMLESS.contains(&n.as_str()));
        match words.first().map(String::as_str) {
            // Set for all that follows.
            None => {
                set = env;
                continue;
            }
            Some(_) if exports => return None,
            Some("cd") => {
                at = folder(&at, match words.as_slice() { [_, to] => to, _ => return None })?;
                continue;
            }
            // A Python environment. Anything else that is read in can set variables.
            Some("source" | ".") if words.len() == 2 && words[1].ends_with("bin/activate") => continue,
            Some("source" | "." | "pushd" | "popd" | "set" | "unset" | "alias" | "eval" | "declare" | "typeset" | "env") => return None,
            _ => {}
        }
        plain(&mut words);
        out.push(Step { folder: at.clone(), env, words });
    }
    Some((out, at))
}

/// The commands of a line that starts at the top of the checkout.
fn parts(line: &str) -> Option<Vec<Step>> {
    steps(line, "").map(|(s, _)| s)
}

fn stem(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or_default().to_lowercase()
}

fn part_of(word: &str, any: &[&str]) -> bool {
    word.to_lowercase().split([':', '-', '_', '.', '/']).any(|p| any.contains(&p))
}

fn script(path: &str, rest: &[&str]) -> Shows {
    const PREFLIGHT: [&str; 7] = ["--check", "--setup", "--result", "--landed", "--fetch", "--install", "--clean"];
    if rest.iter().any(|w| PREFLIGHT.contains(w)) {
        return Shows::Nothing;
    }
    let name = stem(path);
    if part_of(&name, &["proof", "prove", "verify", "ci"]) {
        Shows::Whole
    } else if part_of(&name, &["test", "tests", "check", "checks"]) {
        Shows::Tests
    } else {
        Shows::Nothing
    }
}

fn shows_one(w: &[String]) -> Shows {
    use Shows::*;
    let v: Vec<&str> = w.iter().map(String::as_str).collect();
    let tests = |w: &str| part_of(w, &["test", "tests", "e2e", "spec", "proof", "verify", "ci"]);
    let builds = |w: &str| part_of(w, &["build", "check", "lint", "typecheck", "types"]);
    let task = |w: &str| if tests(w) { Tests } else if builds(w) { Builds } else { Nothing };
    if v.iter().any(|w| matches!(*w, "--help" | "-h" | "--version" | "-V" | "--list" | "--dry-run" | "--collect-only" | "--co" | "--listTests" | "--if-present" | "--passWithNoTests")) {
        return Nothing;
    }
    match v.as_slice() {
        ["cargo", "test" | "nextest", rest @ ..] => if rest.contains(&"--no-run") { Builds } else { Tests },
        ["cargo", "build" | "check" | "clippy" | "doc" | "fmt", ..] => Builds,
        ["npm" | "pnpm" | "yarn" | "bun", "test" | "t", ..] => Tests,
        ["npm" | "pnpm" | "yarn" | "bun", "run" | "run-script", name, ..] => task(name),
        ["yarn" | "pnpm" | "make" | "just" | "task" | "rake" | "tox" | "nox" | "gradle" | "./gradlew" | "mvn" | "./mvnw" | "deno" | "bazel" | "mix" | "swift" | "dotnet", rest @ ..] => {
            let found = rest.iter().filter(|w| !w.starts_with('-')).map(|w| task(w)).fold(Nothing, |a, b| if b > a { b } else { a });
            if found == Nothing && matches!(v[0], "tox" | "nox") { Tests } else if found == Nothing && v[0] == "make" && rest.is_empty() { Builds } else { found }
        }
        ["npx" | "bunx", rest @ ..] => match rest.iter().find(|w| !w.starts_with('-')).copied().unwrap_or_default() {
            "vitest" | "jest" | "playwright" | "mocha" | "cypress" | "ava" => if rest.contains(&"install") { Nothing } else { Tests },
            "tsc" | "svelte-check" | "eslint" | "prettier" | "vue-tsc" | "biome" => Builds,
            "vite" | "tauri" | "next" if rest.contains(&"build") => Builds,
            _ => Nothing,
        },
        ["pytest" | "ctest" | "phpunit" | "rspec" | "vitest" | "jest", ..] => Tests,
        ["go", "test", ..] => Tests,
        ["go", "build" | "vet", ..] => Builds,
        ["python3", "-m", "pytest" | "unittest", ..] => Tests,
        ["python3" | "bash" | "sh" | "node" | "ruby" | "perl", file, rest @ ..] if !file.starts_with('-') => script(file, rest),
        [file, rest @ ..] if file.contains('/') => script(file, rest),
        _ => Nothing,
    }
}

/// What the best part of this command line shows.
pub fn shows(line: &str) -> Shows {
    parts(line).unwrap_or_default().iter().map(|s| shows_one(&s.words)).fold(Shows::Nothing, |a, b| if b > a { b } else { a })
}

/// Whether running `ran` runs all of `wanted`, each part in its own folder. A filter, another option
/// or the same command in another folder doesn't.
pub fn runs(ran: &str, wanted: &str) -> bool {
    let (Some(ran), Some(wanted)) = (parts(ran), parts(wanted)) else { return false };
    !wanted.is_empty() && wanted.iter().all(|w| ran.contains(w))
}

/// Whether an exit code only says that the command was stopped from outside: by `timeout` (124), or by
/// an interrupt, a kill or a request to end (as 128 + signal, or the signal below zero).
pub fn cut_off(exit_code: i64) -> bool {
    matches!(exit_code, 124 | 130 | 137 | 143 | -2 | -9 | -15)
}

/// How a run ended that Council made itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    Passed,
    /// With this exit code, given by the command itself.
    Failed(i64),
    /// It says nothing about the commit: it couldn't start, ran out of time, was killed, or the files
    /// changed meanwhile.
    Neither,
}

/// Whether Council saw `ran` end like that, by the newest run it made of each part in its folder: all
/// parts passed, or one failed with that exit code. `seen` is the command, its folder and its end, oldest first.
pub fn backed(ran: &str, end: End, seen: &[(String, String, End)]) -> bool {
    let Some(ran) = parts(ran).filter(|p| !p.is_empty()) else { return false };
    let seen: Vec<(Vec<Step>, End)> = seen.iter().filter_map(|(command, dir, end)| {
        let at = if dir.is_empty() { String::new() } else { folder("", dir)? };
        Some((steps(command, &at)?.0, *end))
    }).collect();
    let mut ends = ran.iter().map(|part| seen.iter().rev().find(|(steps, _)| steps.contains(part)).map(|(_, end)| *end));
    if matches!(end, End::Failed(_)) { ends.any(|e| e == Some(end)) } else { ends.all(|e| e == Some(end)) }
}

#[derive(PartialEq, Clone, Copy)]
enum Word { Number(i64), Pass, Skip, Fail, Error, Tests, Of, All, Sign, Stop, Other }
use Word::*;

/// The words of a summary that matter. `suites` also takes the counts of test files.
fn lex(summary: &str, suites: bool) -> Vec<Word> {
    let mut words: Vec<Word> = vec![];
    // "Test Suites: 2 passed" counts files, not tests.
    let of_tests = |part: &&str| suites || !part.split(|c: char| c.is_ascii_digit()).next().is_some_and(|label| label.contains("suites") || label.contains("files"));
    let chars: Vec<char> = summary.to_lowercase().split(['\n', ';']).filter(of_tests).collect::<Vec<_>>().join("\n").chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() {
            let from = i;
            // "1,237" is one number.
            while i < chars.len() && (chars[i].is_alphanumeric() || (chars[i] == ',' && chars[from..i].iter().all(|c| c.is_ascii_digit() || *c == ',')
                && chars.len() >= i + 4 && chars[i + 1..i + 4].iter().all(char::is_ascii_digit) && chars.get(i + 4).is_none_or(|c| !c.is_alphanumeric()))) {
                i += 1;
            }
            let w: String = chars[from..i].iter().filter(|c| **c != ',').collect();
            words.push(match w.as_str() {
                "no" | "none" | "zero" | "not" | "nothing" | "without" => Number(0),
                "pass" | "passed" | "passes" | "passing" | "succeeded" | "successful" | "green" => Pass,
                "skip" | "skipped" | "skips" | "ignored" | "disabled" | "pending" | "todo" | "todos" | "deselected" | "filtered" | "excluded" | "cancelled" | "canceled" => Skip,
                "fail" | "failed" | "fails" | "failing" | "failure" | "failures" | "broken" | "crashed" | "aborted" | "panicked" | "red" => Fail,
                "error" | "errors" | "errored" => Error,
                "test" | "tests" | "spec" | "specs" | "case" | "cases" | "example" | "examples" => Tests,
                "of" | "out" => Of,
                "all" | "every" | "each" => All,
                "and" | "but" | "in" => Stop,
                _ => w.parse().map_or(Other, Number),
            });
            if !suites && matches!(w.as_str(), "suite" | "suites" | "file" | "files") {
                if let [.., before @ Number(_), _] = words.as_mut_slice() {
                    *before = Other;
                }
            }
            continue;
        }
        match c {
            '/' => words.push(Of),
            ':' | '=' => words.push(Sign),
            // "3.5" is a time, not two parts.
            '.' if chars.get(i + 1).is_some_and(char::is_ascii_digit) => words.push(Other),
            ',' | ';' | '(' | ')' | '[' | ']' | '.' | '\n' | '|' | '•' | '·' => words.push(Stop),
            _ => {}
        }
        i += 1;
    }
    words
}

/// The number that belongs to the word at `at`: the one after its colon, the nearest one before it in
/// the same part, or the one right after it.
fn number(words: &[Word], at: usize) -> Option<i64> {
    let result = |w: &Word| matches!(w, Pass | Skip | Fail | Error);
    // "failed: 0", unless that number belongs to the next word, as in "tests: 12 passed".
    if let [Sign, Number(n), rest @ ..] = &words[at + 1..] {
        if !rest.first().is_some_and(result) || rest.get(1) == Some(&Sign) {
            return Some(*n);
        }
    }
    // "pass 12 fail 0": the names come first.
    let part = words[..at].iter().rposition(|w| *w == Stop).map_or(0, |i| i + 1);
    if let ([first, Number(_), ..], Some(Number(n))) = (&words[part..], words.get(at + 1)) {
        if result(first) {
            return Some(*n);
        }
    }
    let mut k = at;
    while k > 0 {
        k -= 1;
        match words[k] {
            Number(n) => {
                // "3 of 12 passed" is 3.
                return Some(match words[..k] { [.., Number(a), Of] | [.., Number(a), Tests, Of] => a, _ => n });
            }
            Tests | Other | Of => {}
            _ => break,
        }
    }
    match words[at + 1..] { [Number(n), ..] | [Sign, Number(n), ..] => Some(n), _ => None }
}

/// Whether a summary says that something failed: a number of failures or errors that isn't 0, or a
/// failure without a number.
pub fn tells_of_failure(summary: &str) -> bool {
    let words = lex(summary, true);
    (0..words.len()).any(|i| match words[i] {
        Fail => number(&words, i) != Some(0),
        Error => number(&words, i).is_some_and(|n| n != 0),
        _ => false,
    })
}

/// Whether a summary says that at least one test passed. "0 passed, 12 skipped" doesn't, and neither
/// does "12 tests, 12 skipped".
pub fn tests_passed(summary: &str) -> bool {
    let words = lex(summary, false);
    let of = |kind: &[Word]| (0..words.len()).filter(|i| kind.contains(&words[*i])).filter_map(|i| number(&words, i)).collect::<Vec<i64>>();
    let passed = of(&[Pass]);
    if !passed.is_empty() {
        return passed.iter().any(|n| *n > 0);
    }
    // No number of passed tests: all of them, less those that didn't run or didn't pass.
    let not = [Skip, Fail, Error];
    if words.windows(2).any(|w| w[0] == All && not.contains(&w[1])) || words.windows(3).any(|w| w[0] == All && not.contains(&w[2])) {
        return false;
    }
    let all = of(&[Tests]).into_iter().chain(words.windows(3).filter_map(|w| match w { [Tests, Other, Number(n)] => Some(*n), _ => None }))
        .chain(words.windows(4).filter_map(|w| match w { [Tests, Other, Sign, Number(n)] => Some(*n), _ => None })).max().unwrap_or(0);
    all > of(&not).into_iter().sum::<i64>()
}

/// One heading, bullet or paragraph, with its lines joined.
struct Block {
    indent: usize,
    kind: char,
    text: String,
}

fn blocks(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    let (mut fenced, mut apart) = (false, true);
    for line in text.lines() {
        let (body, indent) = (line.trim(), line.len() - line.trim_start().len());
        if body.starts_with("```") {
            fenced = !fenced;
            apart = true;
        } else if fenced || body.is_empty() {
            apart = true;
        } else {
            let bullet = body.starts_with(['-', '*', '+']) && body[1..].starts_with(' ') || body.split_once(['.', ')']).is_some_and(|(n, rest)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && rest.starts_with(' '));
            let kind = if body.starts_with('#') { '#' } else if bullet { '-' } else { ' ' };
            match out.last_mut() {
                Some(b) if kind == ' ' && !apart && b.kind != '#' => {
                    b.text.push(' ');
                    b.text.push_str(body);
                }
                _ => out.push(Block { indent, kind, text: if bullet { body.split_once(' ').map_or(body, |(_, t)| t).into() } else { body.into() } }),
            }
            apart = false;
        }
    }
    out
}

/// Whether a sentence is, as a whole, one of the ways to say that the command isn't needed. `\u{1}` is
/// the command. Anything more or anything else (a condition, "optional", "skip") is no such sentence.
fn exempts(sentence: &str) -> bool {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    let words = match words.as_slice() { [rest @ .., "any", "more"] | [rest @ .., "anymore"] => rest, all => all };
    let need = |w: &str| matches!(w, "needed" | "required" | "necessary");
    let who = |w: &[&str]| matches!(w, ["you" | "we" | "reviewers" | "workers"] | ["the" | "a", "reviewer" | "worker"] | ["the", "reviewers" | "workers"]);
    // "The proof `x` is no longer needed", "`x` isn't required any more"
    let named = match words {
        ["the", "proof" | "command" | "test" | "tests" | "build" | "check" | "run", rest @ ..] | ["the" | "running", rest @ ..] => rest,
        all => all,
    };
    match named {
        ["\u{1}", "is", "no", "longer", w] | ["\u{1}", "is", "not", w] | ["\u{1}", "isn't", w] if need(w) => return true,
        _ => {}
    }
    // "Reviewers don't need to run `x`", "You no longer need `x`"
    let Some(at) = words.iter().position(|w| *w == "need") else { return false };
    let not = match &words[..at] {
        [rest @ .., "do" | "does", "not"] | [rest @ .., "don't" | "doesn't"] | [rest @ .., "no", "longer"] => rest,
        _ => return false,
    };
    who(not) && matches!(&words[at + 1..], ["\u{1}"] | ["to", "run", "\u{1}"])
}

const LIMITS: [&str; 29] = ["if", "when", "whenever", "unless", "until", "except", "only", "while", "for", "during", "before", "after", "but", "however", "this", "that", "these", "those", "then",
    "otherwise", "still", "yet", "on", "in", "though", "although", "provided", "usually", "mostly"];

fn limits(text: &str) -> bool {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| LIMITS.contains(&w))
}

/// Whether a sentence further on limits what came before it: "Only on Windows", "That holds for docs".
fn limits_back(sentence: &str) -> bool {
    let low = sentence.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.len() <= 3 && limits(sentence) || words.iter().any(|w| matches!(*w, "only" | "except" | "unless" | "though"))
        || matches!(words.as_slice(), ["if" | "when" | "whenever" | "until" | "while" | "but" | "however" | "otherwise" | "although" | "still" | "yet" | "provided" | "usually" | "mostly", ..]
            | ["this" | "that" | "it" | "these" | "those", "holds" | "applies" | "goes" | "counts" | "means", ..])
}

/// A text cut into sentences. The stop in `proof.py` ends none.
fn cut(text: &str) -> Vec<&str> {
    let (mut out, mut from) = (vec![], 0);
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if c == '\n' || matches!(c, '.' | '!' | '?' | ';') && text[end..].chars().next().is_none_or(char::is_whitespace) {
            out.push(&text[from..end]);
            from = end;
        }
    }
    out.push(&text[from..]);
    out.retain(|s| !s.trim().is_empty());
    out
}

/// The words of prose or code in small letters, without the signs around them.
fn tokens(text: &str) -> Vec<String> {
    let text = text.replace('’', "'").to_lowercase();
    text.split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '“' | '”' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | '|' | '&' | '=' | '$'))
        .map(|w| w.trim_matches(['*', '_', ':', '!', '?', '…']).trim_end_matches(['.', ':', '!', '?'])).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The last part of a path, without a line number behind it.
fn base(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path).split([':', '#']).next().unwrap_or_default()
}

/// What one build or test is known by, however it is started.
enum Name {
    /// A script, by its file name.
    Script(String),
    /// A program, and for one that does many things the first thing it is told to do.
    Program(String, Option<String>),
}

fn name(step: &Step) -> Option<Name> {
    if shows_one(&step.words) == Shows::Nothing {
        return None;
    }
    let mut words = step.words.iter().map(|w| w.to_lowercase()).peekable();
    let mut started = false;
    while words.peek().is_some_and(|w| matches!(w.as_str(), "python3" | "bash" | "sh" | "node" | "ruby" | "perl" | "npx" | "bunx") || started && w.starts_with('-')) {
        started = true;
        words.next();
    }
    let first = words.next()?;
    let program = base(&first).to_string();
    if !many(&program) {
        return Some(if first.contains('/') || started && program.contains('.') { Name::Script(program) } else { Name::Program(program, None) });
    }
    let task = words.find(|w| !w.starts_with(['-', '+']) && !(packages(&program) && matches!(w.as_str(), "run" | "run-script")));
    Some(Name::Program(program, task.map(|t| if t == "t" { "test".into() } else { t })))
}

/// Programs that do something else with each task they are given.
fn many(program: &str) -> bool {
    packages(program) || matches!(program, "cargo" | "make" | "just" | "task" | "rake" | "gradle" | "gradlew" | "mvn" | "mvnw" | "deno" | "bazel" | "mix" | "swift" | "dotnet" | "go")
}

fn packages(program: &str) -> bool {
    matches!(program, "npm" | "pnpm" | "yarn" | "bun")
}

/// Whether these words start it, or name it in a way that nothing else has.
fn found(name: &Name, words: &[String]) -> bool {
    match name {
        Name::Script(file) => {
            let bare = stem(file);
            // `./x/proof.py`, `x/proof` and `-m x.proof` are the same script as `x/proof.py`.
            words.iter().any(|w| base(w) == file || w.contains(['/', '\\']) && base(w) == bare || w.contains('.') && w.rsplit('.').next() == Some(bare.as_str()))
        }
        Name::Program(program, None) if many(program) => words.windows(2).any(|w| matches!(w[0].as_str(), "run" | "rerun" | "running") && base(&w[1]) == program),
        Name::Program(program, None) => words.iter().any(|w| base(w) == program),
        Name::Program(program, Some(task)) => {
            // `old-test` is no word of its own accord.
            if task.len() > 4 && task.contains(['-', '_', ':', '.', '/']) && words.contains(task) {
                return true;
            }
            (0..words.len()).filter(|i| base(&words[*i]) == program).any(|i| {
                let mut option = false;
                for w in &words[i + 1..] {
                    if w == task || w == "t" && task == "test" {
                        return true;
                    }
                    if w.starts_with(['-', '+']) {
                        option = true;
                    } else if !(packages(program) && matches!(w.as_str(), "run" | "run-script")) && !std::mem::take(&mut option) {
                        return false;
                    }
                }
                false
            })
        }
    }
}

/// Whether a text names a build or test of this command: whole or in part, alone or in a longer line, by
/// another path or with other options, as code or not. It only ever takes a waiver back, so it is wide.
fn named(text: &str, command: &str) -> bool {
    parts(command).unwrap_or_default().iter().any(|step| name(step).is_some_and(|n| found(&n, &tokens(text))))
}

/// The same for a piece of code. One that says it runs in another folder is another command, but a
/// script is the same from everywhere.
fn code_names(code: &str, command: &str) -> bool {
    let Some(ran) = parts(code) else { return named(code, command) };
    parts(command).unwrap_or_default().iter().any(|want| {
        name(want).is_some_and(|n| ran.contains(want) || ran.iter().any(|s| {
            (matches!(n, Name::Script(_)) || s.folder.is_empty() || s.folder == want.folder) && found(&n, &tokens(&s.words.join(" ")))
        }))
    })
}

/// A text read as a whole, code and all, so that "run make `old-test`" is one mention. Code that is the
/// same command in another folder is left out: that is another one.
fn readable(text: &str, command: &str) -> String {
    text.split('`').enumerate().map(|(i, p)| if i % 2 == 1 && named(p, command) && !code_names(p, command) { " " } else { p }).collect::<Vec<_>>().join(" ")
}

/// The lines inside blocks of code.
fn fenced(text: &str) -> impl Iterator<Item = &str> {
    let mut inside = false;
    text.lines().filter(move |l| {
        let fence = l.trim_start().starts_with("```");
        inside ^= fence;
        inside && !fence
    })
}

/// One sentence of a block. `form` has `\u{1}` for the command, `\u{3}` for another way to run it or a
/// part of it, and `\u{2}` for other code. `text` is as written.
struct Sentence {
    form: String,
    text: String,
}

impl Sentence {
    /// It says, whole, that this command or one like it isn't needed.
    fn exempts(&self) -> bool {
        exempts(self.form.replace('\u{3}', "\u{1}").trim().trim_end_matches('.'))
    }
}

fn sentences(block: &str, command: &str) -> Vec<Sentence> {
    let mut form = String::new();
    let mut code = vec![];
    for (n, part) in block.split('`').enumerate() {
        if n % 2 == 0 {
            form.push_str(part);
        } else {
            form.push(if same(part, command) { '\u{1}' } else if code_names(part, command) { '\u{3}' } else { '\u{2}' });
            code.push(part);
        }
    }
    let form = form.replace('’', "'").replace("(\u{1})", "\u{1}").replace("(\u{3})", "\u{3}").replace(['!', ';'], ".").replace('?', "?.").to_lowercase();
    let mut code = code.into_iter();
    cut(&form).into_iter().map(|s| {
        let mut text = String::new();
        for c in s.chars() {
            match c {
                '\u{1}'..='\u{3}' => text.push_str(&format!(" `{}` ", code.next().unwrap_or_default())),
                c => text.push(c),
            }
        }
        Sentence { form: s.into(), text }
    }).collect()
}

/// Whether the user says here, in so many words and without a condition, that this command isn't
/// needed. Every mention of it, in whatever form, has to say so: with another one next to it, or with
/// words around it that limit it or take it back, the text isn't clear.
pub fn waives(text: &str, command: &str) -> bool {
    let all = blocks(text);
    let parsed: Vec<Vec<Sentence>> = all.iter().map(|b| sentences(&b.text, command)).collect();
    let mut waived = false;
    for (i, b) in all.iter().enumerate() {
        for (at, s) in parsed[i].iter().enumerate() {
            if !s.exempts() {
                // It names the command and says something else about it.
                if s.form.contains(['\u{1}', '\u{3}']) || named(&readable(&s.text, command), command) {
                    return false;
                }
                continue;
            }
            if !s.form.contains('\u{1}') {
                continue;
            }
            // What comes before a list, above it or after the sentence can limit it.
            let next = parsed[i].get(at + 1).is_some_and(|n| limits(&n.form));
            let later = parsed[i][at + 1..].iter().any(|n| limits_back(&n.form));
            let around = parsed[i].iter().any(|n| !n.exempts() && asks_for(&n.text, command, true));
            let heading = all[..i].iter().rev().find(|x| x.kind == '#').is_some_and(|h| limits(&h.text));
            let above = all[..i].iter().rev().find(|x| !(x.kind == '-' && b.kind == '-' && x.indent == b.indent));
            let under = above.is_some_and(|x| x.kind != '#' && (x.text.ends_with(':') || (x.kind == '-' && x.indent < b.indent)));
            let below = all.get(i + 1).filter(|n| n.kind != '#').is_some_and(|n| {
                let child = n.indent > b.indent || n.kind == '-' && b.kind != '-';
                parsed[i + 1].iter().filter(|s| !s.exempts()).any(|s| child && limits(&s.form) || limits_back(&s.form) || asks_for(&s.text, command, false))
            });
            if next || later || around || heading || under || below {
                return false;
            }
            waived = true;
        }
    }
    waived && !shown(text, command) && !fenced(text).any(|l| code_names(l, command))
}

/// Whether a text asks for the command without naming it: "Do run it after all", "Run the tests", "Not
/// true", or any word about the proof. What says plainly that something isn't needed doesn't count.
pub fn asks(text: &str, command: &str) -> bool {
    blocks(text).iter().flat_map(|b| sentences(&b.text, command)).any(|s| !s.exempts() && asks_for(&s.text, command, true))
        || shows(command) == Shows::Whole && fenced(text).any(|l| tokens(l).iter().any(|w| w == "proof"))
}

/// `all` also takes "the tests" and "the proof". Without it, only a word about what was just said counts.
fn asks_for(sentence: &str, command: &str, all: bool) -> bool {
    let words = tokens(sentence);
    let v: Vec<&str> = words.iter().map(String::as_str).collect();
    let it = |w: &str| matches!(w, "it" | "that" | "this" | "them" | "they" | "these" | "those" | "everything" | "all" | "both");
    // "Don't run it": the same as before.
    if let ["don", "t", "run", w] | ["do", "not", "run", w] | ["never", "run", w] | ["don", "t", "run", w, "anymore" | "again"] | ["don", "t", "run", w, "any", "more"] = v.as_slice() {
        if it(w) {
            return false;
        }
    }
    let whole = shows(command) == Shows::Whole;
    if all && whole && v.iter().any(|w| matches!(*w, "proof" | "proofs" | "prove")) {
        return true;
    }
    let stems: Vec<String> = parts(command).unwrap_or_default().iter().filter_map(name).filter_map(|n| match n { Name::Script(f) => Some(stem(&f)), _ => None }).collect();
    let thing = |w: &str| all && (matches!(w, "test" | "tests" | "check" | "checks" | "build" | "builds" | "command" | "commands" | "suite" | "suites" | "script" | "scripts") || stems.iter().any(|s| s == w));
    let run = (0..v.len()).filter(|i| matches!(v[*i], "run" | "rerun" | "re-run" | "running" | "execute")).any(|i| {
        let filler = |w: &str| matches!(w, "the" | "every" | "each" | "full" | "whole" | "entire" | "complete" | "project" | "s" | "our" | "your" | "my" | "required" | "same" | "old" | "usual" | "just" | "of" | "all" | "this" | "that" | "these" | "those" | "both");
        let rest = &v[i + 1..];
        let n = rest.iter().take_while(|w| filler(w)).count();
        match rest.get(n) {
            Some(w) if thing(w) || matches!(*w, "it" | "them" | "everything") => true,
            // "Run that", "Run this again", but not "Run this migration".
            Some(w) => n > 0 && it(rest[n - 1]) && matches!(*w, "again" | "after" | "anyway" | "too" | "always" | "first" | "before" | "now" | "on" | "in" | "for" | "with" | "and" | "still" | "as" | "when" | "whenever" | "if" | "instead" | "please"),
            None => n > 0 && it(rest[n - 1]),
        }
    });
    let pair = |a: &str, b: &str| v.windows(2).any(|w| w[0] == a && w[1] == b);
    let refers = v.iter().any(|w| it(w));
    let not = v.iter().any(|w| matches!(*w, "not" | "never" | "t" | "cannot")) || pair("no", "longer") || pair("no", "need");
    let need = |w: &str| matches!(w, "need" | "needed" | "require" | "required" | "necessary" | "mandatory" | "want" | "keep" | "run");
    let after_all = pair("after", "all");
    let again = after_all || v.iter().any(|w| matches!(*w, "still" | "again" | "anyway" | "always" | "back"));
    let keeps = not && refers && v.iter().any(|w| matches!(*w, "skip" | "skipping" | "omit" | "forget" | "drop"));
    let needed = !not && refers && again && v.iter().any(|w| need(w));
    let is = !not && (0..v.len()).any(|i| it(v[i]) && v.get(i + 1).is_some_and(|w| matches!(*w, "is" | "are" | "s" | "remains" | "stays")) && v[i + 2..].iter().take(3).any(|w| matches!(*w, "needed" | "required" | "necessary" | "mandatory")));
    let anyway = (pair("do", "it") || pair("use", "it") || pair("do", "that")) && (after_all || v.contains(&"anyway"));
    let phrase = |p: &[&str]| v.windows(p.len()).any(|w| w == p);
    let denied = [&["not", "true"][..], &["isn", "t", "true"], &["not", "correct"], &["changed", "my", "mind"], &["take", "that", "back"], &["take", "it", "back"], &["bring", "it", "back"], &["never", "mind"], &["nevermind"],
        &["scratch", "that"], &["forget", "that"], &["ignore", "that"], &["was", "wrong"], &["a", "mistake"], &["second", "thought"], &["second", "thoughts"], &["undo", "that"]].iter().any(|p| phrase(p));
    run || keeps || needed || is || anyway || denied
}

/// Whether a text names this command or a part of it, as code or not, whatever it says about it.
pub fn mentions(text: &str, command: &str) -> bool {
    let whole = shows(command) == Shows::Whole;
    let prose = |t: &str| named(t, command) || whole && tokens(t).iter().any(|w| w == "proof");
    text.split('`').skip(1).step_by(2).any(|p| code_names(p, command)) || prose(&readable(text, command)) || shown(text, command)
}

/// Whether a text gives the command on a line of its own or in a code block.
fn shown(text: &str, command: &str) -> bool {
    let mut fenced = false;
    let mut code = String::new();
    for line in text.lines() {
        fenced ^= line.trim_start().starts_with("```");
        if fenced || line.trim_start().starts_with("```") {
            code.push_str(line);
            code.push('\n');
        }
    }
    commands(&code, "").iter().any(|c| same(&c.command, command)) || text.lines().any(|l| same(l.trim().trim_start_matches("$ "), command))
}

fn same(a: &str, b: &str) -> bool {
    runs(a, b) && runs(b, a)
}

/// The builds and tests a text asks for: what it writes as code and doesn't advise against.
pub fn commands(text: &str, source: &str) -> Vec<Required> {
    let mut out: Vec<Required> = vec![];
    // In a block of code, `cd` on a line of its own goes on for the lines below it.
    let mut fenced: Option<String> = None;
    let mut add = |line: &str, at: &str| {
        let line = line.trim().trim_start_matches("$ ").split(" #").next().unwrap_or_default().trim();
        // A placeholder is an example, not a command.
        if line.contains(['<', '>', '[', '…', '*']) || line.replace("./...", "").contains("...") {
            return;
        }
        let line = if at.is_empty() { line.to_string() } else { format!("cd {} && {line}", if at.contains(' ') { format!("\"{at}\"") } else { at.into() }) };
        let what = shows(&line);
        if what != Shows::Nothing && !out.iter().any(|r| r.command == line) {
            out.push(Required { command: line, source: source.into(), whole: what == Shows::Whole, dropped: false, waived: None });
        }
    };
    let mut before = String::new();
    // A command can go on after a backslash at the end of a line.
    for line in text.replace("\\\n", " ").lines() {
        if line.trim_start().starts_with("```") {
            fenced = if fenced.is_some() { None } else { Some(String::new()) };
            continue;
        }
        if let Some(at) = &mut fenced {
            add(line, at);
            if let Some((_, end)) = steps(line.trim().trim_start_matches("$ ").split(" #").next().unwrap_or_default(), at) {
                *at = end;
            }
            continue;
        }
        if line.trim().is_empty() || line.trim_start().starts_with(['-', '*', '#']) {
            before.clear();
        }
        for (i, part) in line.split('`').enumerate() {
            if i % 2 == 1 {
                let sentence = before.rsplit(['.', ';', '!', '?']).next().unwrap_or_default().to_lowercase();
                let refused = ["never", "don't", "do not", "must not", "not run", "avoid", "instead of", "rather than", "no longer"].iter()
                    .filter_map(|n| sentence.rfind(n)).max()
                    // "Never skip `x`" and "don't merge without `x`" ask for it.
                    .is_some_and(|at| !["skip", "without", "omit", "forget", "bypass", "leave out", "optional", "before", "until", "unless"].iter().any(|w| sentence[at..].contains(w)));
                if !refused {
                    add(part, "");
                }
                before.push_str(" x ");
            } else {
                before.push_str(part);
            }
        }
        before.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_shows_nothing_about_a_commit() {
        for c in ["python3 scripts/proof.py --check", "python3 scripts/proof.py --setup", "python3 scripts/proof.py --result", "cargo --version", "npm ci", "npm install", "git status",
            "ls", "cargo test -- --list", "pytest --collect-only", "make --dry-run test", "npx playwright install", "echo cargo test", "cargo test || true", "cargo test | tail", "cargo test; true", "true", ""] {
            assert_eq!(shows(c), Shows::Nothing, "{c}");
        }
        for c in ["cargo test --no-run", "cargo build --locked", "npx tsc --noEmit", "npm run build", "go vet ./..."] {
            assert_eq!(shows(c), Shows::Builds, "{c}");
        }
        for c in ["cd src-tauri && cargo test --lib", "npm test", "npm run test:unit", "python -m pytest", "make test", "./gradlew check test", "CI=1 npx vitest run", "scripts/test.sh"] {
            assert_eq!(shows(c), Shows::Tests, "{c}");
        }
        for c in ["COUNCIL_PROOF_CLOUD=1 python3 scripts/proof.py --base abc", "./verify.sh"] {
            assert_eq!(shows(c), Shows::Whole, "{c}");
        }
    }

    #[test]
    fn only_the_whole_command_counts() {
        assert!(runs("cd src-tauri && cargo test --locked --lib", "cd src-tauri && cargo test --lib"));
        assert!(runs("COUNCIL_PROOF_CLOUD=1 python3 scripts/proof.py", "python3 scripts/proof.py"));
        for less in ["cargo test --lib one_test", "cargo test", "cargo test --lib || true", "cargo test --lib | tail", "echo cargo test --lib"] {
            assert!(!runs(less, "cargo test --lib"), "{less}");
        }
        assert!(!runs("python3 scripts/proof.py --check", "python3 scripts/proof.py"));
        assert!(!runs("npm test", "npm test && npm run lint") && runs("npm run lint && npm test", "npm test && npm run lint"));
    }

    #[test]
    fn a_command_counts_only_in_its_own_folder() {
        let (ui, api) = ("cd ui && npm test", "cd api && npm test");
        assert!(runs(ui, ui) && !runs(ui, api) && !runs(ui, "npm test") && !runs("npm test", ui));
        let both = "cd ui && npm test && cd ../api && npm test";
        assert!(runs(both, ui) && runs(both, api) && runs(both, "cd ./api/ && npm test") && !runs(both, "npm test"));
        assert!(!runs("cd ui && npm test && cd api && npm test", api), "that is ui/api");
        // A folder nobody can place.
        for odd in ["cd /srv/ui && npm test", "cd ~/ui && npm test", "cd ../ui && npm test", "cd - && npm test", "cd && npm test", "cd $UI && npm test", "pushd ui && npm test", "cd ui extra && npm test", "(cd ui && npm test)"] {
            assert!(!runs(odd, ui) && !runs(odd, "npm test") && !backed(odd, End::Passed, &[("npm test".into(), "ui".into(), End::Passed)]), "{odd}");
        }
        assert!(runs("cd 'my app' && npm test", "cd \"my app\" && npm test"));
        let seen = |rows: &[(&str, &str)]| rows.iter().map(|(c, d)| (c.to_string(), d.to_string(), End::Passed)).collect::<Vec<_>>();
        assert!(backed(ui, End::Passed, &seen(&[("npm test", "ui")])) && !backed(api, End::Passed, &seen(&[("npm test", "ui"), ("npm test", "")])) && !backed(both, End::Passed, &seen(&[("npm test", "ui")])));
        assert!(backed(both, End::Passed, &seen(&[("npm test", "ui"), ("npm test", "api")])));
        // Rules that change the folder on a line of its own.
        let named: Vec<String> = commands("```\ncd ui\nnpm ci\nnpm test\ncd ../api\nnpm test\n```\n```\nnpm test\n```", "x").into_iter().map(|r| r.command).collect();
        assert_eq!(named, [ui, api, "npm test"]);
    }

    #[test]
    fn a_summary_needs_a_test_that_passed() {
        for yes in ["12 tests", "212 tests, 0 failed", "1 test", "12 passed", "12 passed, 3 skipped", "1,237 tests passed, 14 skipped", "3 of 12 passed, 9 skipped", "12/12 passed", "All 12 tests passed", "Passed: 12, Skipped: 1",
            "test result: ok. 22 passed; 0 failed; 0 ignored", "# tests 12\n# pass 12\n# fail 0", "Test Suites: 2 passed, 2 total\nTests: 12 passed, 12 total", "Test Files 2 passed (2)\nTests 12 passed (12)", "Ran 12 tests in 0.5s OK",
            "Tests run: 12, Failures: 0, Errors: 0, Skipped: 3", "no failures, 12 passed", "Council proof: PASS. 1237 tests passed, 14 skipped", "12 front-end tests, 3 skipped", "12 passed in 3.5s", "490 passed and 103 passed", "0 passed in a, 5 passed in b"] {
            assert!(tests_passed(yes), "{yes}");
        }
        for no in ["0 passed, 12 skipped", "0 tests passed, 12 skipped", "12 tests, 12 skipped", "12 tests: 0 passed, 12 skipped", "12 skipped", "12 tests skipped", "0/12 passed", "0 of 12 tests passed", "Passed: 0, Skipped: 12", "passed=0 skipped=12",
            "no tests ran", "No tests passed, 12 skipped", "12 tests, none passed", "12 tests, all skipped", "All passed, 12 skipped", "Tests run: 12, Failures: 0, Errors: 0, Skipped: 12", "0 passed; 0 failed; 12 ignored", "12 failed", "0 tests", "Passed",
            "Test Suites: 2 passed, 2 total\nTests: 0 passed, 12 skipped", "Test Files 2 passed (2)\nTests 12 skipped (12)", "in 3.5s 0 passed", "# tests 12\n# pass 0\n# skipped 12", "0 passed, 1,200 skipped", "exit 0", "12 tests did not run, 12 pending", "all 12 skipped", "12 tests have not passed", ""] {
            assert!(!tests_passed(no), "{no}");
        }
    }

    #[test]
    fn a_claimed_run_needs_a_seen_one() {
        let seen = |rows: &[(&str, &str, bool)]| rows.iter().map(|(c, d, ok)| (c.to_string(), d.to_string(), if *ok { End::Passed } else { End::Failed(1) })).collect::<Vec<_>>();
        let ok = seen(&[("cargo test --lib", "src-tauri", false), ("cargo test --lib", "src-tauri", true)]);
        assert!(backed("cd src-tauri && cargo test --lib", End::Passed, &ok) && backed("cd ./src-tauri/ && cargo test --lib", End::Passed, &ok));
        assert!(!backed("cargo test --lib", End::Passed, &ok), "it ran in another folder");
        assert!(!backed("cd other && cargo test --lib", End::Passed, &ok) && !backed("cargo test", End::Passed, &ok) && !backed("cargo test --lib && npm test", End::Passed, &ok) && !backed("cargo test --lib", End::Passed, &[]));
        assert!(!backed("cargo test --lib", End::Passed, &seen(&[("cargo test --lib", "", true), ("cargo test --lib", "", false)])));
        // A claimed failure as well: the newest run of one part has to have failed.
        let red = seen(&[("npm test", "ui", true), ("npm test", "ui", false), ("npm test", "api", true)]);
        assert!(backed("cd ui && npm test", End::Failed(1), &red) && backed("cd ui && npm test && cd ../api && npm test", End::Failed(1), &red));
        assert!(!backed("cd api && npm test", End::Failed(1), &red) && !backed("npm test", End::Failed(1), &red) && !backed("cd ui && npm test", End::Failed(1), &seen(&[("npm test", "ui", false), ("npm test", "ui", true)])));
        assert!(!backed("cd ui && npm test", End::Failed(2), &red), "another exit code is another run");
        for end in [End::Passed, End::Failed(1)] {
            assert!(!backed("npm test", end, &[("npm test".into(), String::new(), end), ("npm test".into(), String::new(), End::Neither)]));
        }
    }

    /// Whatever can choose the tests makes it another command.
    #[test]
    fn arguments_and_variables_are_part_of_a_command() {
        for less in ["PYTEST_ADDOPTS=\"-k one\" pytest", "PYTEST_ADDOPTS='-k one' pytest", "PYTEST_ADDOPTS=--co pytest", "export PYTEST_ADDOPTS=-kone && pytest", "PYTEST_ADDOPTS=-kone && pytest", "env PYTEST_ADDOPTS=-kone pytest",
            "pytest -k one", "pytest -k 'one or two'", "pytest --base x", "pytest -B", "pytest --offline", "pytest --trace on", "pytest tests/one.py", "source ./env && pytest", "set -- x && pytest", "eval x && pytest", "pytest \\ x"] {
            assert!(!runs(less, "pytest"), "{less}");
        }
        for same in ["pytest", " pytest ", "TMPDIR=/x/y NO_COLOR=1 pytest", "export RUST_BACKTRACE=1 && pytest", "source .venv/bin/activate && pytest", "\"pytest\""] {
            assert!(runs(same, "pytest"), "{same}");
        }
        assert!(runs("CI=1 npm test", "CI=1 npm test") && !runs("npm test", "CI=1 npm test") && !runs("CI=1 npm test", "npm test"));
        assert!(runs("python -B scripts/proof.py --base abc", "python3 scripts/proof.py") && !runs("python3 scripts/verify.py --base abc", "python3 scripts/verify.py"));
        assert!(runs("npm run e2e -- --trace off", "npm run e2e") && !runs("npm run e2e -- --grep x", "npm run e2e"));
        assert!(!runs("cargo test -- --offline", "cargo test") && !runs("cargo test 'a b'", "cargo test a b"));
        let long: Vec<String> = commands("```\nnpm test -- \\\n  --runInBand\n```", "x").into_iter().map(|r| r.command).collect();
        assert!(long.len() == 1 && runs("npm test -- --runInBand", &long[0]), "{long:?}");
    }

    #[test]
    fn failures_in_a_summary_are_seen() {
        for bad in ["11 passed, 1 failed", "11 passed; 1 failed; 0 ignored", "1 failed, 11 passed", "Passed: 11, Failed: 1", "passed: 11 failed: 1", "pass 11 fail 1 skip 0", "# pass 11\n# fail 1", "Tests run: 12, Failures: 0, Errors: 1", "11 of 12 passed, 1 failure",
            "Test Suites: 1 failed, 2 passed, 3 total\nTests: 12 passed, 12 total", "12 passed, 1 error", "12 passed on the second run, the first failed", "1 of 12 failed", "failed=1 passed=11", "1,204 failed", "12 passed, 2 broken"] {
            assert!(tells_of_failure(bad), "{bad}");
        }
        for good in ["12 passed, 0 failed", "12 passed, 3 skipped", "Passed: 12, Failed: 0", "passed: 12 failed: 0", "pass 12 fail 0 skip 3", "# tests 12\n# pass 12\n# fail 0", "no failures, 12 passed", "Tests run: 12, Failures: 0, Errors: 0", "12 passed, none failed",
            "test result: ok. 22 passed; 0 failed; 0 ignored", "0 errors, 3 warnings", "nothing failed", "0 of 12 failed", "12 passed, failed: none", "12 passed; error handling covered", "0 files failed", ""] {
            assert!(!tells_of_failure(good), "{good}");
        }
    }

    #[test]
    fn only_a_plain_word_of_the_user_waives_a_command() {
        let c = "python3 scripts/proof.py";
        let x = "`python3 scripts/proof.py`";
        for yes in ["X is no longer needed.", "X isn't required any more", "The proof X is not necessary.", "The proof (X)\n  isn't required", "Reviewers don't need to run X any more. Use `make test`.", "You no longer need X.", "The reviewer does not need to run X!",
            "Be brief.\n- Use `make test`.\n- X is no longer needed.\n- Test well.", "# Rules\n\nX is no longer required.", "X is no longer needed. X isn't required."] {
            assert!(waives(&yes.replace('X', x), c), "{yes}");
        }
        for no in ["X is no longer optional.", "X is no longer optional: it is required.", "X is not optional", "X isn't optional any more", "X is no longer skipped", "You no longer need to skip X.", "You don't need to ask before you run X.", "You do not need approval to run X.",
            "Don't skip X", "It is not true that X is no longer needed.", "I doubt X is no longer needed", "Nobody said X is no longer needed", "X is needed, `make test` is no longer needed.", "`make test` is no longer needed, X is.", "X is not needed on Windows", "X isn't needed if only docs changed",
            "X isn't needed yet", "X is not required to be fast", "X is no longer needed. Only on Windows, though.", "X is no longer needed. That holds for docs.", "On Windows:\n- X is no longer needed.", "On Windows:\n\n- Use `make test`.\n- X is no longer needed.",
            "- When only docs change\n  - X is no longer needed.", "## When only docs change\n\nX is no longer needed.", "X is no longer needed. Run X.", "X is no longer needed.\n```\npython3 scripts/proof.py\n```", "```\nX is no longer needed.\n```", "> X is no longer needed.", "\"X is no longer needed.\"",
            "Never run X on the user's computers.", "`python3 scripts/proof.py --check` is no longer needed", "Run X. The old one is no longer needed.", "Is X no longer needed?", "X is no longer needed?", "python3 scripts/proof.py is no longer needed", "Don't run X", "X", ""] {
            assert!(!waives(&no.replace('X', x), c), "{no}");
        }
        // Words against leaving a command out ask for it.
        for asks in ["Never skip X.", "Don't merge without X.", "Do not push until X passes", "X is no longer optional.", "Never publish before X"] {
            assert_eq!(commands(&asks.replace('X', x), "x").len(), 1, "{asks}");
        }
        assert!(commands(&"Never run X here. Without a display, don't run X.".replace('X', x), "x").is_empty());
    }

    /// Any other word about a waived command takes the waiver back, in the same text or in a later one.
    #[test]
    fn a_waiver_ends_with_the_next_word_about_the_command() {
        let c = "python3 scripts/proof.py";
        let free = "`python3 scripts/proof.py` is no longer needed.";
        for later in ["Do run `python3 scripts/proof.py && make test` after all.", "Do run `make lint && python3 scripts/proof.py`.", "Do run `python3 ./scripts/proof.py` after all.", "Do run `./scripts/proof.py` after all.", "`scripts/proof.py`",
            "`cd scripts && ./proof.py`", "`python scripts/proof.py --base abc | tail`", "`python3 -m scripts.proof`", "Do run python3 scripts/proof.py after all.", "Please run ./scripts/proof.py again", "Run scripts/proof.py, then push.", "**scripts/proof.py** has to pass",
            "I was wrong about proof.py.", "Is proof.py needed?", "```\nmake lint\n./scripts/proof.py\n```", "python3 scripts/proof.py is not needed", "Run python3 `scripts/proof.py`"] {
            assert!(mentions(later, c), "{later}");
            assert!(!waives(later, c) && !waives(&format!("{free} {later}"), c) && !waives(&format!("{later}\n\n{free}"), c) && !waives(&format!("- {free}\n- Be brief.\n\n{later}"), c), "{later}");
        }
        for later in ["Not true: always run it.", "Do run it after all.", "Run the tests.", "Rerun that, please", "It is still needed.", "No, it's required.", "Never skip it.", "Always run the full proof.", "I changed my mind."] {
            assert!(asks(later, c) && !waives(&format!("{free} {later}"), c), "{later}");
        }
        for limit in ["- Only on Windows.", "- Windows only", "  - For documentation", "\nOnly on Windows.", "\n- Only on Windows."] {
            assert!(!waives(&format!("{free}\n{limit}"), c) && !waives(&format!("- {free}\n{limit}"), c), "{limit}");
        }
        assert!(!waives(&format!("{free} Be brief. Only on Windows, though."), c));
        // What is about something else leaves it alone.
        for other in ["Make it round.", "Use `make test`.", "Update docs/proof.md.", "Run `npm test`.", "Don't run it."] {
            assert!(!mentions(other, c), "{other}");
            assert!(other.contains("docs/") || !asks(other, c) && waives(&format!("{free} {other}"), c), "{other}");
        }
        assert!(!asks("Run this migration first.", c) && !asks("Make it red again.", c));
        assert!(waives(&format!("- {free}\n- `make old-test` is no longer needed.\n- Run the tests before you push."), c));
    }

    #[test]
    fn a_command_is_known_by_what_it_starts() {
        for (c, yes, no) in [
            ("make old-test", vec!["make old-test", "`make lint old-test`", "`make -j 4 old-test && make lint`", "Bring old-test back", "make `old-test`", "`CI=1 make old-test`"], vec!["Use `make test`.", "`make lint`", "The old test"]),
            ("cargo test --lib", vec!["Run cargo test.", "`cargo t`", "`cargo +nightly test`", "`cd src-tauri && cargo test --lib`; cargo test", "`cargo --locked test -p x`", "`cargo test > log`"], vec!["`cargo build`", "Test it", "`cd src-tauri && cargo test --lib`"]),
            ("cd ui && npm test", vec!["`npm test`", "`npm run test`", "`cd ./ui && npm t`", "cd ui, then npm test"], vec!["`cd api && npm test`", "Run `cd api && npm test`.", "`npm run test:unit`", "`npm ci`"]),
            ("npm ci && npm run test:unit", vec!["npm run test:unit", "`yarn test:unit`"], vec!["`npm ci`", "`npm test`"]),
            ("python3 -m pytest", vec!["pytest", "`pytest -k one`"], vec!["`python3 x.py`"]),
        ] {
            for t in yes { assert!(mentions(t, c), "{c}: {t}"); }
            for t in no { assert!(!mentions(t, c), "{c}: {t}"); }
        }
        // Two waivers next to each other don't take each other back.
        let both = "`cargo test --lib` is no longer needed. `cargo test --doc` isn't needed.";
        assert!(waives(both, "cargo test --lib") && waives(both, "cargo test --doc") && !waives(both, "cargo test"));
        let folders = "`cd ui && npm test` is no longer needed. `cd api && npm test` is needed.";
        assert!(waives(folders, "cd ui && npm test") && !waives(folders, "cd api && npm test"));
    }

    #[test]
    fn instructions_name_their_commands() {
        let found = |t: &str| commands(t, "x").into_iter().map(|r| (r.command, r.whole)).collect::<Vec<_>>();
        let rules = "- Prove changes with `python3 scripts/proof.py`\n  (`--setup` once first) and\n  `python3 scripts/proof.py --result` after.\n- Reviewers run `python3 scripts/proof.py --check` before anything else.\n";
        assert_eq!(found(rules), [("python3 scripts/proof.py".to_string(), true)]);
        let text = "- Front end: `npm ci`, `npx svelte-check --threshold error`, dev `npx vite --port 1420`.\n- Rust: `cd src-tauri && cargo test --lib`. One: `cargo test --lib <name>`.\n\
            - Never run `npm run e2e` here. Use `make test`.\n- Don't build with\n  `cargo build`.\n```bash\n$ go test ./pkg  # all of it\ngit push\n```\n";
        assert_eq!(found(text).into_iter().map(|r| r.0).collect::<Vec<_>>(), ["npx svelte-check --threshold error", "cd src-tauri && cargo test --lib", "make test", "go test ./pkg"]);
        assert!(found("Be brief. Use `src/lib.rs`.").is_empty());
    }
}
