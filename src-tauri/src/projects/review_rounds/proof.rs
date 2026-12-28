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
    /// Where the user says that it isn't needed, judged on the user's full words.
    #[serde(default)]
    pub waived: Option<String>,
    /// The user asked for this very command, so the project's whole proof can't stand in for it.
    #[serde(default)]
    pub must: bool,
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
            // The shell can end there, or do something else for a name that follows.
            Some("source" | "." | "pushd" | "popd" | "set" | "unset" | "alias" | "eval" | "declare" | "typeset" | "env" | "exit" | "exec" | "return" | "trap" | "shopt" | "enable" | "hash" | "function" | "builtin" | "command" | "!") => return None,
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

/// Options that list, plan, compile or explain tests and run none.
const LISTS: [&str; 27] = ["--help", "-h", "--version", "-V", "--dry-run", "--dryrun", "--dry", "--collect-only", "--co", "--collectOnly", "--show-only", "--show-config", "--showConfig", "--just-print", "--recon", "--question",
    "--touch", "--if-present", "--passWithNoTests", "--pass-with-no-tests", "--setup-plan", "--setup-only", "--notest", "--install-only", "--print-labels", "--test-dry-run", "--summary-only"];

/// Whether this option of `program` makes it run nothing.
fn lists(program: &str, w: &str) -> bool {
    let name = w.split('=').next().unwrap_or(w);
    // `--list`, `--listTests`, `--list-tests`, `--listenvs`, `--collect`.
    if LISTS.contains(&name) || name.starts_with("--list") || name.starts_with("--collect") && program != "npm" {
        return true;
    }
    // Several short options in one word, up to the first one that takes a value.
    let short = |any: &str, valued: &str| name.starts_with('-') && !name.starts_with("--") && name[1..].chars().take_while(|c| !valued.contains(*c)).any(|c| any.contains(c));
    match program {
        "make" | "gmake" => short("nqtpv", "CfIjloWEO"),
        "just" => short("nls", "dfE") || matches!(name, "--show" | "--evaluate" | "--summary" | "--choose"),
        "task" => short("nla", "dtoC") || matches!(name, "--status" | "--summary"),
        "rake" => short("nTPDW", "fIrRe") || matches!(name, "--tasks" | "--prereqs" | "--describe" | "--where"),
        "gradle" | "gradlew" => name == "-m",
        "ctest" => name == "-N",
        "go" => matches!(name, "-list" | "-n"),
        "tox" => short("lan", "ecxp") || name == "--showconfig",
        "nox" => name == "-l",
        "dotnet" => name == "-t",
        "swift" => name == "-l",
        "pytest" | "py.test" => matches!(name, "--fixtures" | "--funcargs" | "--fixtures-per-test" | "--markers" | "--cache-show"),
        "jest" => matches!(name, "--init" | "--clearCache"),
        _ => false,
    }
}

/// Whether a variable makes a run list or skip its tests: by an option in its value
/// (`PYTEST_ADDOPTS=--collect-only`), or by its name (`DRY_RUN=1`).
fn variable_lists(program: &str, name: &str, value: &str) -> bool {
    let low = name.to_lowercase();
    let off = matches!(value.trim().to_lowercase().as_str(), "" | "0" | "false" | "no" | "off");
    if matches!(low.as_str(), "makeflags" | "gnumakeflags" | "mflags") {
        // Its first word can go without the dash.
        return value.split_whitespace().enumerate().any(|(i, w)| lists("make", w) || i == 0 && !w.starts_with('-') && !w.contains('=') && lists("make", &format!("-{w}")));
    }
    !off && low.split('_').any(|p| matches!(p, "dry" | "dryrun" | "list" | "listonly" | "collect" | "skip" | "notest" | "norun" | "noop"))
        || value.split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ',')).any(|w| w.starts_with('-') && (lists(program, w) || skips(w)))
}

/// Options that build and leave the tests out.
fn skips(w: &str) -> bool {
    ["-DskipTests", "-DskipITs", "-Dmaven.test.skip"].iter().any(|p| w.starts_with(p)) && !w.ends_with("=false")
}

/// The words without what only starts another program: `npx`, `uv run`, `python3 -m`.
fn unwrapped(w: &[String]) -> &[String] {
    let mut w = w;
    loop {
        let v: Vec<&str> = w.iter().take(3).map(String::as_str).collect();
        let n = match v.as_slice() {
            ["npx" | "bunx", ..] => 1,
            ["npm" | "pnpm" | "yarn", "exec" | "dlx" | "x", ..] | ["bun", "x", ..] | ["uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye", "run", ..] | ["bundle", "exec", ..] => 2,
            ["yarn" | "pnpm" | "bun", "vitest" | "jest" | "playwright" | "mocha" | "cypress" | "ava", ..] => 1,
            ["python3", "-m", "pytest" | "unittest" | "nose2" | "tox" | "nox", ..] => 2,
            _ => return w,
        };
        w = &w[n..];
        while w.first().is_some_and(|x| x.starts_with('-')) && !w.first().is_some_and(|x| lists("", x)) {
            w = &w[1..];
        }
    }
}

fn shows_one(step: &Step) -> Shows {
    use Shows::*;
    let whole: Vec<&str> = step.words.iter().map(String::as_str).collect();
    let w = unwrapped(&step.words);
    let mut v: Vec<&str> = w.iter().map(String::as_str).collect();
    let Some(first) = v.first().copied() else { return Nothing };
    let program = base(first).to_string();
    if whole.iter().skip(1).any(|w| lists(&program, w)) || step.env.iter().any(|(n, value)| variable_lists(&program, n, value)) {
        return Nothing;
    }
    // `cargo +nightly -q test`
    if program == "cargo" {
        while v.get(1).is_some_and(|w| w.starts_with(['+', '-'])) {
            let valued = matches!(v[1], "--config" | "--color" | "-Z" | "-C");
            v.drain(1..if valued { 3.min(v.len()) } else { 2 });
        }
    }
    let listed = |w: &str| part_of(w, &["list", "dry", "collect", "plan"]);
    let tests = |w: &str| part_of(w, &["test", "tests", "e2e", "spec", "proof", "verify", "ci"]) && !listed(w);
    let builds = |w: &str| part_of(w, &["build", "check", "lint", "typecheck", "types"]);
    let task = |w: &str| if tests(w) { Tests } else if builds(w) { Builds } else { Nothing };
    // The first word that isn't an option: what a program with several tasks is told to do.
    let told = v.iter().skip(1).find(|w| !w.starts_with(['-', '+'])).copied().unwrap_or_default();
    match v.as_slice() {
        ["cargo", "test" | "t", rest @ ..] => if rest.contains(&"--no-run") { Builds } else { Tests },
        ["cargo", "nextest", rest @ ..] => if rest.contains(&"--no-run") { Builds } else if matches!(rest.iter().find(|w| !w.starts_with('-')), Some(&"run" | &"r")) { Tests } else { Nothing },
        ["cargo", "build" | "b" | "check" | "c" | "clippy" | "doc" | "fmt", ..] => Builds,
        ["npm" | "pnpm" | "yarn" | "bun", "test" | "t", ..] => Tests,
        ["npm" | "pnpm" | "yarn" | "bun", "run" | "run-script", name, ..] => task(name),
        ["bazel" | "bazelisk", ..] => match told { "test" | "coverage" if !v.contains(&"--nobuild") => Tests, "build" => Builds, _ => Nothing },
        ["swift", ..] => match told { "test" if !v.contains(&"list") => Tests, "build" => Builds, _ => Nothing },
        ["deno", "test", ..] if v.contains(&"--no-run") => Builds,
        ["yarn" | "pnpm" | "make" | "gmake" | "just" | "task" | "rake" | "tox" | "nox" | "gradle" | "./gradlew" | "mvn" | "./mvnw" | "deno" | "mix" | "dotnet", rest @ ..] => {
            if matches!(program.as_str(), "tox") && matches!(told, "list" | "l" | "config" | "c" | "devenv" | "d" | "depends" | "quickstart") || matches!(program.as_str(), "gradle" | "gradlew") && matches!(told, "tasks" | "help" | "projects") {
                return Nothing;
            }
            let mut left_out = false;
            let found = rest.iter().filter(|w| {
                // `gradle build -x test`
                let out = std::mem::replace(&mut left_out, matches!(**w, "-x" | "--exclude-task"));
                !out && !w.starts_with('-')
            }).map(|w| task(w)).fold(Nothing, |a, b| if b > a { b } else { a });
            if rest.iter().any(|w| skips(w)) { return if found == Nothing { Nothing } else { Builds }; }
            if found == Nothing && matches!(v[0], "tox" | "nox") { Tests } else if found == Nothing && v[0] == "make" && rest.is_empty() { Builds } else { found }
        }
        ["vitest", ..] => if matches!(told, "list" | "init" | "bench") { Nothing } else { Tests },
        ["playwright", ..] => if told == "test" { Tests } else { Nothing },
        ["cypress", ..] => if told == "run" { Tests } else { Nothing },
        ["jest" | "mocha" | "ava" | "pytest" | "py.test" | "unittest" | "nose2" | "ctest" | "phpunit" | "rspec", ..] => Tests,
        ["tsc" | "svelte-check" | "eslint" | "prettier" | "vue-tsc" | "biome", ..] => Builds,
        ["vite" | "tauri" | "next", rest @ ..] if rest.contains(&"build") => Builds,
        // `-c` only compiles them.
        ["go", "test", rest @ ..] => if rest.contains(&"-c") { Builds } else { Tests },
        ["go", "build" | "vet", ..] => Builds,
        ["python3" | "bash" | "sh" | "node" | "ruby" | "perl", file, rest @ ..] if !file.starts_with('-') => script(file, rest),
        [file, rest @ ..] if file.contains('/') => script(file, rest),
        _ => Nothing,
    }
}

/// What the best part of this command line shows.
pub fn shows(line: &str) -> Shows {
    parts(line).unwrap_or_default().iter().map(shows_one).fold(Shows::Nothing, |a, b| if b > a { b } else { a })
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

/// Whether this line joins several builds or tests with `&&`. If it fails, nobody can tell which of
/// them did, and those behind it never started.
pub fn chained(command: &str) -> bool {
    parts(command).unwrap_or_default().iter().filter(|s| shows_one(s) > Shows::Nothing).count() > 1
}

/// Whether a failed run only says that the project's proof couldn't run there. Such a proof ends with 2
/// when it knows nothing about the commit (docs/proof.md), or says so. For `make` and most other
/// programs 2 is an ordinary failure.
pub fn not_run(command: &str, exit_code: i64, summary: &str) -> bool {
    if format!(" {} ", plain_words(summary).join(" ")).contains(" council proof not run ") {
        return true;
    }
    let proof = parts(command).unwrap_or_default().iter().any(|s| {
        let w = unwrapped(&s.words);
        !matches!(w.first().map(|p| base(p)), None | Some("make" | "gmake" | "just" | "task")) && w.iter().filter(|w| !w.starts_with('-')).take(3).any(|w| part_of(base(w), &["proof"]))
    });
    let said = plain_words(summary).join(" ");
    let says = ["not run", "cant run it", "cannot run it", "couldnt run", "could not run", "nothing is known"].iter().any(|p| format!(" {said} ").contains(&format!(" {p} ")));
    proof && exit_code == 2 || says && shows(command) == Shows::Whole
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
    let mut newest = ran.iter().map(|part| seen.iter().rev().find(|(steps, _)| steps.contains(part)));
    if matches!(end, End::Failed(_)) {
        // A chain that failed doesn't say which of its commands did, so it backs only a claim of all of it.
        newest.any(|r| r.is_some_and(|(steps, e)| *e == end && steps.iter().all(|s| ran.contains(s))))
    } else {
        newest.all(|r| r.is_some_and(|(_, e)| *e == end))
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Word { Number(i64), Pass, Skip, Fail, Error, Tests, Of, All, Sign, Stop, Listed, Never, Ok, Other }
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
                // Found, and maybe never run.
                "collected" | "collect" | "collecting" | "listed" | "list" | "listing" | "selected" | "found" | "discovered" | "available" | "planned" | "enumerated" | "compiled" => Listed,
                "would" | "dry" | "dryrun" => Never,
                "ok" => Ok,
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

/// Whether a summary says that at least one test ran and passed. "0 passed, 12 skipped" doesn't, and
/// neither does "12 tests, 12 skipped", "12 tests" or "12 tests collected".
pub fn tests_passed(summary: &str) -> bool {
    let words = lex(summary, false);
    if words.contains(&Never) {
        return false;
    }
    let of = |kind: &[Word]| (0..words.len()).filter(|i| kind.contains(&words[*i])).filter_map(|i| number(&words, i)).collect::<Vec<i64>>();
    let passed = of(&[Pass]);
    if !passed.is_empty() {
        return passed.iter().any(|n| *n > 0);
    }
    // No number of passed tests: all of them, less those that didn't run or didn't pass, if it also says
    // that they ran and none failed: "12 tests, 0 failed", "Ran 12 tests OK".
    let not = [Skip, Fail, Error];
    let bad = of(&[Fail, Error]);
    if words.contains(&Listed) || !words.contains(&Ok) && (bad.is_empty() || bad.iter().any(|n| *n != 0)) {
        return false;
    }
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

/// Whether a line opens or closes a block of code. "```make test```" on one line does neither.
fn fence(line: &str) -> bool {
    let line = line.trim_start_matches(|c: char| c.is_whitespace() || c == '>');
    line.starts_with("```") && !line.trim_start_matches('`').contains('`') || line.starts_with("~~~")
}

fn blocks(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    let (mut fenced, mut apart) = (false, true);
    for line in text.lines() {
        let (body, indent) = (line.trim(), line.len() - line.trim_start().len());
        if fence(line) {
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
    let text = text.to_lowercase();
    text.split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '’' | '“' | '”' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | '|' | '&' | '=' | '$' | '*' | '!' | '?' | '…' | '—' | '–'))
        .map(|w| w.trim_matches(['_', ':', '~']).trim_end_matches(['.', ':'])).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// Only the letters and digits: "don't" is one word, and Markdown, dashes and paths come apart.
fn plain_words(text: &str) -> Vec<String> {
    text.to_lowercase().replace(['\'', '’', '\u{ad}', '\u{200b}'], "").split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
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

/// Whether a piece of code runs this command or a part of it: in a longer line, by another path or with
/// other options. One that says it runs in another folder is another command, but a script is the same
/// from everywhere.
fn code_names(code: &str, command: &str) -> bool {
    let Some(ran) = parts(code) else { return parts(command).unwrap_or_default().iter().any(|step| name(step).is_some_and(|n| found(&n, &tokens(code)))) };
    parts(command).unwrap_or_default().iter().filter(|s| !setup(s)).any(|want| {
        name(want).is_some_and(|n| ran.contains(want) || ran.iter().any(|s| {
            (matches!(n, Name::Script(_)) || s.folder.is_empty() || s.folder == want.folder) && found(&n, &tokens(&s.words.join(" ")))
        }))
    })
}

/// The lines inside blocks of code.
fn fenced(text: &str) -> impl Iterator<Item = &str> {
    let mut inside = false;
    text.lines().filter(move |l| {
        let mark = fence(l);
        inside ^= mark;
        inside && !mark
    })
}

/// A sentence of a block: `\u{1}` stands for the command, `\u{3}` for another way to run it or a part
/// of it, and `\u{2}` for code that is another build or test. Other code stays as words.
struct Sentence(String);

impl Sentence {
    /// It says, whole, that a command isn't needed.
    fn exempts(&self) -> bool {
        exempts(self.0.replace(['\u{2}', '\u{3}'], "\u{1}").trim().trim_end_matches('.'))
    }

    fn words(&self) -> Vec<String> {
        plain_words(&self.0.replace('\u{2}', " "))
    }
}

fn sentences(block: &str, command: &str) -> Vec<Sentence> {
    let block: String = block.chars().filter(|c| !matches!(c, '\u{1}'..='\u{3}')).collect();
    // With a mark missing nobody can tell what is code.
    let paired = block.matches('`').count() % 2 == 0;
    let mut form = String::new();
    for (n, part) in block.split('`').enumerate() {
        match (paired && n % 2 == 1, part) {
            (true, "") => {}
            (true, p) if same(p, command) => form.push('\u{1}'),
            (true, p) if code_names(p, command) => form.push('\u{3}'),
            (true, p) if another(p, command) => form.push('\u{2}'),
            (_, p) => form.push_str(&format!("{}{p}", if n > 0 { " " } else { "" })),
        }
    }
    let form = form.replace('’', "'").replace("(\u{1} )", "\u{1}").replace("(\u{3} )", "\u{3}").replace(['!', ';'], ".").replace('?', "?.").to_lowercase();
    cut(&form).into_iter().map(|s| Sentence(s.into())).collect()
}

fn setup(s: &Step) -> bool {
    matches!(s.words.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["npm" | "pnpm" | "yarn" | "bun", "ci" | "install" | "i"])
}

/// Whether this code is plainly another build, test or set-up than the command.
fn another(code: &str, command: &str) -> bool {
    let Some(steps) = parts(code).filter(|s| !s.is_empty()) else { return false };
    steps.iter().all(|s| shows_one(s) > Shows::Nothing || setup(s)) && !code_names(code, command) && !plain_words(code).iter().any(|w| own_words(command).contains(w))
}

/// The words only this command has: `smoke` of `python3 scripts/smoke.py`.
fn own_words(command: &str) -> Vec<String> {
    const COMMON: [&str; 42] = ["python3", "python", "bash", "sh", "node", "ruby", "perl", "npx", "bunx", "npm", "pnpm", "yarn", "bun", "cargo", "make", "just", "task", "go", "rake", "gradle", "gradlew", "mvn", "mvnw", "deno", "mix",
        "dotnet", "swift", "bazel", "uv", "poetry", "exec", "scripts", "script", "tools", "bin", "src", "py", "js", "ts", "mjs", "rb", "m"];
    parts(command).unwrap_or_default().iter().flat_map(|s| s.words.iter().filter(|w| !w.starts_with(['-', '+'])).flat_map(|w| plain_words(w)).collect::<Vec<_>>())
        .filter(|w| !COMMON.contains(&w.as_str()) && !topic(w) && w.len() > 1 && !w.bytes().all(|b| b.is_ascii_digit())).collect()
}

/// A word about builds, tests, or running something.
fn topic(w: &str) -> bool {
    matches!(w, "test" | "tests" | "tested" | "testing" | "retest" | "proof" | "proofs" | "prove" | "proves" | "proved" | "proven" | "proving" | "check" | "checks" | "checked" | "checking" | "recheck" | "build" | "builds" | "building" | "rebuild"
        | "built" | "run" | "runs" | "running" | "ran" | "rerun" | "reruns" | "rerunning" | "ci" | "e2e" | "suite" | "suites" | "smoke" | "lint" | "linting" | "regression" | "regressions" | "pytest" | "unittest" | "vitest" | "jest" | "ctest"
        | "playwright" | "cargo" | "npm" | "skip" | "skips" | "skipped" | "skipping" | "omit" | "omitted" | "waive" | "waived" | "waiver" | "exempt" | "exemption" | "excuse" | "excused")
        || ["verif", "validat", "execut"].iter().any(|p| w.starts_with(p))
}

/// Words with which a sentence says nothing of its own. One made only of them answers or takes back
/// what was said before: "Yes, always.", "No, keep it.", "I changed my mind."
const ANSWERS: &[&str] = &["no", "nope", "nah", "yes", "yeah", "yep", "do", "does", "did", "dont", "doing", "done", "it", "its", "that", "thats", "this", "them", "they", "these", "those", "keep", "keeps", "kept", "still", "again", "anyway",
    "anyways", "always", "never", "nevermind", "not", "isnt", "wasnt", "true", "right", "correct", "false", "back", "please", "i", "im", "ive", "we", "you", "my", "your", "our", "me", "the", "a", "an", "is", "are", "was", "were", "be", "been", "to",
    "of", "on", "in", "as", "at", "about", "and", "or", "but", "so", "then", "now", "after", "before", "all", "every", "everything", "both", "each", "time", "must", "need", "needs", "needed", "require", "required", "mandatory", "necessary",
    "should", "will", "would", "have", "has", "had", "want", "id", "rather", "sorry", "mistake", "wrong", "mind", "changed", "forget", "ignore", "disregard", "scratch", "undo", "revert", "cancel", "stop", "wait", "actually", "second",
    "thought", "thoughts", "last", "previous", "earlier", "message", "what", "said", "usual", "put", "take", "bring", "leave", "drop", "really", "definitely", "stays", "stands", "remains", "applies", "too", "also", "just", "without",
    "exceptions", "exception"];

/// Whether a sentence could ask for the command, for tests in general, or take a waiver back. It only ever
/// ends a waiver, so it is as wide as it can be: what is left out is about something else.
fn unsettles(s: &Sentence, command: &str) -> bool {
    if s.0.contains(['\u{1}', '\u{3}']) {
        return true;
    }
    // "Don't run it": the same as before.
    let all = s.words();
    let v: Vec<&str> = all.iter().map(String::as_str).collect();
    let it = |w: &str| matches!(w, "it" | "that" | "this" | "them" | "they" | "these" | "those" | "everything" | "all" | "both" | "thats" | "its");
    if !s.0.contains('?') && matches!(v.as_slice(), ["dont" | "never", "run", w] | ["do", "not", "run", w] if it(w)) {
        return false;
    }
    // "Run `npm test`" and "use `npm test`" are about that one.
    let mut words: Vec<String> = vec![];
    for (i, piece) in s.0.split('\u{2}').enumerate() {
        if i > 0 && words.last().is_some_and(|w| matches!(w.as_str(), "run" | "rerun" | "running" | "execute")) {
            words.pop();
        }
        words.extend(plain_words(piece));
    }
    let own = own_words(command);
    let any = |f: &dyn Fn(&str) -> bool| words.iter().any(|w| f(w));
    let need = |w: &str| matches!(w, "need" | "needs" | "needed" | "require" | "requires" | "required" | "mandatory" | "necessary" | "must" | "obligatory" | "compulsory");
    let phrase = |p: &str| format!(" {} ", words.join(" ")).contains(&format!(" {p} "));
    any(&|w| topic(w) || own.iter().any(|o| o == w)) || any(&it) && any(&need) || !words.is_empty() && !s.0.contains('\u{2}') && words.iter().all(|w| ANSWERS.contains(&w.as_str()))
        || ["after all", "not true", "isnt true", "changed my mind", "take that back", "take it back", "bring it back", "put it back", "scratch that", "forget that", "ignore that", "ignore my", "was wrong", "a mistake", "second thought", "second thoughts", "undo that",
            "as before", "no exceptions"].iter().any(|p| phrase(p))
}

/// Whether a line in a block of code is anything but plainly another command.
fn line_unsettles(line: &str, command: &str) -> bool {
    let line = line.trim().trim_start_matches("$ ").split(" #").next().unwrap_or_default().trim();
    let own = own_words(command);
    code_names(line, command) || !another(line, command) && plain_words(line).iter().any(|w| topic(w) || own.contains(w))
}

/// Whether the user says here, in so many words and without a condition, that this command isn't
/// needed. Nothing else in the text may be about it, about tests in general, or limit what was said:
/// then the text isn't clear.
pub fn waives(text: &str, command: &str) -> bool {
    let all = blocks(text);
    let parsed: Vec<Vec<Sentence>> = all.iter().map(|b| sentences(&b.text, command)).collect();
    let mut waived = false;
    for (i, b) in all.iter().enumerate() {
        for (at, s) in parsed[i].iter().enumerate() {
            if !s.exempts() {
                if unsettles(s, command) {
                    return false;
                }
                continue;
            }
            if !s.0.contains('\u{1}') {
                continue;
            }
            // What comes before a list, above it or after the sentence can limit it.
            let next = parsed[i].get(at + 1).is_some_and(|n| limits(&n.0));
            let later = parsed[i][at + 1..].iter().any(|n| limits_back(&n.0));
            let heading = all[..i].iter().rev().find(|x| x.kind == '#').is_some_and(|h| limits(&h.text));
            let above = all[..i].iter().rev().find(|x| !(x.kind == '-' && b.kind == '-' && x.indent == b.indent));
            let under = above.is_some_and(|x| x.kind != '#' && (x.text.ends_with(':') || (x.kind == '-' && x.indent < b.indent)));
            let below = all.get(i + 1).filter(|n| n.kind != '#').is_some_and(|n| {
                let child = n.indent > b.indent || n.kind == '-' && b.kind != '-';
                parsed[i + 1].iter().filter(|s| !s.exempts()).any(|s| child && limits(&s.0) || limits_back(&s.0))
            });
            if next || later || heading || under || below {
                return false;
            }
            waived = true;
        }
    }
    waived && !fenced(text).any(|l| line_unsettles(l, command))
}

/// Whether a later text ends a waiver of this command: it names it in any way, could be about running
/// tests, or answers, limits or takes back what was said before.
pub fn touches(text: &str, command: &str) -> bool {
    blocks(text).iter().flat_map(|b| sentences(&b.text, command)).filter(|s| !s.exempts()).any(|s| unsettles(&s, command) || s.words().len() <= 6 && limits_back(&s.0))
        // Another command that isn't needed says nothing about this one, but a part of this one does.
        || blocks(text).iter().flat_map(|b| sentences(&b.text, command)).any(|s| s.exempts() && s.0.contains(['\u{1}', '\u{3}']))
        || fenced(text).any(|l| line_unsettles(l, command))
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
            out.push(Required { command: line, source: source.into(), whole: what == Shows::Whole, dropped: false, waived: None, must: false });
        }
    };
    let mut before = String::new();
    // A command can go on after a backslash at the end of a line.
    for line in text.replace("\\\n", " ").lines() {
        if fence(line) {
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

/// Programs that look, fetch, move or remove, and prove nothing.
const NO_PROOF: [&str; 31] = ["git", "gh", "ls", "cat", "echo", "cd", "curl", "wget", "rm", "cp", "mv", "mkdir", "chmod", "sudo", "ssh", "kill", "docker", "podman", "apt", "apt-get", "dnf", "brew", "pip", "pip3", "which", "true", "sleep", "export", "council", "claude", "codex"];

/// A command the user asks for by name can have any name. What installs, starts or releases something is
/// left to the reviewer: nobody runs that because a list says so.
fn demandable(command: &str) -> bool {
    let Some(steps) = parts(command).filter(|s| !s.is_empty()) else { return false };
    steps.iter().all(|s| {
        let w = unwrapped(&s.words);
        let Some(first) = w.first() else { return false };
        let program = base(first);
        let acts = s.words.iter().any(|w| part_of(w, &["release", "deploy", "publish", "push", "upload", "install", "uninstall", "setup", "login", "delete", "remove", "clean", "reset", "destroy", "serve", "server", "dev", "watch", "start", "preview", "migrate"]));
        let named = first.chars().all(|c| c.is_ascii_alphanumeric() || "._-/@+".contains(c)) && first.chars().any(char::is_alphabetic);
        // `src/lib.rs` is a file to read.
        let file = first.contains('/') && base(first).rsplit_once('.').is_some_and(|(_, e)| !matches!(e, "sh" | "bash" | "py" | "js" | "mjs" | "cjs" | "ts" | "rb" | "pl" | "ps1"));
        named && !file && !acts && !NO_PROOF.contains(&program) && !(packages(program) && matches!(w.get(1).map(String::as_str), None | Some("ci" | "i" | "add")))
            && !s.words.iter().skip(1).any(|w| lists(program, w) || matches!(w.as_str(), "--check" | "--setup" | "--result" | "--landed" | "--fetch"))
    })
}

/// Whether these words tell somebody to run what they name.
fn demands(text: &str) -> bool {
    let words = plain_words(text);
    words.iter().any(|w| matches!(w.as_str(), "run" | "runs" | "rerun" | "running" | "execute" | "pass" | "passes" | "must" | "required" | "requires" | "require" | "mandatory" | "always"))
}

/// Whether they leave no choice, not even that of a proof that covers it.
fn insists(text: &str) -> bool {
    plain_words(text).iter().any(|w| matches!(w.as_str(), "must" | "always" | "also" | "every" | "each" | "required" | "mandatory" | "has" | "needs"))
}

/// Whether these words say that something isn't to be run, or isn't needed.
fn declines(text: &str) -> bool {
    let said = format!(" {} ", plain_words(text).join(" "));
    let turned = ["skip", "without", "omit", "forget", "optional", "before", "until", "unless"].iter().any(|w| said.contains(&format!(" {w} ")));
    !turned && ["never", "dont", "do not", "must not", "not run", "avoid", "instead of", "rather than", "no longer", "not needed", "isnt needed", "not required", "isnt required", "not necessary", "isnt necessary", "no need"].iter().any(|n| said.contains(&format!(" {n} ")))
}

/// A line of code as one command: without a prompt, a comment, or what only shows its output.
fn one_line(code: &str) -> Option<String> {
    let line = code.trim().trim_start_matches("$ ").split(" #").next().unwrap_or_default().trim();
    let line = if parts(line).is_some() { line } else { line.split(['|', ';', '>']).next().unwrap_or_default().trim().trim_end_matches(" 2").trim() };
    (!line.is_empty() && !line.contains(['<', '>', '[', '…', '*']) && !line.replace("./...", "").contains("...")).then(|| line.to_string())
}

/// The commands of one line, each with the `cd` before it. Whole when a variable in it can matter for the rest.
fn singles(line: &str) -> Vec<String> {
    if !parts(line).is_some_and(|p| p.iter().all(|s| s.env.is_empty())) {
        return vec![line.into()];
    }
    let (mut before, mut out) = (vec![], vec![]);
    for part in line.split("&&").map(str::trim) {
        if part.starts_with("cd ") {
            before.push(part);
        } else {
            out.push(before.iter().copied().chain([part]).collect::<Vec<_>>().join(" && "));
        }
    }
    out
}

/// A command written without code marks right after "run": "must also run make e2e on every commit".
fn bare(sentence: &str) -> Option<String> {
    let sentence = sentence.replace(['—', '–'], " , ");
    let sign = |c: char| "*_\"',;:()“”!?".contains(c);
    let words: Vec<&str> = sentence.split_whitespace().map(|w| w.trim_start_matches(sign).trim_end_matches(|c| sign(c) || c == '.')).filter(|w| !w.is_empty()).collect();
    let low: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let at = (0..words.len()).find(|i| matches!(low[*i].as_str(), "run" | "rerun" | "execute"))? + 1;
    let rest = &words[at..];
    let mut take = match rest {
        ["python3" | "python" | "bash" | "sh" | "node" | "ruby" | "perl", "-m", _, ..] => 3,
        ["python3" | "python" | "bash" | "sh" | "node" | "ruby" | "perl", file, ..] if file.contains(['.', '/']) => 2,
        ["npm" | "pnpm" | "yarn" | "bun", "run" | "run-script", _, ..] | ["cargo", "nextest", _, ..] => 3,
        ["cargo", first, ..] if first.starts_with('+') => 3,
        ["npm" | "pnpm" | "yarn" | "bun" | "cargo" | "npx" | "bunx" | "make" | "just" | "task" | "go" | "rake" | "tox" | "nox" | "gradle" | "./gradlew" | "mvn" | "dotnet" | "swift" | "mix" | "deno" | "bazel", _, ..] => 2,
        ["pytest" | "vitest" | "jest" | "ctest" | "phpunit" | "rspec", ..] => 1,
        [file, ..] if file.contains('/') && demandable(file) => 1,
        _ => return None,
    }.min(rest.len());
    while rest.get(take).is_some_and(|w| w.starts_with('-') && w.len() > 1) {
        take += 1;
    }
    let line = rest[..take].join(" ");
    // "Run, make sure ..." and "it must run just fine" name none.
    let english = matches!(rest[0], "make" | "just" | "task" | "go");
    (if english { shows(&line) > Shows::Nothing || rest.get(1).is_some_and(|w| w.contains(['-', '_', ':'])) } else { shows(&line) > Shows::Nothing || demandable(&line) }).then_some(line)
}

/// The builds and tests the user asks a reviewer for: every one written as code, whatever its name when
/// the sentence or the list it is in says to run it, and one without code marks after "run".
pub fn wanted(text: &str, source: &str) -> Vec<Required> {
    let mut out: Vec<Required> = vec![];
    let mut add = |command: String, must: bool| match out.iter_mut().find(|r| r.command == command) {
        Some(r) => r.must |= must,
        None => {
            let whole = shows(&command) == Shows::Whole;
            out.push(Required { command, source: source.into(), whole, dropped: false, waived: None, must });
        }
    };
    // "Reviewers must run:", for the list or the block of code below it.
    let (mut inside, mut intro, mut strict) = (false, false, false);
    let mut prose = String::new();
    let flush = |prose: &mut String, intro: &mut bool, strict: &mut bool, add: &mut dyn FnMut(String, bool)| {
        for b in blocks(prose) {
            let asked = *intro && b.kind == '-';
            let paired = b.text.matches('`').count() % 2 == 0;
            // Code out of the way, so that a stop inside it ends no sentence.
            let mut codes = vec![];
            let form: String = b.text.split('`').enumerate().map(|(n, p)| if paired && n % 2 == 1 { codes.push(p); "\u{2}".to_string() } else { p.replace('\u{2}', "") }).collect();
            let mut codes = codes.into_iter();
            for s in cut(&form) {
                let no = declines(&s.replace('\u{2}', " x "));
                for before in s.split('\u{2}').take(s.matches('\u{2}').count()) {
                    // One word alone is a command only right after "run": `council-test` can be a folder.
                    let told = matches!(plain_words(before).last().map(String::as_str), Some("run" | "rerun" | "execute")) || asked && plain_words(before).is_empty();
                    let Some(line) = codes.next().and_then(one_line) else { continue };
                    for line in singles(&line) {
                        if !no && (shows(&line) > Shows::Nothing || (asked || demands(s)) && demandable(&line) && (told || line.contains([' ', '/']))) {
                            add(line, asked && *strict || insists(s));
                        }
                    }
                }
                if let Some(line) = bare(s).filter(|_| !no && !s.contains('?') && plain_words(s).iter().any(|w| matches!(w.as_str(), "must" | "always" | "required" | "reviewer" | "reviewers" | "every" | "each" | "has" | "have" | "need" | "needs" | "also" | "should" | "please") || w == "run" && plain_words(s)[0] == "run")) {
                    add(line, insists(s));
                }
            }
            if b.kind != '-' {
                *intro = b.text.trim_end().ends_with(':') && demands(&b.text) && !declines(&b.text);
                *strict = *intro && insists(&b.text);
            }
        }
        prose.clear();
    };
    for line in text.replace("\\\n", " ").lines() {
        if fence(line) {
            if !inside { flush(&mut prose, &mut intro, &mut strict, &mut add); }
            inside = !inside;
        } else if inside {
            // Known builds and tests in a block of code come from `commands`, with their folder.
            if let Some(line) = one_line(line).filter(|l| intro && shows(l) == Shows::Nothing && demandable(l)) {
                add(line, strict);
            }
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    flush(&mut prose, &mut intro, &mut strict, &mut add);
    // Blocks of code, where a `cd` line holds for the lines below it.
    let code: String = { let mut inside = false; text.lines().filter(|l| { let mark = fence(l); inside ^= mark; inside || mark }).map(|l| format!("{l}\n")).collect() };
    for r in commands(&code, source) {
        add(r.command, false);
    }
    out
}

/// A script by its path from the top of the checkout, however it is started, and other commands as they are.
fn canonical(s: &Step) -> Step {
    let mut s = s.clone();
    if s.words.len() > 1 && matches!(s.words[0].as_str(), "python3" | "bash" | "sh" | "node" | "ruby" | "perl") && !s.words[1].starts_with('-') {
        s.words.remove(0);
        if !s.words[0].contains('/') { s.words[0] = format!("./{}", s.words[0]); }
    }
    if s.words[0].contains('/') && !s.words[0].starts_with('/') {
        if let Some(at) = folder(&s.folder, &s.words[0]) {
            s.words[0] = at;
            s.folder.clear();
        }
    }
    match s.words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["cargo", "t", ..] => s.words[1] = "test".into(),
        [p, "t", ..] if packages(p) => s.words[1] = "test".into(),
        [p, "run" | "run-script", "test", ..] if packages(p) => { s.words.remove(1); }
        _ => {}
    }
    s
}

/// Whether the commands in `have` already run every part of `command`, maybe started another way.
pub fn covered<'a>(command: &str, have: impl Iterator<Item = &'a str>) -> bool {
    let have: Vec<Step> = have.flat_map(|c| parts(c).unwrap_or_default()).map(|s| canonical(&s)).collect();
    parts(command).filter(|p| !p.is_empty()).is_some_and(|p| p.iter().map(canonical).all(|s| have.iter().any(|h| *h == s
        // The same script by its full path on the user's computer.
        || s.words[0].starts_with('/') && s.words[0].ends_with(&format!("/{}", h.words[0])) && h.words[0].contains('/') && s.words[1..] == h.words[1..] && s.env == h.env)))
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

    /// A run that only lists, collects, plans or compiles tests shows nothing about them.
    #[test]
    fn listing_tests_runs_none() {
        for c in ["PYTEST_ADDOPTS=--collect-only pytest", "PYTEST_ADDOPTS='-q --co' pytest", "export PYTEST_ADDOPTS=--collect-only && pytest", "pytest --collectonly", "pytest --co -q", "python3 -m pytest --collect-only", "uv run pytest --collect-only", "pytest --setup-plan", "pytest --fixtures",
            "npx vitest list", "vitest list", "yarn vitest list", "pnpm exec vitest list", "npx vitest --list", "npx jest --listTests", "npx jest --showConfig", "npx playwright test --list", "npx playwright show-report", "npm run test:list", "npm test -- --list", "npm test --dry-run",
            "cargo nextest list", "cargo +nightly nextest list", "cargo nextest show-config test-groups", "cargo test -- --list", "cargo -q test -- --list", "go test -list .", "go test -list=. ./...", "go test -n ./...", "make -n test", "make -kn test", "make --just-print test", "make --recon test", "make -q test", "make -t test",
            "MAKEFLAGS=n make test", "MAKEFLAGS=-n make test", "MAKEFLAGS=--dry-run make test", "GNUMAKEFLAGS=-n make test", "just -n test", "just --list test", "task --dry test", "task -n test", "rake -n test", "rake -T test", "ctest -N", "ctest --show-only", "ctest --show-only=json-v1", "ctest --print-labels",
            "gradle test -m", "./gradlew test --dry-run", "./gradlew check --test-dry-run", "gradle tasks --all test", "mvn test -DskipTests", "mvn verify -DskipITs -DskipTests", "MAVEN_OPTS=-DskipTests mvn test", "dotnet test -t", "dotnet test --list-tests", "phpunit --list-tests", "rspec --dry-run", "SPEC_OPTS=--dry-run rspec",
            "npx mocha --dry-run", "tox -l", "tox list", "tox -a", "tox --notest", "nox -l", "nox --list", "bazel query //x:test", "bazel test --nobuild //x:test", "swift test list", "swift test --list-tests", "npx cypress verify", "deno task test --dry-run", "DRY_RUN=1 scripts/test.sh", "SKIP_TESTS=1 npm test", "scripts/test.sh --list", "make list-tests", "make test-list"] {
            assert!(shows(c) < Shows::Tests, "{c}: {:?}", shows(c));
        }
        for c in ["cargo test --no-run", "cargo nextest run --no-run", "go test -c ./x", "deno test --no-run"] {
            assert_eq!(shows(c), Shows::Builds, "{c}");
        }
        for c in ["pytest -v", "cargo +nightly test --lib", "cargo -q test", "cargo --config x=1 test", "cargo nextest run", "make -j 4 test", "make -C ui test", "npx vitest run", "go test -v ./...", "ctest --output-on-failure", "MAKEFLAGS=-j4 make test", "PYTEST_ADDOPTS=-v pytest", "DRY_RUN=0 npm test", "tox -e unit",
            "tox", "npx playwright test", "bazel test //...", "swift test", "gradle test", "uv run pytest", "dotnet test", "just test", "npm run e2e", "rspec -fd", "make LIST=x test"] {
            assert_eq!(shows(c), Shows::Tests, "{c}");
        }
    }

    /// What the user asks a reviewer to run is one of its runs, whatever its name.
    #[test]
    fn what_the_user_asks_for_is_wanted() {
        let found = |t: &str| wanted(t, "x").into_iter().map(|r| r.command).collect::<Vec<_>>();
        for (text, command) in [("Reviewers must also run `make e2e` on every commit.", "make e2e"), ("Reviewers must also run make e2e on every commit.", "make e2e"), ("Always run `python3 scripts/smoke.py`.", "python3 scripts/smoke.py"), ("Reviewers run `scripts/smoke.sh` too", "scripts/smoke.sh"),
            ("Reviewers must run scripts/smoke.sh.", "scripts/smoke.sh"), ("Run `cargo +nightly test --lib`", "cargo +nightly test --lib"), ("Run `cargo -q test`", "cargo -q test"), ("Also run `npm run smoke`.", "npm run smoke"), ("`npm run smoke` must pass", "npm run smoke"), ("Reviewers must run npm run smoke.", "npm run smoke"),
            ("Reviewers must run:\n- `make smoke`", "make smoke"), ("Always run `e2e-all`.", "e2e-all"), ("Reviewers must run:\n- `e2e-all`", "e2e-all"), ("Reviewers must run:\n\n```\nmake smoke\n```", "make smoke"), ("Never merge unless `make smoke` passes; run it always.", "make smoke"), ("Please run\n`make smoke | tail`", "make smoke"), ("Should reviewers also run `make smoke`?", "make smoke"), ("Run `cd ui && npm ci && npm run smoke`.", "cd ui && npm run smoke")] {
            assert_eq!(found(text), [command], "{text}");
        }
        assert_eq!(found("Do run `python3 scripts/proof.py && make test`."), ["python3 scripts/proof.py", "make test"]);
        for none in ["Don't run `make smoke` here.", "Read `src/lib.rs`.", "`make smoke` isn't needed any more.", "Run `git push` when done.", "Make sure it runs just fine.", "Use `make it-shine` sometimes.", "Run `npm ci` first.", "Run `scripts/release.sh 1.2.3` when the user asks.", "It must run fast and make people happy.",
            "Run `make <target>`.", "Run `rm -rf build`.", "Always run `npm run dev` to look at it."] {
            assert!(found(none).is_empty(), "{none}: {:?}", found(none));
        }
        // Instructions as people write them ask for nothing odd.
        assert_eq!(found("Build and check\n- Front end: `npm ci`, `npx svelte-check --threshold error`, dev preview `npx vite --port 1420` (uses src/lib/devmock.ts, no backend).\n- Rust: `cd src-tauri && cargo test --lib`. If /tmp is full (disk quota), run tests with TMPDIR set to a folder under ~/.cache.\n\
            - Real-CLI tests are `#[ignore]`d; run one with `cargo test --lib <name> -- --ignored`.\n\nReleasing (only when the user asks for a new version)\n- `scripts/release.sh X.Y.Z` bumps, tags and pushes; it always runs in the cloud. Check the build once with `gh run list -R X/y -L 1` after waiting; don't poll.\n\
            Hard rules\n- Models run only through the signed-in `claude` and `codex` CLIs. Must run in `council-test`.\n- No shells built from strings: run programs with argument lists. Never use skip-permissions flags."), ["npx svelte-check --threshold error", "cd src-tauri && cargo test --lib"]);
        assert!(covered("./scripts/smoke.py", ["python3 scripts/smoke.py"].into_iter()) && covered("npm run test", ["npm test"].into_iter()) && !covered("cargo test", ["cargo test --lib"].into_iter()) && !covered("make e2e", ["make test"].into_iter()));
        assert!(covered("/home/x/council/scripts/proof.py", ["python3 scripts/proof.py"].into_iter()));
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
        for yes in ["212 tests, 0 failed", "12 passed", "12 passed, 3 skipped", "1,237 tests passed, 14 skipped", "3 of 12 passed, 9 skipped", "12/12 passed", "All 12 tests passed", "Passed: 12, Skipped: 1",
            "test result: ok. 22 passed; 0 failed; 0 ignored", "# tests 12\n# pass 12\n# fail 0", "Test Suites: 2 passed, 2 total\nTests: 12 passed, 12 total", "Test Files 2 passed (2)\nTests 12 passed (12)", "Ran 12 tests in 0.5s OK",
            "Tests run: 12, Failures: 0, Errors: 0, Skipped: 3", "no failures, 12 passed", "Council proof: PASS. 1237 tests passed, 14 skipped", "12 front-end tests, 3 skipped, 0 failed", "ok, 12 tests", "collected 12 items, 12 passed in 0.1s", "FAILED (0)\n12 passed", "12 passed in 3.5s", "490 passed and 103 passed", "0 passed in a, 5 passed in b"] {
            assert!(tests_passed(yes), "{yes}");
        }
        for no in ["12 tests", "1 test", "12 tests collected", "12 tests collected in 0.1s", "collected 12 tests, 0 errors", "Total Tests: 12", "Total Tests: 12, 0 failed to load, listed", "12 tests listed", "Found 12 tests, 0 failed", "12 tests would run, 0 failed", "Would run 12 tests: ok", "dry run: 12 passed", "12 tests discovered OK", "12 tests selected", "0 passed, 12 skipped", "0 tests passed, 12 skipped", "12 tests, 12 skipped", "12 tests: 0 passed, 12 skipped", "12 skipped", "12 tests skipped", "0/12 passed", "0 of 12 tests passed", "Passed: 0, Skipped: 12", "passed=0 skipped=12",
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
        // The second one may never have started.
        let chain = seen(&[("make lint && npm test", "", false)]);
        assert!(!backed("npm test", End::Failed(1), &chain) && !backed("make lint", End::Failed(1), &chain) && backed("make lint && npm test", End::Failed(1), &chain));
        for end in [End::Passed, End::Failed(1)] {
            assert!(!backed("npm test", end, &[("npm test".into(), String::new(), end), ("npm test".into(), String::new(), End::Neither)]));
        }
    }

    /// Whatever can choose the tests makes it another command.
    #[test]
    fn arguments_and_variables_are_part_of_a_command() {
        for less in ["PYTEST_ADDOPTS=\"-k one\" pytest", "PYTEST_ADDOPTS='-k one' pytest", "PYTEST_ADDOPTS=--co pytest", "export PYTEST_ADDOPTS=-kone && pytest", "PYTEST_ADDOPTS=-kone && pytest", "env PYTEST_ADDOPTS=-kone pytest",
            "pytest -k one", "pytest -k 'one or two'", "pytest --base x", "pytest -B", "pytest --offline", "pytest --trace on", "pytest tests/one.py", "source ./env && pytest", "set -- x && pytest", "exit 0 && pytest", "exec true && pytest", "! pytest", "pytest || pytest", "pytest & true", "true; pytest", "eval x && pytest", "pytest \\ x"] {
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
            "Be brief.\n- Use `make test`.\n- X is no longer needed.\n- Write well.", "# Rules\n\nX is no longer required.", "X is no longer needed. X isn't required."] {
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
            assert!(touches(later, c), "{later}");
            assert!(!waives(later, c) && !waives(&format!("{free} {later}"), c) && !waives(&format!("{later}\n\n{free}"), c) && !waives(&format!("- {free}\n- Be brief.\n\n{later}"), c), "{later}");
        }
        for later in ["Not true: always run it.", "Do run it after all.", "Run the tests.", "Rerun that, please", "It is still needed.", "No, it's required.", "Never skip it.", "Always run the full proof.", "I changed my mind."] {
            assert!(touches(later, c) && !waives(&format!("{free} {later}"), c), "{later}");
        }
        for limit in ["- Only on Windows.", "- Windows only", "  - For documentation", "\nOnly on Windows.", "\n- Only on Windows."] {
            assert!(!waives(&format!("{free}\n{limit}"), c) && !waives(&format!("- {free}\n{limit}"), c), "{limit}");
        }
        assert!(!waives(&format!("{free} Be brief. Only on Windows, though."), c));
        // What is about something else leaves it alone.
        for other in ["Make it round.", "Use `make test`.", "Don't run it.", "`make old-test` is no longer needed.", "Keep the sidebar as it is now.", "Use the blue icon instead."] {
            assert!(!touches(other, c) && waives(&format!("{free} {other}"), c), "{other}");
        }
        assert!(!touches("Run `npm test`.", c) && !touches("Make it red again.", c));
        // Anything about tests in general could mean it, whatever stands around it.
        for later in ["Run **python3 scripts/proof.py**.", "Run python3 scripts/proof.py—no exceptions.", "Run __scripts/proof.py__!", "~~skip~~ run _proof.py_.", "```python3 scripts/proof.py```", "Run:\n\n```python3 scripts/proof.py```\n", "It must be run.", "Run /home/x/council/scripts/proof.py.",
            "Run `/home/x/council/scripts/proof.py`.", "No, run the tests.", "Run the tests before you push.", "- Always run the full proof.", "Every check has to pass", "Validate everything.", "Verification is mandatory again", "Yes, always.", "No.", "Nope, keep it", "I changed my mind about that one.",
            "Take that back.", "proof", "Run `python3 scripts/proof.py", "`` python3 scripts/proof.py ``", "[proof](scripts/proof.py) please", "Run\u{a0}python3\u{a0}scripts/proof.py", "Use `python3 $PWD/scripts/proof.py`", "> python3 scripts/proof.py", "~~~\npython3 scripts/proof.py\n~~~", "```sh\nmake all && scripts/proof.py\n```"] {
            assert!(touches(later, c), "{later}");
            assert!(!waives(&format!("{free} {later}"), c) && !waives(&format!("{free}\n\n{later}"), c) && !waives(&format!("{later}\n\n{free}"), c), "{later}");
        }
        assert!(waives(&format!("- {free}\n- `make old-test` is no longer needed.\n- Be brief."), c));
        for (text, c) in [("Run **cargo test**.", "cargo test --lib"), ("Run **make old-test**.", "make old-test"), ("Run cargo +nightly test", "cargo test --lib"), ("npm t—always", "npm test")] {
            assert!(touches(text, c) && !waives(&format!("`{c}` is no longer needed. {text}"), c), "{text}");
        }
    }

    #[test]
    fn a_command_is_known_by_what_it_starts() {
        for (c, yes, no) in [
            ("make old-test", vec!["make old-test", "`make lint old-test`", "`make -j 4 old-test && make lint`", "Bring old-test back", "The old test", "make `old-test`", "`CI=1 make old-test`"], vec!["Use `make test`.", "`make lint`"]),
            ("cargo test --lib", vec!["Run cargo test.", "`cargo t`", "`cargo +nightly test`", "`cd src-tauri && cargo test --lib`; cargo test", "`cargo --locked test -p x`", "`cargo test > log`"], vec!["`cargo build`", "`cd src-tauri && cargo test --lib`"]),
            ("cd ui && npm test", vec!["`npm test`", "`npm run test`", "`cd ./ui && npm t`", "cd ui, then npm test"], vec!["`cd api && npm test`", "Run `cd api && npm test`.", "`npm run test:unit`", "`npm ci`"]),
            ("npm ci && npm run test:unit", vec!["npm run test:unit", "`yarn test:unit`"], vec!["`npm ci`", "`npm test`"]),
            ("python3 -m pytest", vec!["pytest", "`pytest -k one`"], vec!["`python3 x.py`"]),
        ] {
            for t in yes { assert!(touches(t, c), "{c}: {t}"); }
            for t in no { assert!(!touches(t, c), "{c}: {t}"); }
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
